mod git;
mod history;
mod publication;
#[cfg(target_os = "macos")]
mod recovery;

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use super::{ReadError, capture, digest, directory};
use crate::fsx::LockOptions;
use crate::intent::{self, Binding};
use crate::lease_document::{
    DesignField, LeaseStatusSnapshotError, StateLock, StateLockError, check_pending, path_to_posix,
    with_lease_status_entries,
};
use crate::paths::{self, Env};
use crate::{Coded, privacy, toolupdate};

const RECORDED: &str = "OAH_FIX_RECORDED: the manual correction is recorded and bound; run oah review --task <task> for the next round.";
const NEXT: &str = "oah review --task <task>";

pub enum Recovery<'a> {
    Bind { engine: Option<&'a str> },
    Abort,
}

pub fn recover(env: &Env, task: &str, mode: Recovery<'_>) -> Option<Result<Report, Error>> {
    #[cfg(target_os = "macos")]
    {
        recovery::run(env, task, mode)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (env, task, mode);
        None
    }
}

#[derive(Debug)]
pub struct Error(&'static str);

impl Error {
    pub fn new(code: &'static str) -> Self {
        Self(code)
    }

    pub fn code(&self) -> &'static str {
        self.0
    }

    pub fn exit_code(&self) -> u8 {
        match self.0 {
            "OAH_USAGE" => 2,
            "OAH_FIX_GIT_FAILED"
            | "OAH_REVIEW_GIT_FAILED"
            | "OAH_REVIEW_RECORD_EXISTS"
            | "OAH_RUN_PATH_UNSAFE"
            | "OAH_STATE_IO"
            | "OAH_STATE_CORRUPT"
            | "OAH_STATE_PENDING"
            | "OAH_STATE_LOCK_TIMEOUT"
            | "OAH_NOT_A_REPO"
            | "OAH_GIT_MISSING" => 69,
            _ => 1,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self.0 {
            "OAH_USAGE" => {
                "the correction arguments are invalid; run oah fix --help and retry with the required options."
            }
            "OAH_FIX_WORKER_REFUSED" => {
                "dispatched workers cannot run corrections; return the work to the dispatcher to run oah fix."
            }
            "OAH_TASK_INVALID" => {
                "the task identifier is invalid; use a simple task name and retry oah fix."
            }
            "OAH_FIX_SENSITIVE_SCOPE" => {
                "scope metadata contains a credential; remove it from the lease and packet scope before retrying oah fix."
            }
            "OAH_FIX_SENSITIVE_INPUT" => {
                "a correction brief input contains a credential; remove it from the accepted packet or review inputs and review again before retrying oah fix."
            }
            "OAH_FIX_SENSITIVE_METADATA" => {
                "task or directory metadata contains a credential; use credential-free metadata and bind the task again before retrying oah fix."
            }
            "OAH_INTENT_NOT_CURRENT" => {
                "the intent is unbound, missing, stale or not committed as bound; accept and bind the committed packet with oah start, then retry."
            }
            "OAH_INTENT_SOURCE_MISMATCH" => {
                "the intent differs from the reviewed binding; run oah review --task <task> for the accepted intent before correcting it."
            }
            "OAH_DESIGN_RECORD_INVALID" => {
                "the task's stored design record is invalid evidence; its bytes are kept. Start the task again with oah start --packet."
            }
            "OAH_WORKTREE_UNRESOLVED" => {
                "the leased worktree cannot be resolved; restore that worktree, then retry."
            }
            "OAH_LEASE_CHANGED" => {
                "the dispatch lease changed; check oah status and bind the accepted packet before retrying."
            }
            "OAH_FIX_BUSY" => {
                "another correction or review is running; wait for it to finish, then retry."
            }
            "OAH_FIX_ATTEMPT_UNFINISHED" => {
                "an attempt is unfinished; inspect the worktree, then run oah fix --abort --task <task>."
            }
            "OAH_FIX_BIND_REQUIRED" => {
                "an applied correction needs binding; commit the correction, then run oah fix --bind --task <task>."
            }
            "OAH_FIX_HISTORY_INVALID" => {
                "the correction history or its digests are invalid; restore the original task records before retrying."
            }
            "OAH_FIX_NOTHING_TO_FIX" => {
                "no findings remain to correct; run oah review --task <task> for the next round."
            }
            "OAH_FIX_NOTHING_TO_BIND" => {
                "no applied attempt awaits binding; run oah fix or record a manual correction."
            }
            "OAH_FIX_MANIFEST_INVALID" => {
                "the correction manifest is invalid; restore its original run metadata, then rerun oah fix --bind --task <task>."
            }
            "OAH_FIX_NOTHING_TO_ABORT" => {
                "no unfinished attempt remains; inspect the records and run oah fix --bind --task <task> if a committed correction awaits binding."
            }
            "OAH_FIX_NOT_REQUESTED" => {
                "the review has converged or needs a decision; inspect it and use oah review --decision before requesting another correction."
            }
            "OAH_FIX_DIRTY_TREE" => {
                "the worktree or index contains uncommitted changes; inspect and commit or restore them before retrying."
            }
            "OAH_FIX_HEAD_UNRELATED" => {
                "HEAD does not descend from the reviewed commit; return to the reviewed branch before retrying."
            }
            "OAH_FIX_FINDING_UNKNOWN" => {
                "the selection is not a P0/P1 finding of the latest receipt; inspect that receipt and retry with its finding IDs."
            }
            "OAH_FIX_NOT_COMMITTED" => {
                "the correction is not committed; inspect git diff, stage intended files and commit with an Agent-Engine: codex trailer, then run oah fix --bind --task <task>."
            }
            "OAH_FIX_TRAILER_MISSING" => {
                "a correction commit has no known author engine; add its Agent-Engine trailer before retrying."
            }
            "OAH_FIX_ENGINE_MISMATCH" => {
                "the commits do not match the correction engine; use an Agent-Engine: codex trailer or record the replacement author with --engine before retrying."
            }
            "OAH_FIX_GIT_FAILED" => {
                "Git inspection failed; check Git access and the worktree, then retry."
            }
            "OAH_REVIEW_GIT_FAILED" => {
                "review Git inspection failed; check Git access and the worktree, then retry."
            }
            "OAH_REVIEW_RECORD_EXISTS" => {
                "a review record already exists; inspect the task history before retrying."
            }
            "OAH_REVIEW_STATE_INVALID" => {
                "saved task stop, limit or count state is invalid; restore the original rounds.jsonl against the task receipts, preserving spent rounds and pending stops, then retry."
            }
            "OAH_FIX_STATE_CHANGED" => {
                "correction inputs changed before publication; inspect the task records and retry; settle an unfinished attempt with oah fix --abort first."
            }
            "OAH_RUN_PATH_UNSAFE" => {
                "the run path is unsafe; restore the original state directory before retrying."
            }
            "OAH_STATE_IO" => {
                "state storage failed; check storage permissions and available space before retrying."
            }
            "OAH_STATE_CORRUPT" => {
                "state storage is invalid; restore the original state records before retrying."
            }
            "OAH_STATE_PENDING" => {
                "a state transaction is pending; recover the state transaction before retrying."
            }
            "OAH_STATE_LOCK_TIMEOUT" => {
                "state storage is busy; wait for the other operation to finish before retrying."
            }
            "OAH_NOT_A_REPO" => {
                "no repository is available; run oah fix inside the leased Git worktree."
            }
            "OAH_GIT_MISSING" => {
                "Git is unavailable; install Git and retry in the leased worktree."
            }
            _ => {
                "the correction failed; inspect the worktree and task records, then retry oah fix."
            }
        };
        write!(f, "{}: {message}", self.0)
    }
}

#[derive(Serialize)]
pub struct Report {
    code: &'static str,
    exit_code: u8,
    pub message: String,
    pub lines: Vec<String>,
    warnings: Vec<String>,
    attempt_id: String,
    outcome: &'static str,
    records: Vec<publication::Published>,
    commands: Vec<String>,
    next_command: Option<&'static str>,
    run_dir: Option<String>,
    run_id: Option<String>,
}

#[derive(PartialEq)]
struct Target {
    core: Value,
    design: Option<String>,
    design_invalid: bool,
}

fn target(state: &Path, task: &str) -> Result<Option<Target>, Error> {
    with_lease_status_entries(state, publication::timestamp, |doc, entries| {
        entries
            .iter()
            .find(|entry| !entry.stale && entry.record.task == task.as_bytes())
            .map(|entry| {
                let raw = doc.raw.ok_or(Error("OAH_STATE_CORRUPT"))?;
                let core = entry
                    .record
                    .core
                    .iter()
                    .map(|member| {
                        let key = std::str::from_utf8(&member.name)
                            .map_err(|_| Error("OAH_STATE_CORRUPT"))?;
                        let val = serde_json::from_slice(&raw[member.value_span.clone()])
                            .map_err(|_| Error("OAH_STATE_CORRUPT"))?;
                        Ok((key.to_owned(), val))
                    })
                    .collect::<Result<serde_json::Map<String, Value>, Error>>()?;
                let design = match &entry.record.design {
                    DesignField::Valid { span } => Some(
                        String::from_utf8(raw[span.clone()].to_vec())
                            .map_err(|_| Error("OAH_STATE_CORRUPT"))?,
                    ),
                    _ => None,
                };
                Ok(Target {
                    core: Value::Object(core),
                    design,
                    design_invalid: matches!(entry.record.design, DesignField::Invalid(_)),
                })
            })
            .transpose()
    })
    .map_err(|error| match error {
        LeaseStatusSnapshotError::Storage(error) => Error(error.code()),
        LeaseStatusSnapshotError::Comparison(_) => Error("OAH_STATE_CORRUPT"),
    })?
}

pub(super) fn linked(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

fn guard_path(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) if linked(&meta) => Err(Error("OAH_RUN_PATH_UNSAFE")),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(Error("OAH_STATE_IO")),
    }
}

