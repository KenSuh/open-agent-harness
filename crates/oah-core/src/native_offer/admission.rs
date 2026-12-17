use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use chrono::{DateTime, SecondsFormat, Utc};
use regex::Regex;
use serde_json::{Value as Json, json};

use super::{Request, protocol};
use crate::capabilities::{self, Engine, assess::Stage};
use crate::config::{SourceConfig, SourceTable, SourceValue, Value};
use crate::fsx::{links, open_regular_file};
use crate::intent::Status;
use crate::lease_document::{DesignField, with_lease_status_entries};
use crate::paths::{Env, Project, locate_project, user_home};
use crate::project_tools::jev_project::rerank_settings;
use crate::recommend_request::breaker::Breaker;
use crate::saved_runs::offer_parent_safe;
use crate::skills::admission::{DispatchRequest, admit_dispatch};
use crate::skills::roots::{DefaultRootOptions, KitCache, default_roots, kit_roots};
use crate::skills::selection::{self, Selection};
use crate::skills::task_selection::{context, has_indexed_selections};
use crate::stored_models::SelectionSettings;
use crate::worker_tier::{self, Axes, ScoredAxisValues};

#[derive(PartialEq)]
pub(super) struct Authority {
    lease_record: Vec<u8>,
    pub packet_text: String,
    pub source: String,
    pub section: String,
    pub expires_at: String,
    pub lease_scope: Vec<String>,
    pub scope: Vec<String>,
    pub identity: Json,
    pub target: Json,
    pub recorded_axes: Option<ScoredAxisValues>,
    pub warnings: Vec<String>,
}

#[derive(PartialEq)]
pub(super) struct Checked {
    pub authority: Authority,
    pub selection: Selection,
    pub telemetry: bool,
}

pub(super) enum QualificationFailure {
    InvalidAuthority,
    Unsupported,
}

