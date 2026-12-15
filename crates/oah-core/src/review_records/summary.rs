mod proof;
mod report;

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use super::{Entry, Records, jsonl, load, shape};
use crate::config::{ConfigError, SourceConfig};
use crate::dto::rfc3339_utc;
use crate::fsx::read_regular_optional;
use crate::intent::{self, Binding, explain_binding};
use crate::lease_document::{
    LeaseStatusSnapshotError, gate_design_keys, with_lease_status_entries,
};
use crate::paths::{Env, PathsError, ProjectKind, find_git, locate_project, verify_lease_worktree};
use crate::{Coded, proc};

const CONFIG: &str = ".oah/config.toml";
const REPAIR: &str =
    "repair what the status and history problems name, or the review settings, first";

#[derive(Debug)]
pub struct Error {
    pub code: &'static str,
    pub message: String,
    pub exit: u8,
}

impl Error {
    fn environment(error: impl Coded) -> Self {
        Self::new(error.code(), error.message(), 69)
    }

    pub fn paths(error: PathsError) -> Self {
        Self::new(error.code(), error.message(), 69)
    }

    fn config(error: ConfigError) -> Self {
        Self::new(error.code(), error.message(), 69)
    }

    fn new(code: &'static str, message: impl Into<String>, exit: u8) -> Self {
        Self {
            code,
            message: message.into(),
            exit,
        }
    }

    fn empty(message: String) -> Self {
        Self::new("OAH_REVIEW_SUMMARY_EMPTY", message, 1)
    }
}

struct Git<'a> {
    env: &'a Env,
    root: &'a Path,
    exe: PathBuf,
}