fn existing_lock(dir: &Path, name: &str, task_lock: bool) -> Result<StateLock, Error> {
    let mut options = LockOptions::default();
    if task_lock {
        options.wait = Duration::ZERO;
    }
    StateLock::acquire_existing(dir, OsStr::new(name), options).map_err(|err| match err {
        StateLockError::Timeout if task_lock => Error("OAH_FIX_BUSY"),
        StateLockError::Io(e) if e.kind() == io::ErrorKind::NotFound => {
            Error("OAH_INTENT_NOT_CURRENT")
        }
        e => Error(e.code()),
    })
}

fn task_lock(folder: &Path) -> Result<StateLock, Error> {
    let locks = folder.join(".locks");
    guard_path(&locks)?;
    let path = locks.join("task.lock");
    guard_path(&path)?;
    if !path.is_file() {
        let receipts = match fs::read_dir(folder) {
            Ok(entries) => entries.filter_map(Result::ok).any(|entry| {
                let name = entry.file_name();
                name.to_str()
                    .is_some_and(|name| name.starts_with('R') && name.ends_with(".json"))
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(_) => return Err(Error("OAH_STATE_IO")),
        };
        return Err(Error(if receipts {
            "OAH_FIX_HISTORY_INVALID"
        } else {
            "OAH_FIX_NOTHING_TO_FIX"
        }));
    }
    existing_lock(&locks, "task.lock", true)
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

struct Redactor<F>(F);

impl<F: Fn(&str) -> String> Redactor<F> {
    fn credential(&self, value: &str) -> bool {
        [value, &value.replace("\r\n", "\n")]
            .into_iter()
            .any(|value| {
                (self.0)(value) != value
                    || matches!(privacy::screen_local(value), Some("key" | "env-secret"))
            })
    }

    fn sensitive(&self, value: &Value) -> bool {
        match value {
            Value::String(value) => self.credential(value),
            Value::Object(values) => values
                .iter()
                .any(|(key, value)| self.credential(key) || self.sensitive(value)),
            Value::Array(values) => values.iter().any(|value| self.sensitive(value)),
            _ => false,
        }
    }
}

fn binding<'a>(value: &'a Value, root: &Path) -> Result<BindingSource<'a>, Error> {
    let acs = value["acs"]
        .as_array()
        .ok_or(Error("OAH_INTENT_NOT_CURRENT"))?;
    let source = BindingSource {
        raw: value,
        acs: acs.iter().map(|value| string(value).to_owned()).collect(),
        revision: value["revision"].to_string(),
    };
    source.relative(root)?;
    if intent::explain_binding(Some(source.as_binding()), root)
        .is_none_or(|(state, _)| state != "current")
    {
        return Err(Error("OAH_INTENT_NOT_CURRENT"));
    }
    Ok(source)
}

struct BindingSource<'a> {
    raw: &'a Value,
    acs: Vec<String>,
    revision: String,
}

