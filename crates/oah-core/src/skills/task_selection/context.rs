use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;

use super::super::task_needs::{DesignBasis, PLATFORM, TaskBasis};
use super::{RECORD_LIMIT, SelectionError, digest, read_regular, stored_json};
use crate::config::{SourceConfig, SourceValue};
use crate::design_records::valid_digest;
use crate::fsx::links;
use crate::intent::{self, Status};
use crate::lease_document::{
    path_to_posix, relative_path, resolve_with_missing, selection_design, with_lease_status_entries,
};
use crate::paths::{Env, Project, ProjectKind};
use crate::{packet_design, scope, worker_tier};

const STAGES: [&str; 3] = ["initial", "review", "correction"];
static TASK_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._-]{0,63}\z").unwrap());

pub(super) fn policy(root: &Path) -> Result<String, SelectionError> {
    let path = root.join(".oah/config.toml");
    let bad = |detail: &str| SelectionError::environment(format!("OAH_CONFIG_INVALID: {detail}"));
    let bytes = match std::fs::canonicalize(&path) {
        Ok(source) => {
            read_regular(&source, RECORD_LIMIT).map_err(|error| bad(&error.to_string()))?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(bad(&error.to_string())),
    };
    let config = SourceConfig::parse(bytes.unwrap_or_default(), Some(&path), None)
        .map_err(SelectionError::environment)?;
    let settings =
        crate::skills::selection::settings_for(&config).map_err(SelectionError::environment)?;
    let Some(SourceValue::Table(discovery)) = settings.get("discovery") else {
        unreachable!("validated discovery defaults");
    };
    let value = |key| match discovery.get(key) {
        Some(SourceValue::Value(leaf)) => leaf.value(),
        _ => unreachable!("validated discovery value"),
    };
    let provider = value("provider")
        .as_str()
        .filter(|name| matches!(*name, "seed" | "installed" | "skills-sh" | "none"))
        .ok_or_else(|| {
            bad("[skills.discovery] provider is one of seed, installed, skills-sh, none")
        })?;
    let max_queries = value("max_queries")
        .as_integer()
        .filter(|count| (0..=16).contains(count))
        .ok_or_else(|| bad("[skills.discovery] max_queries is a whole number from 0 to 16"))?;
    let cache_hours = value("cache_hours")
        .as_float()
        .filter(|hours| hours.is_finite() && *hours >= 0.0)
        .ok_or_else(|| bad("[skills.discovery] cache_hours is a number of hours, 0 or more"))?;
    let mut allow = value("license_allow")
        .as_array()
        .expect("validated array")
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .ok_or_else(|| bad("[skills.discovery] license_allow must list strings"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    allow.sort_unstable();
    Ok(digest(&json!({
        "parser": "skills-sh-search/v1", "provider": provider, "cache_hours": cache_hours,
        "max_queries": max_queries, "license_allow": allow,
    })))
}

pub(super) fn with_basis<T>(
    env: &Env,
    project: &Project,
    state: &Path,
    task: &str,
    now: &str,
    select: impl FnOnce(&TaskBasis<'_>) -> Result<T, SelectionError>,
) -> Result<T, SelectionError> {
    let ProjectKind::Git { common_dir } = &project.kind else {
        return Err(SelectionError::environment(
            "OAH_NOT_A_REPO: skills select needs a Git worktree",
        ));
    };
    with_lease_status_entries(state, || now, |document, entries| {
        let holder = entries.iter().find(|entry| {
            entry.record.task.as_ref() == task.as_bytes() && !entry.stale
        });
        let no_lease = || SelectionError::usage(format!(
            "task {task} has no active lease with an intent binding; start it with oah start --packet first"
        ));
        let holder = holder.ok_or_else(no_lease)?;
        let intent = holder.intent_binding()
            .map_err(|()| SelectionError::environment("OAH_STATE_UNSUPPORTED: invalid lease intent binding"))?
            .ok_or_else(no_lease)?;
        if !TASK_ID.is_match(task) {
            return Err(SelectionError::refused(format!("OAH_TASK_INVALID: invalid task name {}", intent::python_repr(task))));
        }
        let worktree = holder.worktree();
        let root = Path::new(std::str::from_utf8(&worktree)
            .map_err(|_| SelectionError::invalid("stale", "the recorded worktree cannot be verified"))?);
        if !root.is_absolute()
            || !std::fs::canonicalize(root).is_ok_and(|root| {
                std::fs::canonicalize(&project.root).is_ok_and(|project| root == project)
            })
        {
            return Err(SelectionError::invalid("stale", "the lease belongs to another worktree"));
        }
        let path = root.join(&intent.source);
        let root = resolve_with_missing(root).map_err(SelectionError::io)?;
        let resolved = resolve_with_missing(&path).map_err(SelectionError::io)?;
        let source = relative_path(&resolved, &root)
            .ok_or_else(|| SelectionError::invalid("stale", "the packet is outside the lease worktree"))?;
        let source = path_to_posix(source).map_err(SelectionError::environment)?;
        let text = intent::read_source(&path).map_err(|error| SelectionError::refused(format!(
            "{error}; check the path given with --packet"
        )))?;
        let parsed = intent::parse(&text).map_err(|error| SelectionError::refused(format!(
            "OAH_PACKET_INTENT_INVALID: {}: {error}; fix the packet's OAH_INTENT section (`oah packet check` lists the problems)", path.display()
        )))?;
        let revision = u64::try_from(&parsed.revision)
            .map_err(|_| SelectionError::invalid("stale", "the intent revision exceeds the supported range"))?;
        check_dispatch(state, task, &source, &parsed, revision)?;
        if parsed.status != Status::Accepted || parsed.id != intent.id
            || parsed.revision.to_string() != intent.revision_decimal || parsed.digest != intent.digest
            || parsed.acs().ne(intent.acs.iter().map(String::as_str))
        {
            return Err(SelectionError::invalid("stale", "the packet intent no longer matches the active lease"));
        }
        let packet_design = packet_design::parse_section(&text)
            .map_err(|error| SelectionError::refused(format!("{}: {}: {}", error.code, path.display(), error.message)))?;
        let lease_scope = holder.scope().map_err(SelectionError::environment)?;
        let lease_paths: Vec<_> = lease_scope.iter().map(String::as_str).collect();
        let normalized = intent::normalize_newlines(&text);
        let packet_paths = packet_scope(&normalized);
        let paths = if packet_paths.is_empty() { &lease_paths } else { &packet_paths };
        let normalized_scope = scope::normalize(paths, &root).map_err(SelectionError::refused)?;
        if !scope::outside(&lease_paths, normalized_scope.iter().map(String::as_str)).is_empty() {
            return Err(SelectionError::invalid("scope", "the packet's scope is outside the active lease"));
        }
        let axes = axes(&normalized, paths)?;
        let axes = axes.iter().map(|(stage, axes)| (*stage, (axes.kind.as_str(), axes.risk.as_str()))).collect();
        let (bound, accepted) = selection_design(env, common_dir, state, document, holder, packet_design.is_some())
            .map_err(|error| SelectionError::invalid("stale", error))?;
        let design = accepted.as_ref().map(|(reference, content)| DesignBasis::from_accepted(reference, content))
            .transpose().map_err(|error| SelectionError::invalid("stale", error))?;
        let id: String = serde_json::from_str(holder.core_field("id").expect("validated lease id"))
            .map_err(SelectionError::environment)?;
        let generation = serde_json::from_str(holder.core_field("generation").unwrap_or("0"))
            .map_err(SelectionError::environment)?;
        let intent = json!({"id": parsed.id, "revision": revision, "digest": parsed.digest});
        select(&TaskBasis {
            task, text: &text, intent: &intent, scope: paths, axes: &axes,
            lease: (&id, generation), design, platform: PLATFORM, bound,
        })
    }).map_err(SelectionError::environment)?
}

fn check_dispatch(
    state: &Path,
    task: &str,
    source: &str,
    intent: &intent::Intent,
    revision: u64,
) -> Result<(), SelectionError> {
    let runs = state.join("runs");
    let directory = runs.join(task);
    for folder in [&runs, &directory] {
        match links::inspect(folder).map_err(SelectionError::io)? {
            links::Entry::Missing => return Ok(()),
            links::Entry::Directory => {}
            _ => {
                return Err(SelectionError::refused(format!(
                    "OAH_RUN_PATH_UNSAFE: {} is linked or outside {}; remove the linked path and retry with run storage inside the state folder",
                    folder.display(),
                    state.display()
                )));
            }
        }
    }
    let path = directory.join("intent-binding.json");
    let Some(bound) = stored_json(&path)? else {
        return Ok(());
    };
    let malformed = || {
        SelectionError::corrupt(
            &path,
            "the dispatch binding needs its source, id, revision, digest and history",
        )
    };
    let string = |name| {
        bound[name]
            .as_str()
            .filter(|text| !text.is_empty())
            .ok_or_else(malformed)
    };
    let saved_source = string("source")?;
    let id = string("id")?;
    let digest = string("digest")?;
    let saved_revision = bound["revision"]
        .as_u64()
        .filter(|&n| n > 0)
        .ok_or_else(malformed)?;
    if !TASK_ID.is_match(id)
        || !valid_digest(digest)
        || bound.get("history").is_some_and(|value| !value.is_array())
    {
        return Err(malformed());
    }
    if source != saved_source
        || intent.id != id
        || revision < saved_revision
        || (revision == saved_revision && intent.digest != digest)
    {
        return Err(SelectionError::refused(format!(
            "OAH_INTENT_SOURCE_MISMATCH: task {task} is bound to INTENT {id}@r{saved_revision} {digest} in {saved_source}; the current packet in {source} holds {}",
            intent.line()
        )));
    }
    Ok(())
}

fn section<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    let mut inside = false;
    text.lines().filter(move |line| {
        if let Some(title) = line.strip_prefix("## ") {
            inside = title.strip_prefix(name).is_some_and(|rest| {
                !rest.starts_with(|ch: char| ch.is_alphanumeric() || ch == '_')
            });
            false
        } else {
            inside
        }
    })
}

fn packet_scope(text: &str) -> Vec<&str> {
    static ENTRY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*[-*]\s+`?([^`\s]+)").unwrap());
    section(text, "Scope")
        .filter_map(|line| Some(ENTRY.captures(line)?.get(1)?.as_str()))
        .collect()
}

fn axes(
    text: &str,
    scope: &[&str],
) -> Result<BTreeMap<&'static str, worker_tier::ScoredAxisValues>, SelectionError> {
    static AXES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^\s*[-*]\s*(initial|review|correction):\s+kind=(\S+)\s+intensity=(\S+)\s+reasoning=(\S+)\s+risk=(\S+)(?:\s|$)"
    ).unwrap()
    });
    let mut recorded = BTreeMap::new();
    for [stage, kind, intensity, reasoning, risk] in section(text, "Plan")
        .filter_map(|line| AXES.captures(line).map(|capture| capture.extract().1))
    {
        worker_tier::recommend(worker_tier::Axes {
            kind,
            intensity,
            reasoning,
            risk,
        })
        .map_err(|error| SelectionError::refused(error.to_string()))?;
        recorded.insert(
            stage,
            (
                kind,
                [
                    ("intensity", intensity),
                    ("reasoning", reasoning),
                    ("risk", risk),
                ],
            ),
        );
    }
    STAGES
        .into_iter()
        .map(|stage| {
            let (kind, overrides) = recorded
                .get(stage)
                .map_or((None, &[][..]), |(kind, values)| {
                    (Some(*kind), values.as_slice())
                });
            let scored = worker_tier::score_axes(stage, kind, scope, overrides)
                .expect("known dispatch stage");
            Ok((stage, scored.axes))
        })
        .collect()
}