impl Git<'_> {
    fn run(&self, args: &[&str]) -> Result<proc::Output, Error> {
        let mut argv = vec!["--no-pager", "--literal-pathspecs"];
        argv.extend_from_slice(args);
        proc::run_args_in(
            self.env,
            &self.exe,
            &argv,
            Duration::from_secs(30),
            8 * 1024 * 1024,
            Some(self.root),
            None,
        )
        .map_err(|error| self.failed(error.to_string()))
    }

    fn failed(&self, detail: impl Into<String>) -> Error {
        Error::new("OAH_REVIEW_GIT_FAILED", detail, 1)
    }

    fn checked(&self, args: &[&str]) -> Result<Vec<u8>, Error> {
        let result = self.run(args)?;
        if !result.status.success() {
            return Err(self.failed(format!("git {} failed ({})", args[0], result.status)));
        }
        Ok(result.stdout)
    }

    fn head(&self) -> Result<Option<String>, Error> {
        let result = self.run(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?;
        if result.status.code() == Some(1) && result.stderr.is_empty() {
            let branch = self.checked(&["symbolic-ref", "--quiet", "HEAD"])?;
            if let Ok(branch) = std::str::from_utf8(branch.trim_ascii_end())
                && branch.starts_with("refs/heads/")
            {
                let exists = self.run(&["show-ref", "--verify", "--quiet", branch])?;
                if exists.status.code() == Some(1) && exists.stderr.is_empty() {
                    return Ok(None);
                }
            }
        }
        let head = std::str::from_utf8(result.stdout.trim_ascii()).ok();
        if let Some(head) = head.filter(|head| result.status.success() && shape::valid_sha(head)) {
            return Ok(Some(head.into()));
        }
        Err(self.failed("git could not resolve HEAD"))
    }

    fn ancestor(&self, base: &str, head: &str) -> bool {
        self.run(&["merge-base", "--is-ancestor", base, head])
            .is_ok_and(|out| out.status.success())
    }

    fn blob(&self, commit: &str, path: &str) -> Result<Option<Vec<u8>>, Error> {
        let listing = self.checked(&["ls-tree", "-z", "--full-tree", commit, "--", path])?;
        if listing.is_empty() {
            return Ok(None);
        }
        let entry = listing.strip_suffix(b"\0").and_then(|bytes| {
            let tab = bytes.iter().position(|b| *b == b'\t')?;
            let (meta, name) = bytes.split_at(tab);
            (name[1..] == *path.as_bytes()).then_some(meta)
        });
        if let Some(meta) = entry.and_then(|meta| std::str::from_utf8(meta).ok()) {
            let mut fields = meta.split(' ');
            if let (Some(_), Some("blob"), Some(oid), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
                && shape::valid_sha(oid)
            {
                return self.checked(&["cat-file", "blob", oid]).map(Some);
            }
        }
        Err(self.failed(format!(
            "{path} is not a readable blob at {}",
            short(commit)
        )))
    }
}

#[derive(Default, PartialEq)]
struct Lease {
    binding: Option<Value>,
    gates: Vec<String>,
    worktree: Option<PathBuf>,
    active: bool,
    design: Option<std::collections::BTreeSet<String>>,
}

fn strings(value: &Value) -> Vec<String> {
    array(value)
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn word(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

fn parse_binding(value: &Value) -> Option<Value> {
    let source = value["source"].as_str().filter(|s| !s.is_empty())?;
    let id = value["id"].as_str().filter(|id| intent::valid_id(id))?;
    let revision = value["revision"].as_number()?;
    let decimal = revision.to_string();
    let positive = |s: &str| {
        s.as_bytes()
            .first()
            .is_some_and(|b| matches!(b, b'1'..=b'9'))
            && s.bytes().all(|b| b.is_ascii_digit())
    };
    if !positive(&decimal) || !shape::is_digest(word(&value["digest"])) {
        return None;
    }
    let acs = value["acs"].as_array()?;
    let mut ids = std::collections::HashSet::new();
    if acs.is_empty()
        || !acs.iter().all(|ac| {
            let id = word(ac);
            id.strip_prefix("AC").is_some_and(positive) && ids.insert(id)
        })
    {
        return None;
    }
    Some(
        json!({"source": source, "id": id, "revision": revision, "digest": value["digest"], "acs": acs}),
    )
}

fn binding_line(value: &Value) -> String {
    format!(
        "INTENT {}@r{} {}",
        word(&value["id"]),
        value["revision"],
        word(&value["digest"])
    )
}

fn replay_lease(state: &Path, task: &str) -> Result<Lease, Error> {
    let corrupt = |reason: String| {
        Error::new(
            "OAH_STATE_CORRUPT",
            format!(
                "{} is not valid UTF-8 JSONL ({reason}). Repair the event log by hand; oah preserves its bytes.",
                state.join("events.jsonl").display()
            ),
            69,
        )
    };
    let events = read_regular_optional(&state.join("events.jsonl"))
        .map_err(|error| corrupt(error.to_string()))?;
    let Some((data, _)) = events else {
        return Ok(Lease::default());
    };
    let mut lease = Lease::default();
    let mut started = false;
    for event in jsonl(&data)
        .map_err(corrupt)?
        .iter()
        .filter(|event| event["task"] == task)
    {
        match word(&event["event"]) {
            "lease_started" => {
                started = true;
                lease.binding = parse_binding(&event["intent"]);
                lease.gates = strings(&event["gates"]);
                lease.worktree = event["worktree"].as_str().map(PathBuf::from);
            }
            "intent_bound" | "intent_rebound" | "lease_renewed" if started => {
                if let Some(value) = event.get("intent") {
                    lease.binding = parse_binding(value);
                }
                if let Some(value) = event.get("gates") {
                    lease.gates = strings(value);
                }
            }
            _ => {}
        }
    }
    Ok(lease)
}

fn task_lease(
    env: &Env,
    git: &Git<'_>,
    common: &Path,
    state: &Path,
    task: &str,
) -> Result<Lease, Error> {
    let snapshot = with_lease_status_entries(
        state,
        || rfc3339_utc(SystemTime::now()),
        |doc, entries| {
            let entry = entries
                .iter()
                .find(|entry| entry.record.task == task.as_bytes());
            let mut lease = if let Some(entry) = entry {
                let field = |key| {
                    entry
                        .core_field(key)
                        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                        .unwrap_or_default()
                };
                let binding = parse_binding(&field("intent"));
                if entry.intent_binding().is_err() && binding.is_some() {
                    return Err(Error::new(
                        "OAH_STATE_CORRUPT",
                        "cannot read the lease's intent binding",
                        69,
                    ));
                }
                Lease {
                    active: !entry.stale && binding.is_some(),
                    binding,
                    gates: strings(&field("gates")),
                    worktree: std::str::from_utf8(&entry.worktree())
                        .ok()
                        .map(PathBuf::from),
                    design: None,
                }
            } else {
                replay_lease(state, task)?
            };
            lease.design = gate_design_keys(env, common, git.root, state, doc, task, entry);
            if let Some(worktree) = &lease.worktree
                && verify_lease_worktree(env, worktree, common).is_err()
            {
                lease.active = false;
            }
            Ok(lease)
        },
    );
    snapshot.map_err(|error| match error {
        LeaseStatusSnapshotError::Storage(error) => Error::environment(error),
        LeaseStatusSnapshotError::Comparison(error) => {
            Error::new("OAH_STATE_CORRUPT", error.to_string(), 69)
        }
    })?
}

fn relative(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\0', '\\'])
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn binding_current(git: &Git<'_>, lease: &Lease, value: &Value, head: &str) -> bool {
    let source = word(&value["source"]);
    let Some(worktree) = lease.worktree.as_deref() else {
        return false;
    };
    let Ok(worktree_root) = crate::paths::canonical_folder(worktree) else {
        return false;
    };
    if !relative(source)
        || crate::paths::canonical_folder(git.root).ok().as_ref() != Some(&worktree_root)
    {
        return false;
    }
    let acs = strings(&value["acs"]);
    let revision = value["revision"].to_string();
    let binding = Binding {
        source,
        acs: &acs,
        revision_decimal: &revision,
        id: word(&value["id"]),
        digest: word(&value["digest"]),
    };
    if !explain_binding(Some(binding), worktree).is_some_and(|(state, _)| state == "current") {
        return false;
    }
    git.blob(head, source).ok().flatten().is_some_and(|bytes| {
        std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| intent::parse(text).ok())
            .is_some_and(|parsed| parsed.digest == value["digest"])
    })
}

pub fn build(env: &Env, task: &str) -> Result<Value, Error> {
    let env = intent::read::read_only_env(env);
    let project = locate_project(&env, env.cwd()).map_err(Error::paths)?;
    let ProjectKind::Git { common_dir } = project.kind else {
        return Err(Error::new(
            "OAH_NOT_A_REPO",
            format!("{} is not inside a git repository", env.cwd().display()),
            69,
        ));
    };
    if !intent::valid_id(task) {
        return Err(Error::new(
            "OAH_TASK_INVALID",
            format!(
                "task {} must match [A-Za-z0-9][A-Za-z0-9._-]{{0,63}}; choose a valid task name",
                intent::python_repr(task)
            ),
            1,
        ));
    }
    let exe = find_git(&env).map_err(Error::paths)?;
    let git = Git {
        env: &env,
        root: &project.root,
        exe,
    };
    let head = git.head()?.ok_or_else(|| Error::empty(format!(
        "this repository has no commits yet; commit the work, review it with oah review --task {task}, then ask for the summary"
    )))?;
    let state = project
        .state_dir
        .parent()
        .expect("Git project state includes v1");
    let records = load(state, task).map_err(|error| {
        let exit = if matches!(error, super::ReadError::Storage { .. }) {
            69
        } else {
            1
        };
        Error::new(error.code(), error.message(), exit)
    })?;
    let latest = records.receipts().next_back();
    if latest.is_none() && records.problems().len() == usize::from(records.round_log_invalid) {
        return Err(Error::empty(format!(
            "task {task} has no review receipts yet; run oah review --task {task} first, then ask for the summary"
        )));
    }
    let lease = task_lease(&env, &git, &common_dir, state, task)?;
    if records.round_log_invalid {
        return Err(Error::new(
            "OAH_REVIEW_STATE_INVALID",
            "saved task stop, limit or count state cannot be validated; nothing was launched. Restore the original rounds.jsonl from a trusted backup or repair it against the task's receipts, preserving spent rounds and pending stops; then retry (oah preserves the file)",
            1,
        ));
    }
    let mut problems = records.problems().to_vec();
    let mut reason = proof::reason(&git, &records, &lease, &head, latest);
    let mut critical = Vec::new();
    if let Some(latest) = latest {
        match report::critical(&git, word(&latest.record["base"]), &head) {
            Ok(paths) => critical = paths,
            Err(error) => {
                let problem = format!(
                    "critical paths could not be read: {}: {}",
                    error.code, error.message
                );
                if reason.is_empty() {
                    reason = problem.clone();
                }
                problems.push(problem);
            }
        }
    }
    let gates = report::committed_gates(&git, &head, task, &lease.gates)?;
    if reason.is_empty() && !still_current(&env, &git, &common_dir, state, &records, &lease, &head)
    {
        reason = format!(
            "the evidence for task {task} changed or could not be rechecked while reading the review summary"
        );
    }
    let handoff = if reason.is_empty() {
        None
    } else {
        let worktree = lease
            .worktree
            .as_deref()
            .filter(|path| verify_lease_worktree(&env, path, &common_dir).is_ok())
            .unwrap_or(git.root);
        Some(report::handoff(
            &git, worktree, &head, &records, &lease, latest,
        ))
    };
    let mut summary = json!({
        "task": task, "head": head, "intent": lease.binding.as_ref().map(binding_line),
        "status": {"converged": reason.is_empty(), "receipt": latest.map(|item| &item.name), "reason": reason},
        "rounds": records.receipts().map(report::round).collect::<Vec<_>>(),
        "follow_ups": report::follow_ups(latest), "critical_paths": critical,
        "gates": gates.json, "problems": problems,
    });
    if let Some(handoff) = handoff {
        summary["handoff"] = handoff;
    }
    summary["markdown"] = json!(report::markdown(&summary, &gates.text));
    Ok(summary)
}

fn still_current(
    env: &Env,
    git: &Git<'_>,
    common: &Path,
    state: &Path,
    records: &Records,
    lease: &Lease,
    head: &str,
) -> bool {
    let task = records.task();
    load(state, task).is_ok_and(|current| current == *records)
        && task_lease(env, git, common, state, task).is_ok_and(|current| current == *lease)
        && lease
            .binding
            .as_ref()
            .is_some_and(|binding| binding_current(git, lease, binding, head))
        && git
            .head()
            .is_ok_and(|current| current.as_deref() == Some(head))
}

fn base_config(git: &Git<'_>, base: &str) -> Result<SourceConfig, Error> {
    let label = format!("{CONFIG} at the review base {}", short(base));
    SourceConfig::parse(
        git.blob(base, CONFIG)?.unwrap_or_default(),
        None,
        Some(&label),
    )
    .map_err(Error::config)
}
