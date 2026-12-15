use super::{Ctx, WorkflowError};
use crate::app::ProjectPin;
use crate::dto::{
    ActivityGate, ActivityGateState as State, ActivityInput, ActivityReport, ActivitySession,
    ActivitySessionState, SnapshotState, rfc3339_utc,
};
use crate::fsx::skill_publish::{EntryKind, EntryType, Folder, ProjectRoot, PublishError};
use crate::gates::ledger::{GateState, gate_state, parse_text};
use crate::gates::valid_task;
use crate::lease_document::{
    LeaseStatusEntry, LeaseStatusSnapshotError, with_desktop_lease_entries,
};
use crate::paths::ProjectKind;
use crate::{Coded, Error, scope};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use unicode_general_category::{GeneralCategory as Category, get_general_category};

mod git;
mod impact;
mod observation;
#[cfg(test)]
mod tests;

const SESSION_LIMIT: usize = 24;
const LEDGER_LIMIT: usize = 64;
const TASK_SCAN_LIMIT: usize = 1024;
const GATE_LIMIT: usize = 120;
const SCOPE_LIMIT: usize = 24;
const PATH_LIMIT: usize = 400;
const LEDGER_BYTES: usize = 256 * 1024;
const RESULT_BYTES: usize = 180 * 1024;
const UNREADABLE: &str = "activity-unreadable";
const UNSAFE_STORE: &str = "OAH_PROJECT_TOOLS_UNSAFE_STORE";

pub(super) fn run(
    ctx: &Ctx<'_>,
    held: &ProjectPin,
    pin: &ProjectRoot,
    input: &ActivityInput,
) -> Result<ActivityReport, Error> {
    if let ActivityInput::Impact { session_id, .. } = input
        && !valid_id(session_id)
    {
        return Err(crate::project_tools::runner::RunnerError::Request.into());
    }
    let unavailable = |reason| match input {
        ActivityInput::Snapshot => unavailable(reason),
        ActivityInput::Impact { session_id, .. } => impact::unavailable(session_id, reason),
    };
    let opened = ctx.session.project().ok_or(WorkflowError::ProjectChanged)?;
    if opened.id != held.project_id || opened.project.root != held.root {
        return Err(WorkflowError::ProjectChanged.into());
    }
    let root = pin.folder()?;
    if matches!(root.entry_kind(".git"), Ok(None)) {
        return Ok(unavailable("not-a-repository"));
    }
    let ProjectKind::Git { common_dir } = &opened.project.kind else {
        return Ok(unavailable(git::GIT_LAYOUT));
    };
    let Some(worktrees) = git::Worktrees::read(common_dir, ctx.cancel) else {
        ctx.cancel.check()?;
        return Ok(unavailable(git::GIT_LAYOUT));
    };
    if !worktrees.accepts(&held.root, &root) {
        return Ok(unavailable(git::GIT_LAYOUT));
    }
    let result = match state_folder(ctx, common_dir, &worktrees.common) {
        Ok((state_path, state)) => {
            let state = state.as_ref();
            let result = match input {
                ActivityInput::Snapshot => {
                    match lease_entries(&state_path, state, collect_sessions) {
                        Ok((leases, truncated)) => {
                            ctx.cancel.check()?;
                            project(ctx, &held.root, &root, &worktrees, state, leases, truncated)?
                        }
                        Err(reason) => unavailable(reason),
                    }
                }
                ActivityInput::Impact {
                    session_id,
                    secondary,
                } => {
                    match lease_entries(&state_path, state, |entries| {
                        impact::find(entries, session_id)
                    }) {
                        Ok(Ok(lease)) => {
                            impact::report(ctx, &opened, &worktrees, session_id, lease, *secondary)?
                        }
                        Ok(Err(reason)) | Err(reason) => unavailable(reason),
                    }
                }
            };
            if state.is_some_and(|folder| folder.check().is_err()) {
                unavailable(UNREADABLE)
            } else {
                result
            }
        }
        Err(reason) => unavailable(reason),
    };
    if !worktrees.accepts(&held.root, &root) {
        return Ok(unavailable(git::GIT_LAYOUT));
    }
    Ok(result)
}