pub(super) fn qualify_authority(
    env: &Env,
    project: &Project,
    state: &Path,
    request: &Request<'_>,
    platform: (&str, &str),
    now: DateTime<Utc>,
) -> Result<(Authority, SourceConfig), QualificationFailure> {
    use QualificationFailure::{InvalidAuthority, Unsupported};

    let live_project = locate_project(env, env.cwd()).map_err(|_| InvalidAuthority)?;
    if live_project != *project || !offer_parent_safe(state, request.task) {
        return Err(InvalidAuthority);
    }
    let root = &project.root;
    let root_text = root.to_str().ok_or(Unsupported)?;
    let timestamp = now.to_rfc3339_opts(SecondsFormat::Micros, true);
    let (lease_record, lease_scope, lease, packet, expires_at, same_worktree) =
        with_lease_status_entries(
            state,
            || &timestamp,
            |doc, entries| {
                let holder = entries
                    .iter()
                    .find(|entry| {
                        !entry.stale && entry.record.task.as_ref() == request.task.as_bytes()
                    })
                    .ok_or(InvalidAuthority)?;
                if !matches!(holder.record.design, DesignField::Absent)
                    || holder.intent_judgment().ok_or(InvalidAuthority)?.0 != "current"
                {
                    return Err(InvalidAuthority);
                }
                let binding = holder
                    .intent_binding()
                    .ok()
                    .flatten()
                    .ok_or(InvalidAuthority)?;
                let id: String =
                    serde_json::from_str(holder.core_field("id").ok_or(InvalidAuthority)?)
                        .map_err(|_| InvalidAuthority)?;
                let generation: u64 =
                    serde_json::from_str(holder.core_field("generation").unwrap_or("0"))
                        .map_err(|_| InvalidAuthority)?;
                let record = doc
                    .raw
                    .and_then(|raw| raw.get(holder.record.span.clone()))
                    .ok_or(InvalidAuthority)?;
                let expires_at: String =
                    serde_json::from_str(holder.core_field("expires_at").ok_or(InvalidAuthority)?)
                        .map_err(|_| InvalidAuthority)?;
                let scope = holder.scope().map_err(|_| InvalidAuthority)?;
                binding
                    .revision_decimal
                    .parse::<u64>()
                    .map_err(|_| Unsupported)?;
                let packet = context::packet::DispatchPacket::load(
                    root,
                    state,
                    request.task,
                    &binding.source,
                )
                .map_err(|_| InvalidAuthority)?
                .packet;
                if packet.source != binding.source
                    || packet.intent.status != Status::Accepted
                    || packet.intent.digest != binding.digest
                    || packet.design.is_some()
                {
                    return Err(InvalidAuthority);
                }
                if let Some(path) = request.packet {
                    let explicit = root.join(path);
                    if crate::intent::read_source(&explicit).map_err(|_| InvalidAuthority)?
                        != packet.text
                        || explicit.canonicalize().map_err(|_| InvalidAuthority)?
                            != root.join(&packet.source)
                    {
                        return Err(InvalidAuthority);
                    }
                }
                Ok((
                    record.to_vec(),
                    scope,
                    json!({"id": id, "generation": generation}),
                    packet,
                    expires_at,
                    holder.worktree().as_ref() == root_text.as_bytes(),
                ))
            },
        )
        .map_err(|_| InvalidAuthority)??;
    if !same_worktree || !brief_text_supported(&packet.text) {
        return Err(Unsupported);
    }

    let config_path = project.config_file();
    let config_bytes = local_config(root, &config_path).ok_or(Unsupported)?;
    let config = SourceConfig::parse(
        config_bytes.clone().unwrap_or_default(),
        Some(&config_path),
        None,
    )
    .map_err(|_| Unsupported)?;
    let mut call_defaults = SourceTable::new();
    call_defaults.insert("launcher", Value::from("process").into());
    call_defaults.insert(
        "orca_command",
        Value::Array(vec![Value::from("orca")]).into(),
    );
    config
        .section("call", &call_defaults)
        .map_err(|_| Unsupported)?;
    capabilities::Settings::load(root).map_err(|_| Unsupported)?;
    let settings = SelectionSettings::from_config(&config).map_err(|_| Unsupported)?;
    let (model, effort, warnings) = settings
        .native_review_profile(request.tier)
        .ok_or(Unsupported)?;
    if effort.is_empty() {
        return Err(Unsupported);
    }
    let target = json!({
        "engine": "codex", "route": "native", "cli_version": null,
        "profile_id": format!("oah-{}", request.tier.as_str()), "model": model, "effort": effort,
        "platform": platform.0, "architecture": platform.1,
        "root_digest": protocol::sha(root_text.as_bytes()),
        "config_digest": protocol::digest(&json!({"config": config_bytes.as_deref().map(protocol::sha), "agent": null})),
    });

    let packet_scope = context::packet_scope(&packet.text);
    let scope = if packet_scope.is_empty() {
        lease_scope.iter().map(String::as_str).collect::<Vec<_>>()
    } else {
        packet_scope.clone()
    };
    let plan = plan(&packet.text).ok_or(Unsupported)?;
    let (kind, overrides) = plan.axes.get("review").map_or((None, vec![]), |row| {
        (
            Some(row[0]),
            vec![
                ("intensity", row[1]),
                ("reasoning", row[2]),
                ("risk", row[3]),
            ],
        )
    });
    let axes = worker_tier::score_axes("review", kind, &scope, &overrides)
        .map_err(|_| Unsupported)?
        .axes;
    let identity = json!({
        "task": request.task, "subtask": null, "lease": lease, "intent": packet.intent_value(),
        "kind": axes.kind, "risk": axes.risk, "dispatch_stage": "review", "scope_digest": protocol::digest(&json!(scope)),
        "packet_digest": protocol::digest(&json!({
            "source": packet.source, "section": packet.intent.section, "scope": packet_scope,
            "plan": plan.tiers, "axes": plan.axis_record(), "planned": plan.planned,
            "rerank_disabled": rerank_disabled(&packet.text),
        })),
    });
    let scope = scope.into_iter().map(str::to_owned).collect();
    let recorded_axes = kind.map(|_| axes);
    Ok((
        Authority {
            lease_record,
            packet_text: packet.text,
            source: packet.source,
            section: packet.intent.section,
            expires_at,
            lease_scope,
            scope,
            identity,
            target,
            recorded_axes,
            warnings,
        },
        config,
    ))
}

pub(super) fn check(
    env: &Env,
    project: &Project,
    state: &Path,
    request: &Request<'_>,
    platform: (&str, &str),
    now: DateTime<Utc>,
) -> Option<Checked> {
    if !brief_text_supported(request.message) {
        return None;
    }
    let (authority, config) =
        qualify_authority(env, project, state, request, platform, now).ok()?;
    let rerank = rerank_settings(&config).ok()?;
    Breaker::new(state, &rerank).ok()?;
    let timestamp = now.to_rfc3339_opts(SecondsFormat::Micros, true);
    let admitted = admit_dispatch(&DispatchRequest {
        env,
        project,
        state,
        task: request.task,
        engine: Engine::Codex,
        stage: Stage::Review,
        needs_file: None,
        now: &timestamp,
    })
    .ok()?;
    let identity = &authority.identity;
    if admitted.task
        != json!({"task": request.task, "lease": identity["lease"], "intent": identity["intent"]})
        || admitted.design.is_some()
        || !admitted.items.is_empty()
        || !admitted.skipped.is_empty()
        || admitted.answerable
        || has_indexed_selections(state).ok()?
    {
        return None;
    }
    let skill_settings = selection::settings_for(&config).ok()?;
    let leaf = |key| match skill_settings.get(key) {
        Some(SourceValue::Value(leaf)) => Some(leaf.value()),
        _ => None,
    };
    let pins = leaf("pins")?
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?;
    let kit = kit_roots(state, &pins, None);
    let root = &project.root;
    let roots = default_roots(
        root,
        &user_home(env).ok()?,
        env,
        DefaultRootOptions {
            kit_cache: Some(KitCache::Roots(&kit)),
            engine: Some("codex"),
            codex_plugin_cache: leaf("codex_plugin_cache")?.as_bool()?,
        },
    );
    let scope = authority
        .scope
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let selection = selection::select(
        identity["kind"].as_str()?,
        "review",
        identity["risk"].as_str()?,
        &scope,
        &roots,
        Some(&skill_settings),
        Some(root),
    );
    if !selection.skills.is_empty() {
        return None;
    }
    Some(Checked {
        authority,
        selection,
        telemetry: leaf("telemetry")?.as_bool()?,
    })
}