impl BindingSource<'_> {
    fn as_binding(&self) -> Binding<'_> {
        Binding {
            source: string(&self.raw["source"]),
            id: string(&self.raw["id"]),
            revision_decimal: &self.revision,
            digest: string(&self.raw["digest"]),
            acs: &self.acs,
        }
    }

    fn relative(&self, root: &Path) -> Result<String, Error> {
        let path = intent::source_path(Path::new(self.as_binding().source), root)
            .ok_or(Error("OAH_INTENT_NOT_CURRENT"))?;
        let relative = path
            .strip_prefix(root)
            .ok()
            .and_then(|path| path_to_posix(path).ok())
            .ok_or(Error("OAH_INTENT_NOT_CURRENT"))?;
        Ok(relative)
    }
}

struct Task {
    state: PathBuf,
    folder: PathBuf,
    root: PathBuf,
    lease: Target,
}

fn locate(
    env: &Env,
    task: &str,
    redactor: &Redactor<impl Fn(&str) -> String>,
) -> Result<PathBuf, Error> {
    if env.var("OAH_WORKER") == Some(OsStr::new("1")) {
        return Err(Error("OAH_FIX_WORKER_REFUSED"));
    }
    let state = paths::git_run_state(env)
        .map_err(|e| {
            Error(if e.code() == "OAH_GIT_MISSING" {
                e.code()
            } else {
                "OAH_NOT_A_REPO"
            })
        })?
        .ok_or(Error("OAH_NOT_A_REPO"))?;
    if [env.cwd(), &state]
        .iter()
        .any(|path| redactor.credential(&path.to_string_lossy()))
    {
        return Err(Error("OAH_FIX_SENSITIVE_METADATA"));
    }
    let state = env.cwd().join(state);
    if !state.join(".lock").is_file() {
        return Err(Error("OAH_INTENT_NOT_CURRENT"));
    }
    if !intent::valid_id(task) || redactor.credential(task) {
        return Err(Error("OAH_TASK_INVALID"));
    }
    paths::canonical_folder(&state).map_err(|_| Error("OAH_STATE_IO"))
}