fn lease_entries<T>(
    state_path: &Path,
    state: Option<&Folder>,
    project: impl FnOnce(&[LeaseStatusEntry<'_, '_>]) -> Result<T, serde_json::Error>,
) -> Result<T, &'static str> {
    with_desktop_lease_entries(
        state_path,
        || {
            let now = SystemTime::now();
            let mut stamp = rfc3339_utc(now);
            let micros = now
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_micros();
            if micros != 0 {
                stamp.pop();
                stamp.push_str(&format!(".{micros:06}Z"));
            }
            stamp
        },
        |name, limit| state.map_or(Ok(None), |dir| read_regular(dir, name, limit)),
        project,
    )
    .map_err(|error| match error {
        LeaseStatusSnapshotError::Storage(error) if error.code() != "OAH_STATE_IO" => error.code(),
        _ => UNREADABLE,
    })?
    .map_err(|_| "OAH_STATE_CORRUPT")
}

fn state_folder(
    ctx: &Ctx<'_>,
    common_path: &Path,
    common: &Folder,
) -> Result<(PathBuf, Option<Folder>), &'static str> {
    if let Some(value) = ctx.env.non_empty("OAH_STATE_DIR") {
        let path = Path::new(value);
        if !path.is_absolute() {
            return Err(UNSAFE_STORE);
        }
        return match path.canonicalize() {
            Ok(path) => {
                let folder = Folder::open_checked(&path).map_err(|_| UNREADABLE)?;
                Ok((path, Some(folder)))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((path.to_owned(), None)),
            Err(_) => Err(UNREADABLE),
        };
    }
    let state = match common.entry_kind("oah") {
        Ok(None) => None,
        Ok(Some(EntryKind::Folder)) => Some(common.folder("oah").map_err(|_| UNREADABLE)?),
        _ => return Err(UNREADABLE),
    };
    Ok((common_path.join("oah"), state))
}

struct SessionEntry {
    row: ActivitySession,
    expired: bool,
    scope: Vec<String>,
    ledgers: Vec<String>,
}

fn collect_sessions(
    entries: &[LeaseStatusEntry<'_, '_>],
) -> Result<(Vec<SessionEntry>, bool), serde_json::Error> {
    let mut ordered = Vec::new();
    for entry in entries {
        let Ok(id) = field::<String>(entry, "id") else {
            continue;
        };
        if valid_id(&id) {
            let created = field::<String>(entry, "created_at")?;
            ordered.push((entry.stale, created, id, entry));
        }
    }
    ordered.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
    let mut truncated = ordered.len() > SESSION_LIMIT;
    let mut leases = Vec::new();
    for (expired, created_at, id, entry) in ordered.into_iter().take(SESSION_LIMIT) {
        let scope = field::<Vec<String>>(entry, "scope")?;
        let ledgers = field::<Option<Vec<String>>>(entry, "gates")?.unwrap_or_default();
        truncated |= scope.len() > SCOPE_LIMIT || ledgers.len() > LEDGER_LIMIT;
        leases.push(SessionEntry {
            row: ActivitySession {
                id,
                task: field(entry, "task")?,
                agent: field(entry, "agent")?,
                worktree: field(entry, "worktree")?,
                branch: field(entry, "branch")?,
                created_at,
                expires_at: field(entry, "expires_at")?,
                state: if expired {
                    ActivitySessionState::Expired
                } else {
                    ActivitySessionState::Active
                },
                worktree_available: false,
                scope: scope
                    .iter()
                    .take(SCOPE_LIMIT)
                    .map(|item| plain(item, PATH_LIMIT))
                    .collect(),
                overlaps: Vec::new(),
            },
            expired,
            scope,
            ledgers,
        });
    }
    Ok((leases, truncated))
}

