use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};

use super::git::Git;
use super::{Check, CheckLevel, MAX_LISTED, TrackingRef};
use crate::intent::{Problem, python_space};
use crate::lease_document::{
    LeaseStatusEntry, LeaseStatusSnapshotError, LeaseWriteError, normalize_lease_scope,
    path_to_posix, relative_path, resolve_with_missing, source_string, with_lease_status_entries,
};
use crate::packet_check::{self, PacketCheck};
use crate::paths::Env;
use crate::scope;

const REPO: &str = "repo";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeReport {
    pub compared_scope: Vec<String>,
    pub leases: Check,
    pub recent: Check,
    pub packet: Check,
    pub not_proven: Vec<String>,
}

/// Inspect the task packet, lease snapshot, and local Git history without writing or fetching.
/// `tracking_ref` is the default branch selected by the base check, when it found one.
pub fn check_scope(
    env: &Env,
    root: &Path,
    state: &Path,
    task: Option<&str>,
    touch: &[&str],
    tracking_ref: Option<&TrackingRef>,
) -> Result<ScopeReport, Problem> {
    let mut report =
        prepare_scope(root, state, task, touch)?.complete(env, root, task, tracking_ref);
    super::packet_limits(task, &mut report.not_proven);
    Ok(report)
}

pub(super) struct PreparedScope {
    path: Option<PathBuf>,
    packet: Option<PacketCheck>,
    lease_start: Option<String>,
    compared_scope: Vec<String>,
    leases: Check,
    not_proven: Vec<String>,
}

pub(super) fn prepare_scope(
    root: &Path,
    state: &Path,
    task: Option<&str>,
    touch: &[&str],
) -> Result<PreparedScope, Problem> {
    let path = task
        .map(|task| packet_check::packet_path(root, task))
        .transpose()?;
    let packet = path
        .as_deref()
        .map(|path| packet_check::check_file(path, task, true));
    let mut compared_scope = Vec::new();
    let mut problems = Vec::new();
    let touch: Vec<_> = touch.iter().map(|entry| (*entry).to_owned()).collect();
    let packet_scope = packet
        .as_ref()
        .map_or(&[][..], |packet| packet.scope.as_slice());
    for (label, raw) in [
        ("--touch", touch.as_slice()),
        ("the packet Scope", packet_scope),
    ] {
        match normalize_lease_scope(root, raw) {
            Ok(entries) => compared_scope.extend(entries),
            Err(problem) => problems.push(format!("{label}: {problem}")),
        }
    }

    let scope_error = (!problems.is_empty())
        .then(|| Check::new("leases", CheckLevel::Abort, problems.join("; ")));

    let mut not_proven = Vec::new();
    let mut lease_start = None;
    let snapshot = with_lease_status_entries(
        state,
        || Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true),
        |_, entries| {
            if let Some(own) = entries.iter().find(|entry| is_task(entry, task)) {
                lease_start = own
                    .core_field("head_at_start")
                    .and_then(source_string)
                    .map(|head| String::from_utf8_lossy(&head).into_owned());
                compared_scope.extend(own.scope()?);
            }
            collapse_scope(&mut compared_scope);
            match &scope_error {
                Some(check) => Ok(check.clone()),
                None => check_leases(&compared_scope, entries, task, &mut not_proven),
            }
        },
    );
    let fallback = |check| {
        collapse_scope(&mut compared_scope);
        scope_error.unwrap_or(check)
    };
    let leases = match snapshot {
        Ok(Ok(check)) => check,
        Ok(Err(error)) => fallback(lease_error(error)),
        Err(LeaseStatusSnapshotError::Storage(error)) => {
            fallback(lease_error(error.status_diagnostic(Some(state))))
        }
        Err(error) => fallback(lease_error(error)),
    };
    Ok(PreparedScope {
        path,
        packet,
        lease_start,
        compared_scope,
        leases,
        not_proven,
    })
}

impl PreparedScope {
    pub(super) fn complete(
        self,
        env: &Env,
        root: &Path,
        task: Option<&str>,
        tracking_ref: Option<&TrackingRef>,
    ) -> ScopeReport {
        let recent = check_recent(
            env,
            root,
            tracking_ref,
            &self.compared_scope,
            self.path.as_deref(),
            self.lease_start.as_deref(),
        );
        let packet = check_packet(task.zip(self.packet.as_ref()));
        ScopeReport {
            compared_scope: self.compared_scope,
            leases: self.leases,
            recent,
            packet,
            not_proven: self.not_proven,
        }
    }
}