impl Task {
    fn load(
        state: PathBuf,
        task: &str,
        redactor: &Redactor<impl Fn(&str) -> String>,
    ) -> Result<Self, Error> {
        let reviews = state.join("reviews");
        let folder = reviews.join(task);
        directory(&reviews).map_err(read_error)?;
        directory(&folder).map_err(read_error)?;
        check_pending(&state).map_err(|e| Error(e.code()))?;
        let lease = target(&state, task)?.ok_or(Error("OAH_INTENT_NOT_CURRENT"))?;
        if lease.design_invalid {
            return Err(Error("OAH_DESIGN_RECORD_INVALID"));
        }
        if redactor.sensitive(&lease.core["scope"]) {
            return Err(Error("OAH_FIX_SENSITIVE_SCOPE"));
        }
        if redactor.sensitive(&lease.core)
            || lease.design.as_ref().is_some_and(|raw| {
                serde_json::from_str(raw).map_or(true, |value| redactor.sensitive(&value))
            })
        {
            return Err(Error("OAH_FIX_SENSITIVE_METADATA"));
        }
        let id = string(&lease.core["id"]);
        if id.len() != 16
            || !id
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return Err(Error("OAH_STATE_CORRUPT"));
        }
        let root = PathBuf::from(string(&lease.core["worktree"]));
        if !root.is_absolute() || !root.is_dir() {
            return Err(Error("OAH_WORKTREE_UNRESOLVED"));
        }
        let root = paths::canonical_folder(&root).map_err(|_| Error("OAH_WORKTREE_UNRESOLVED"))?;
        Ok(Self {
            state,
            folder,
            root,
            lease,
        })
    }

    fn publication_lock(&self) -> Result<StateLock, Error> {
        let lock = existing_lock(&self.state, ".lock", false)?;
        guard_path(&self.state.join("transaction.json"))?;
        check_pending(&self.state).map_err(|e| Error(e.code()))?;
        Ok(lock)
    }

    fn check_publication(
        &self,
        task: &str,
        state_lock: &StateLock,
        lock: &StateLock,
    ) -> Result<(), Error> {
        state_lock
            .verify_named(&self.state, OsStr::new(".lock"))
            .and_then(|()| lock.verify_named(&self.folder.join(".locks"), OsStr::new("task.lock")))
            .map_err(|_| Error("OAH_FIX_STATE_CHANGED"))?;
        check_pending(&self.state).map_err(|e| Error(e.code()))?;
        if target(&self.state, task)?.as_ref() != Some(&self.lease) {
            return Err(Error("OAH_LEASE_CHANGED"));
        }
        Ok(())
    }
}