fn field<T: serde::de::DeserializeOwned>(
    entry: &LeaseStatusEntry<'_, '_>,
    name: &str,
) -> Result<T, serde_json::Error> {
    serde_json::from_str(entry.core_field(name).unwrap_or("null"))
}

fn valid_id(id: &str) -> bool {
    id.len() <= 96
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

struct LedgerSource {
    folder: Folder,
    root: PathBuf,
    relative: String,
    owner: Option<(bool, Option<String>)>,
}

fn project(
    ctx: &Ctx<'_>,
    root: &Path,
    folder: &Folder,
    worktrees: &git::Worktrees,
    state: Option<&Folder>,
    leases: Vec<SessionEntry>,
    mut truncated: bool,
) -> Result<ActivityReport, Error> {
    let mut sources = Vec::new();
    let (defaults, more_tasks) = match default_ledgers(folder) {
        Ok(found) => found,
        Err(_) => return Ok(unavailable(UNREADABLE)),
    };
    truncated |= more_tasks;
    let mut positions = HashMap::new();
    for relative in defaults {
        positions.insert((root.to_owned(), relative.clone()), sources.len());
        sources.push(LedgerSource {
            folder: folder.clone(),
            root: root.to_owned(),
            relative,
            owner: None,
        });
    }
    let mut sessions = Vec::new();
    let scope_refs: Vec<Vec<&str>> = leases
        .iter()
        .map(|lease| lease.scope.iter().map(String::as_str).collect())
        .collect();
    for (index, entry) in leases.iter().enumerate() {
        ctx.cancel.check()?;
        let mut row = entry.row.clone();
        if !entry.expired {
            row.overlaps = leases
                .iter()
                .enumerate()
                .filter(|(other, lease)| {
                    !lease.expired
                        && lease.row.id != row.id
                        && scope::overlaps(&scope_refs[index], &scope_refs[*other])
                })
                .map(|(_, lease)| lease.row.id.clone())
                .collect();
        }
        if let Some((bound, folder)) = worktrees.bind(&row.worktree) {
            row.worktree_available = true;
            if valid_task(&row.task) {
                let fallback = [default_ledger(&row.task)];
                let declared = if entry.ledgers.is_empty() {
                    &fallback[..]
                } else {
                    &entry.ledgers
                };
                for name in declared
                    .iter()
                    .take(LEDGER_LIMIT)
                    .filter(|name| safe_relative(name))
                {
                    ctx.cancel.check()?;
                    if !ledger_present(&folder, name) {
                        continue;
                    }
                    let position = *positions
                        .entry((bound.clone(), name.clone()))
                        .or_insert_with(|| {
                            sources.push(LedgerSource {
                                folder: folder.clone(),
                                root: bound.clone(),
                                relative: name.clone(),
                                owner: None,
                            });
                            sources.len() - 1
                        });
                    let owner = &mut sources[position].owner;
                    match owner {
                        None => *owner = Some((entry.expired, Some(row.id.clone()))),
                        Some((expired, id))
                            if *expired == entry.expired
                                && id.as_ref().is_some_and(|id| id != &row.id) =>
                        {
                            *id = None;
                        }
                        _ => {}
                    }
                }
            }
        }
        row.task = plain(&row.task, 200);
        row.agent = plain(&row.agent, 64);
        row.worktree = plain(&row.worktree, PATH_LIMIT);
        row.branch = row.branch.map(|branch| plain(&branch, 200));
        sessions.push(row);
    }
    let mut gates = Vec::new();
    truncated |= sources.len() > LEDGER_LIMIT;
    for source in sources.iter().take(LEDGER_LIMIT) {
        ctx.cancel.check()?;
        append_gates(source, state, &sessions, &mut gates);
        if gates.len() > GATE_LIMIT {
            truncated = true;
            gates.truncate(GATE_LIMIT);
            break;
        }
    }
    bound_rows(&mut gates, &mut sessions, &mut truncated);
    Ok(ActivityReport::Snapshot {
        state: SnapshotState::Ready,
        reason: None,
        sessions,
        gates,
        truncated,
    })
}

fn default_ledger(task: &str) -> String {
    format!(".oah/tasks/{task}/GATES.md")
}

fn default_ledgers(folder: &Folder) -> Result<(Vec<String>, bool), PublishError> {
    let mut ledgers = Vec::new();
    if folder.entry_kind("GATES.md")?.is_some() {
        ledgers.push("GATES.md".to_owned());
    }
    let Ok(Some(tasks)) = descend(folder, ".oah/tasks") else {
        return Ok((ledgers, false));
    };
    let listing = tasks.list(TASK_SCAN_LIMIT)?;
    for child in listing.entries {
        if valid_task(&child.name) {
            let name = default_ledger(&child.name);
            if ledger_present(folder, &name) {
                ledgers.push(name);
            }
        }
    }
    Ok((ledgers, listing.truncated))
}

fn safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', '\0'])
        && !(path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && path.as_bytes().get(1) == Some(&b':'))
        && !path.split('/').any(|part| part == "..")
        && !path.starts_with('/')
}