fn local_config(root: &Path, path: &Path) -> Option<Option<Vec<u8>>> {
    match links::inspect(&root.join(".oah")).ok()? {
        links::Entry::Missing => return Some(None),
        links::Entry::Directory => (),
        _ => return None,
    }
    match links::inspect(path).ok()? {
        links::Entry::Missing => Some(None),
        links::Entry::File => {
            let mut bytes = Vec::new();
            open_regular_file(path)
                .ok()?
                .take(1_048_576)
                .read_to_end(&mut bytes)
                .ok()?;
            (bytes.len() < 1_048_576).then_some(Some(bytes))
        }
        _ => None,
    }
}

fn brief_text_supported(text: &str) -> bool {
    text.len() <= 65_536
        && !text.chars().any(|ch| {
            (ch.is_control() && !matches!(ch, '\t' | '\n')) || matches!(ch, '\u{2028}' | '\u{2029}')
        })
}

type PlanRows<'a, const N: usize> = std::collections::BTreeMap<&'a str, [&'a str; N]>;

#[derive(Default)]
struct Plan<'a> {
    tiers: PlanRows<'a, 2>,
    axes: PlanRows<'a, 4>,
    planned: std::collections::BTreeMap<&'a str, &'a str>,
}

impl Plan<'_> {
    fn axis_record(&self) -> Json {
        Json::Object(self.axes.iter().map(|(stage, [kind, intensity, reasoning, risk])| {
            ((*stage).into(), json!({"kind": kind, "intensity": intensity, "reasoning": reasoning, "risk": risk}))
        }).collect())
    }
}

fn plan(text: &str) -> Option<Plan<'_>> {
    static TIER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:[-*]\s*)?`?(initial|review|correction)`?\s*(?:→|->|:)\s*`?(claude|codex|gemini|copilot|opencode|antigravity)`?\s*(?:→|->|:)\s*`?(low|medium|high|max)`?\b").unwrap()
    });
    static AXES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*[-*]\s*(initial|review|correction):\s+kind=(\S+)\s+intensity=(\S+)\s+reasoning=(\S+)\s+risk=(\S+)(?:\s|$)").unwrap()
    });
    static RULE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*[-*]\s*(initial|review|correction):\s+kind=\S+\s+intensity=\S+\s+reasoning=\S+\s+risk=\S+\s+(?:→|->)\s*(low|medium|high|max)\s+\(advice=").unwrap()
    });
    let mut plan = Plan::default();
    for line in context::section(text, "Plan") {
        if let Some(row) = TIER.captures(line) {
            let (_, [stage, engine, tier]) = row.extract();
            plan.tiers.insert(stage, [engine, tier]);
        }
        if let Some(row) = AXES.captures(line) {
            let (_, [stage, kind, intensity, reasoning, risk]) = row.extract();
            worker_tier::recommend(Axes {
                kind,
                intensity,
                reasoning,
                risk,
            })
            .ok()?;
            plan.axes.insert(stage, [kind, intensity, reasoning, risk]);
        }
        if let Some(row) = RULE.captures(line) {
            let (_, [stage, tier]) = row.extract();
            plan.planned.entry(stage).or_insert(tier);
        }
    }
    Some(plan)
}

fn rerank_disabled(text: &str) -> bool {
    static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
    static OFF: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:no|without|disable[sd]?|turn(?:s|ed)?\s+off|switch(?:es|ed)?\s+off)\s+(?:the\s+|any\s+)?re-?ranker\b|\bre-?ranker\s*(?::|=|is)\s*(?:off|disabled|no|none)\b|\bre-?ranker\s+(?:off|disabled)\b").unwrap()
    });
    COMMENT
        .replace_all(text, "")
        .lines()
        .skip_while(|line| *line != "### Constraints")
        .skip(1)
        .take_while(|line| !line.starts_with("### ") && !line.starts_with("## "))
        .any(|line| OFF.is_match(line))
}