pub fn record(env: &Env, task: &str, engine: &str, findings: &[&str]) -> Result<Report, Error> {
    if !matches!(engine, "human" | "claude") {
        return Err(Error("OAH_USAGE"));
    }
    let redactor = Redactor(toolupdate::credential_redactor(env));
    let target = Task::load(locate(env, task, &redactor)?, task, &redactor)?;
    let Task {
        state,
        folder,
        root,
        lease,
    } = &target;
    let git_env = env.clone().with("GIT_NO_LAZY_FETCH", "1");
    let git = git::Git::new(&git_env, root)?;
    let accepted = binding(&lease.core["intent"], root)?;
    let source = accepted.relative(root)?;
    let bound = accepted.as_binding();
    let current = git
        .packet("HEAD", &source)
        .ok_or(Error("OAH_INTENT_NOT_CURRENT"))?;
    if !intent::parse(&current).is_ok_and(|parsed| parsed.digest == bound.digest) {
        return Err(Error("OAH_INTENT_NOT_CURRENT"));
    }

    let lock = task_lock(folder)?;
    guard_path(&folder.join(super::INDEX))?;
    let history = capture(state, task).map_err(read_error)?;
    let attempts = history::attempts(&history, &redactor)?;
    guard_path(&folder.join(super::round_log::LOG))?;
    let receipt = history::source(&history, &redactor, findings)?;
    let head = git.head()?;
    history::check_source(&history, &git, &attempts, receipt, &head)?;
    if !git.clean(&head)? {
        return Err(Error("OAH_FIX_DIRTY_TREE"));
    }
    let reviewed = string(&receipt.record["head"]);
    if !git.ancestor(reviewed, &head) {
        return Err(Error("OAH_FIX_HEAD_UNRELATED"));
    }
    let Some(reviewed_packet) = git.packet(reviewed, &source) else {
        return Err(Error("OAH_INTENT_SOURCE_MISMATCH"));
    };
    let intent_evidence = json!({"acs": bound.acs, "id": bound.id, "digest": bound.digest,
        "source": bound.source, "revision": accepted.raw["revision"]});
    if receipt.record["intent"] != intent_evidence
        || receipt.record["intent_digest"] != bound.digest
        || !intent::parse(&reviewed_packet).is_ok_and(|parsed| {
            parsed.digest == bound.digest
                && parsed.id == bound.id
                && parsed.revision.to_string() == bound.revision_decimal
                && parsed.acs().eq(bound.acs.iter().map(String::as_str))
        })
        || history::raw_section(&reviewed_packet) != history::raw_section(&current)
    {
        return Err(Error("OAH_INTENT_SOURCE_MISMATCH"));
    }
    let selected = history::select(receipt, &attempts, findings)?;
    let before = history::before(&git, receipt, &attempts, &head);
    if before == head {
        return Err(Error("OAH_FIX_NOT_COMMITTED"));
    }
    let commits = git.authored(before, &head, engine)?;
    let id = history::next_id(&history)?;
    let outcome = publication::plan(
        publication::Correction {
            task,
            id: &id,
            receipt,
            selected: &selected,
            engine,
            before,
            head: &head,
            commits: &commits,
        },
        &redactor,
    )?;

    let state_lock = target.publication_lock()?;
    target.check_publication(task, &state_lock, &lock)?;
    if !publication::unchanged(state, task, &history, &[])?
        || git.head()? != head
        || git.packet(&head, &source).as_ref() != Some(&current)
        || binding(&lease.core["intent"], root).is_err()
        || !git.clean(&head)?
    {
        return Err(Error("OAH_FIX_STATE_CHANGED"));
    }
    let records = publication::publish(
        folder,
        outcome,
        history.index.as_deref().unwrap_or_default(),
        |owned| {
            target.check_publication(task, &state_lock, &lock)?;
            if !publication::unchanged(state, task, &history, owned)? || git.head()? != head {
                return Err(Error("OAH_FIX_STATE_CHANGED"));
            }
            Ok(())
        },
    )?;
    Ok(Report {
        code: "OAH_FIX_RECORDED",
        exit_code: 0,
        message: RECORDED.into(),
        lines: vec![format!(
            "OAH_FIX_RECORDED: {} commit(s), head {head}; run oah review next.",
            commits.len()
        )],
        warnings: Vec::new(),
        attempt_id: id,
        outcome: "applied",
        records,
        commands: Vec::new(),
        next_command: Some(NEXT),
        run_dir: None,
        run_id: None,
    })
}

fn read_error(error: ReadError) -> Error {
    Error(error.code())
}