fn descend(root: &Folder, relative: &str) -> Result<Option<Folder>, PublishError> {
    let mut folder = root.clone();
    for part in relative.split('/') {
        match folder.working_entry_type(part)? {
            Some(EntryType::Folder) => folder = folder.working_folder(part)?,
            None => return Ok(None),
            _ => return Err(PublishError::UnsafePath),
        }
    }
    Ok(Some(folder))
}

fn ledger_location<'a>(
    root: &Folder,
    relative: &'a str,
) -> Result<Option<(Folder, &'a str)>, PublishError> {
    if let Some((parent, name)) = relative.rsplit_once('/') {
        Ok(descend(root, parent)?.map(|folder| (folder, name)))
    } else {
        Ok(Some((root.clone(), relative)))
    }
}

fn ledger_present(root: &Folder, relative: &str) -> bool {
    match ledger_location(root, relative) {
        Ok(Some((folder, name))) => !matches!(folder.working_entry_type(name), Ok(None)),
        Ok(None) => false,
        Err(_) => true,
    }
}

fn read_regular(folder: &Folder, name: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut file = match folder.open_working_file(name) {
        Ok(file) => file,
        Err(PublishError::Io(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(invalid_file()),
    };
    let before = file.metadata()?;
    if before.len() > limit as u64 {
        return Err(invalid_file());
    }
    let mut bytes = Vec::new();
    (&mut file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    if bytes.len() > limit
        || before.len() != after.len()
        || before.modified()? != after.modified()?
    {
        return Err(invalid_file());
    }
    folder.check().map_err(|_| invalid_file())?;
    Ok(Some(bytes))
}

fn invalid_file() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

fn append_gates(
    source: &LedgerSource,
    state: Option<&Folder>,
    sessions: &[ActivitySession],
    rows: &mut Vec<ActivityGate>,
) {
    let owner = source.owner.as_ref().and_then(|(_, id)| id.as_ref());
    let fallback = |title: &str, state| ActivityGate {
        id: "ledger".into(),
        title: title.into(),
        ledger: plain(&source.relative, PATH_LIMIT),
        session_id: owner.cloned(),
        state,
        evidence: None,
    };
    let read = ledger_location(&source.folder, &source.relative)
        .map_err(|_| invalid_file())
        .and_then(|location| {
            location.map_or(Ok(None), |(folder, name)| {
                read_regular(&folder, name, LEDGER_BYTES)
            })
        });
    let raw = match read {
        Ok(Some(raw)) => raw,
        Ok(None) => return,
        Err(_) => {
            rows.push(fallback("Gate ledger unavailable", State::Unavailable));
            return;
        }
    };
    let parsed = std::str::from_utf8(&raw).ok().map(parse_text);
    let Some(parsed) = parsed.filter(|ledger| ledger.errors.is_empty()) else {
        rows.push(fallback("Gate ledger is invalid", State::Invalid));
        return;
    };
    let observed =
        observation::Observation::read(state, &source.root, &source.relative, &raw, |id| {
            sessions.iter().any(|session| session.id == id)
        });
    let remaining = GATE_LIMIT + 1 - rows.len();
    for gate in parsed.gates.iter().take(remaining) {
        let recorded = gate_state(gate, &parsed.abandoned);
        let action = observed.action(&gate.id);
        let (state, evidence, actor) = if let Some(why) = parsed.abandoned.get(&gate.id) {
            let state = if parsed.deferred.contains_key(&gate.id) {
                State::Landing
            } else {
                State::Abandoned
            };
            (state, Some(why), owner)
        } else if observed.running && gate.runnable() {
            (State::Running, None, observed.session.as_ref())
        } else if action == Some("failed") {
            (State::Failed, None, observed.session.as_ref())
        } else if matches!(action, Some("stale" | "invalidated"))
            || recorded == GateState::StaleUnmet
        {
            (State::Stale, None, owner)
        } else if recorded == GateState::UnmetNoEvidence {
            (State::MissingEvidence, None, owner)
        } else if recorded == GateState::Met {
            let actor = observed.session.as_ref().filter(|_| action == Some("run"));
            (State::Passed, gate.evidence.as_ref(), actor)
        } else {
            (State::Pending, None, owner)
        };
        rows.push(ActivityGate {
            id: plain(&gate.id, 96),
            title: plain(&gate.title, 200),
            ledger: plain(&source.relative, PATH_LIMIT),
            session_id: actor.cloned(),
            state,
            evidence: evidence
                .filter(|text| !text.is_empty())
                .map(|text| plain(text, 250)),
        });
    }
}

fn unavailable(reason: &str) -> ActivityReport {
    ActivityReport::Snapshot {
        state: SnapshotState::Unavailable,
        reason: Some(reason.to_owned()),
        sessions: Vec::new(),
        gates: Vec::new(),
        truncated: false,
    }
}

fn plain(text: &str, limit: usize) -> String {
    text.chars()
        .take(limit)
        .map(|ch| {
            if ch != ' '
                && matches!(
                    get_general_category(ch),
                    Category::Control
                        | Category::Format
                        | Category::Unassigned
                        | Category::PrivateUse
                        | Category::Surrogate
                        | Category::SpaceSeparator
                        | Category::LineSeparator
                        | Category::ParagraphSeparator
                )
            {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

fn json_bytes(row: &impl Serialize) -> usize {
    let json = serde_json::to_string(row).expect("Activity DTOs contain only JSON values");
    json.chars()
        .map(|ch| if ch.is_ascii() { 1 } else { 6 * ch.len_utf16() })
        .sum()
}

fn bound_rows(
    gates: &mut Vec<ActivityGate>,
    sessions: &mut Vec<ActivitySession>,
    truncated: &mut bool,
) {
    let mut bytes = json_bytes(&ActivityReport::Snapshot {
        state: SnapshotState::Ready,
        reason: None,
        sessions: Vec::new(),
        gates: Vec::new(),
        truncated: *truncated,
    });
    for (count, size) in [
        (gates.len(), gates.iter().map(json_bytes).sum::<usize>()),
        (sessions.len(), sessions.iter().map(json_bytes).sum()),
    ] {
        bytes += size + count.saturating_sub(1);
    }
    while bytes > RESULT_BYTES {
        let removed = if let Some(gate) = gates.pop() {
            json_bytes(&gate) + usize::from(!gates.is_empty())
        } else if let Some(session) = sessions.pop() {
            json_bytes(&session) + usize::from(!sessions.is_empty())
        } else {
            break;
        };
        bytes -= removed + usize::from(!*truncated);
        *truncated = true;
    }
}