fn collapse_scope(scope: &mut Vec<String>) {
    if scope.iter().any(|entry| entry == REPO) {
        *scope = vec![REPO.into()];
    } else {
        let mut seen = HashSet::new();
        scope.retain(|entry| seen.insert(entry.clone()));
    }
}

fn is_task(entry: &LeaseStatusEntry<'_, '_>, task: Option<&str>) -> bool {
    task.is_some_and(|task| entry.record.task == task.as_bytes())
}

fn lease_error(error: impl std::fmt::Display) -> Check {
    Check::new(
        "leases",
        CheckLevel::Abort,
        format!("cannot read the leases: {error}"),
    )
}

fn check_leases(
    compared: &[String],
    entries: &[LeaseStatusEntry<'_, '_>],
    task: Option<&str>,
    not_proven: &mut Vec<String>,
) -> Result<Check, LeaseWriteError> {
    let others = entries.iter().filter(|entry| !is_task(entry, task));
    if compared.is_empty() {
        let details = others
            .filter(|entry| !entry.stale)
            .map(|entry| Ok(format!("held: {}", entry.describe()?)))
            .collect::<Result<_, LeaseWriteError>>()?;
        not_proven
            .push("that your files are free of other leases: there was no scope to compare".into());
        return Ok(Check {
            name: "leases",
            level: CheckLevel::Warn,
            message: "OAH_SCOPE_EMPTY: nothing to compare with other leases. Pass --touch PATH… or --task with a packet that lists its Scope".into(),
            details,
        });
    }
    let scope_refs: Vec<_> = compared.iter().map(String::as_str).collect();
    let mut active = Vec::new();
    let mut stale = Vec::new();
    for entry in others {
        let other_scope = entry.scope()?;
        let other_refs: Vec<_> = other_scope.iter().map(String::as_str).collect();
        if scope::overlaps(&other_refs, &scope_refs) {
            if entry.stale { &mut stale } else { &mut active }.push(entry);
        }
    }
    let names = |entries: &[&LeaseStatusEntry<'_, '_>]| {
        entries
            .iter()
            .map(|entry| String::from_utf8_lossy(&entry.record.task))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (level, message) = if !active.is_empty() {
        (
            CheckLevel::Abort,
            format!(
                "{} already holds overlapping paths. Wait for it to finish, pick other paths, or ask its holder to release it",
                names(&active)
            ),
        )
    } else if !stale.is_empty() {
        (
            CheckLevel::Warn,
            format!(
                "STALE leases overlap your paths: {}. They expired; oah start prunes them, or ask their holders",
                names(&stale)
            ),
        )
    } else {
        (
            CheckLevel::Ok,
            format!("no other lease overlaps {}", compared.join(", ")),
        )
    };
    let details = active
        .into_iter()
        .chain(stale)
        .map(LeaseStatusEntry::describe)
        .collect::<Result<_, _>>()?;
    Ok(Check {
        name: "leases",
        level,
        message,
        details,
    })
}

fn check_recent(
    env: &Env,
    root: &Path,
    reference: Option<&TrackingRef>,
    scope: &[String],
    path: Option<&Path>,
    lease_start: Option<&str>,
) -> Check {
    let skip = |reason| Check::new("recent", CheckLevel::Info, reason);
    let Some(reference) = reference else {
        return skip("skipped: no default branch to read");
    };
    if scope.is_empty() {
        return skip("skipped: no scope to compare");
    }
    let git = Git::new(env, root);
    let Some((base, description)) = packet_base(&git, root, path, lease_start) else {
        return skip("skipped: no packet base (pass --task with a packet)");
    };
    let limit = format!("--max-count={MAX_LISTED}");
    let mut args = vec!["log", "--no-show-signature", &limit, "--format=%h %s"];
    let selection;
    match base {
        RecentBase::Commit(start) => {
            selection = format!("{start}..{}", reference.full);
            args.extend(["--end-of-options", selection.as_str()]);
        }
        RecentBase::Edited(stamp) => {
            selection = format!("--since={stamp}");
            args.extend([selection.as_str(), "--end-of-options", &reference.full]);
        }
    }
    let specs;
    args.push("--");
    if !scope.iter().any(|entry| entry == REPO) {
        specs = scope
            .iter()
            .map(|entry| format!(":(literal,icase){entry}"))
            .collect::<Vec<_>>();
        args.extend(specs.iter().map(String::as_str));
    }
    let out = match git.local(&args) {
        Ok(out) => out,
        Err(error) => {
            return Check::new(
                "recent",
                CheckLevel::Warn,
                format!("git log failed: {error}"),
            );
        }
    };
    let details: Vec<_> = String::from_utf8_lossy(&out)
        .split([
            '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .filter(|line| !line.trim_matches(python_space).is_empty())
        .map(str::to_owned)
        .collect();
    let branch = &reference.short;
    if details.is_empty() {
        return Check::new(
            "recent",
            CheckLevel::Ok,
            format!("no commits on {branch} {description} touch your scope"),
        );
    }
    let count = details.len();
    let plural = if count == 1 { "commit" } else { "commits" };
    let more = if count == MAX_LISTED { "+" } else { "" };
    Check {
        name: "recent",
        level: CheckLevel::Warn,
        message: format!(
            "{count}{more} {plural} on {branch} {description} touch your scope; read them before you start"
        ),
        details,
    }
}

enum RecentBase {
    Commit(String),
    Edited(String),
}

fn packet_base(
    git: &Git<'_>,
    root: &Path,
    path: Option<&Path>,
    lease_start: Option<&str>,
) -> Option<(RecentBase, String)> {
    let short = |commit: &str| commit.chars().take(12).collect::<String>();
    if let Some(start) = lease_start.filter(|start| !start.is_empty()) {
        return Some((
            RecentBase::Commit(start.into()),
            format!("since the lease started at {}", short(start)),
        ));
    }
    let path = path?;
    if let (Ok(path), Ok(root)) = (resolve_with_missing(path), resolve_with_missing(root))
        && let Some(relative) = relative_path(&path, &root)
        && let Ok(relative) = path_to_posix(relative)
    {
        let relative = if relative.is_empty() { "." } else { &relative };
        if let Ok(out) = git.local(&[
            "log",
            "--no-show-signature",
            "-1",
            "--format=%H",
            "--",
            relative,
        ]) {
            let out = String::from_utf8_lossy(&out);
            let commit = out.trim_matches(python_space);
            if !commit.is_empty() {
                return Some((
                    RecentBase::Commit(commit.into()),
                    format!("since the packet was last committed ({})", short(commit)),
                ));
            }
        }
    }
    let moment = DateTime::<Utc>::from(path.metadata().ok()?.modified().ok()?);
    let stamp = moment.to_rfc3339_opts(SecondsFormat::Secs, true);
    let description = format!("since the packet was last edited ({stamp})");
    Some((RecentBase::Edited(stamp), description))
}

fn check_packet(task: Option<(&str, &PacketCheck)>) -> Check {
    let Some((task, result)) = task else {
        return Check::new("packet", CheckLevel::Info, "skipped: no --task");
    };
    let (errors, warnings): (Vec<_>, Vec<_>) = result
        .problems
        .iter()
        .partition(|problem| problem.level == "error");
    if errors
        .iter()
        .any(|problem| problem.code == "OAH_INTENT_SOURCE_MISSING")
    {
        return Check::new(
            "packet",
            CheckLevel::Abort,
            format!("there is no packet for {task}; create it with oah packet new {task}"),
        );
    }
    let (level, message) = if !errors.is_empty() {
        (
            CheckLevel::Abort,
            format!("the packet for {task} is not ready; fix it and run oah packet check {task}"),
        )
    } else {
        let intent = result
            .intent
            .as_ref()
            .expect("an error-free packet has an intent");
        if warnings.is_empty() {
            (
                CheckLevel::Ok,
                format!(
                    "{task}@r{} is accepted with {} success condition(s)",
                    intent.revision,
                    intent.acs().count()
                ),
            )
        } else {
            (
                CheckLevel::Warn,
                format!("{task}@r{} is accepted, with warnings", intent.revision),
            )
        }
    };
    Check {
        name: "packet",
        level,
        message,
        details: errors
            .into_iter()
            .chain(warnings)
            .map(ToString::to_string)
            .collect(),
    }
}
