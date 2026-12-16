mod result;
mod signals;

use crate::config::{ConfigFile, Value as ConfigValue};
use crate::fsx::{Fingerprint, LockOptions, write_private_atomic_until};
use crate::lease_document::{
    DesignField, StateLock, lease_expired, open_single_state_file, ordered_wtf8_members,
    read_lease_document, read_lease_snapshot, source_decode_reason, source_string,
};
use crate::paths::{Env, find_git, git_worktree_paths};
use crate::proc::tree::{TreeError, TreeRun, check_budget, run_tree_input_guarded};
use crate::saved_runs::{SavedRun, WaitErrorKind, find_run};
use crate::tasks::CancelToken;
use crate::{Coded, intent, proc, worker_effort};
use rustix::fs::{AtFlags, Mode, OFlags, open, openat, statat};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};
use std::time::{Duration, Instant};

const STATE_LIMIT: usize = 8 * 1024 * 1024;
const PROMPT_LIMIT: usize = 524_288;
const PROGRAM_LIMIT: u64 = 512 * 1024 * 1024;
const DISCOVERY_BUDGET: Duration = Duration::from_secs(10);

#[derive(Debug)]
struct Refusal(&'static str, &'static str);
type Checked<T> = Result<T, Refusal>;

const INVALID: Refusal = Refusal(
    "OAH_RUN_LAUNCH_INVALID",
    "the saved worker authorization or launch changed",
);
const NOT_QUEUED: Refusal = Refusal(
    "OAH_RUN_NOT_QUEUED",
    "this run is no longer a queued Orca run",
);
const LEASE: Refusal = Refusal("OAH_LEASE_CHANGED", "the saved lease changed or expired");
const POLICY: Refusal = Refusal(
    "OAH_REVIEW_STATE_INVALID",
    "the task reservation or review policy changed",
);
const SKILLS: Refusal = Refusal(
    "OAH_SKILL_NOT_DELIVERABLE(changed)",
    "the saved skill-free preparation changed",
);
const INTENT: Refusal = Refusal(
    "OAH_INTENT_NOT_CURRENT",
    "the accepted packet or task binding changed",
);
const STORAGE: Refusal = Refusal(
    "OAH_STATE_IO",
    "the worker could not read or publish its run safely",
);

impl Refusal {
    fn budget(error: TreeError) -> Self {
        match error {
            TreeError::Cancelled => Self("OAH_RUN_INTERRUPTED", "the worker was interrupted"),
            _ => Self("OAH_RUN_TIMEOUT", "the saved worker deadline expired"),
        }
    }

    fn text(&self) -> String {
        format!("{}: {}", self.0, self.1)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Authority {
    version: u8,
    executable: String,
    program: String,
    head: String,
    config: String,
    launch: String,
    prompt: String,
    lease: String,
    scope: String,
    binding: String,
    packet: String,
    events: String,
    rounds: String,
    skills: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    run_id: String,
    task: String,
    run_dir: String,
    cwd: String,
    engine: String,
    stage: String,
    model: String,
    launch_effort: String,
    cli_version: Option<String>,
    timeout_s: f64,
    warnings: Vec<String>,
}

struct RunDir<'a> {
    run: &'a SavedRun,
    directory: File,
}

impl<'a> RunDir<'a> {
    fn open(run: &'a SavedRun) -> Checked<Self> {
        let directory = open(
            run.path(),
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| INVALID)?;
        let dir = Self {
            run,
            directory: directory.into(),
        };
        dir.verify().map_err(|_| INVALID)?;
        Ok(dir)
    }

    fn verify(&self) -> io::Result<()> {
        let path = self.run.path();
        let named = path.symlink_metadata()?;
        let opened = self.directory.metadata()?;
        if named.is_dir()
            && (named.dev(), named.ino()) == (opened.dev(), opened.ino())
            && path.canonicalize()?.as_os_str() == path.as_os_str()
        {
            Ok(())
        } else {
            Err(io::Error::other("saved run directory changed"))
        }
    }

    fn read(&self, name: &str, limit: usize, policy: &Budget) -> Checked<Option<Vec<u8>>> {
        policy.check()?;
        self.verify().map_err(|_| INVALID)?;
        let opened = openat(
            &self.directory,
            name,
            OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        );
        let file = match opened {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(_) => return Err(INVALID),
        };
        let raw = read_file(file, limit, policy)?;
        self.verify().map_err(|_| INVALID)?;
        Ok(Some(raw))
    }

    fn record(&self, policy: &Budget) -> Checked<Value> {
        object(
            &self
                .read("result.json", STATE_LIMIT, policy)?
                .ok_or(INVALID)?,
        )
    }

    fn recheck_queue(&self, expected: &Value, budget: &Budget) -> Checked<Value> {
        let record = self.record(budget)?;
        check_queued(&record, self.run)?;
        if queue_identity(&record) != queue_identity(expected) {
            return Err(INVALID);
        }
        self.unclaimed()?;
        Ok(record)
    }

    fn unclaimed(&self) -> Checked<()> {
        self.verify().map_err(|_| INVALID)?;
        match statat(&self.directory, "worker.claim", AtFlags::SYMLINK_NOFOLLOW) {
            Err(rustix::io::Errno::NOENT) => Ok(()),
            Ok(_) => Err(NOT_QUEUED),
            Err(_) => Err(STORAGE),
        }
    }

    fn refuse(
        &self,
        current: &Value,
        error: &Refusal,
        lock: &StateLock,
        budget: &Budget,
    ) -> Checked<()> {
        let before = self.recheck_queue(current, budget)?;
        let mut record = before.clone();
        record["status"] = json!("refused");
        record["error"] = json!(error.text());
        self.write_checked(
            "result.json",
            &result::line(&record),
            lock,
            budget.at,
            || {
                let latest = self
                    .recheck_queue(&before, budget)
                    .map_err(|error| io::Error::other(error.text()))?;
                if latest == before {
                    Ok(())
                } else {
                    Err(io::Error::other(
                        "queued result changed before refusal publication",
                    ))
                }
            },
        )
    }

    fn claim(&self) -> Checked<()> {
        self.verify().map_err(|_| INVALID)?;
        let claim = openat(
            &self.directory,
            "worker.claim",
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|error| {
            if error == rustix::io::Errno::EXIST {
                NOT_QUEUED
            } else {
                STORAGE
            }
        })?;
        File::from(claim).sync_all().map_err(|_| STORAGE)?;
        self.directory.sync_all().map_err(|_| STORAGE)?;
        self.verify().map_err(|_| INVALID)
    }

    fn write(&self, name: &str, bytes: &[u8], lock: &StateLock, deadline: Instant) -> Checked<()> {
        self.write_checked(name, bytes, lock, deadline, || Ok(()))
    }

    fn write_checked(
        &self,
        name: &str,
        bytes: &[u8],
        lock: &StateLock,
        deadline: Instant,
        check: impl Fn() -> io::Result<()>,
    ) -> Checked<()> {
        self.verify().map_err(|_| INVALID)?;
        write_private_atomic_until(&self.run.path().join(name), bytes, deadline, || {
            lock.verify_named(state(self.run), OsStr::new(".lock"))?;
            self.verify()?;
            check()
        })
        .map_err(|_| STORAGE)
    }
}

struct Budget<'a> {
    at: Instant,
    cancel: &'a CancelToken,
}

impl Budget<'_> {
    fn check(&self) -> Checked<()> {
        check_budget(self.at, self.cancel).map_err(Refusal::budget)
    }
}

fn state(run: &SavedRun) -> &Path {
    run.path()
        .ancestors()
        .nth(3)
        .expect("saved run is inside state/runs/task")
}

pub fn run(env: &Env, id: &str, stage: &str, entered: Instant) -> Option<u8> {
    if env.non_empty("OAH_STATE_DIR").is_some() {
        return None;
    }
    let (root, common) = match git_worktree_paths(env) {
        Ok(Some(found)) => found,
        _ => return None,
    };
    let saved = match find_run(&common.join("oah"), id) {
        Ok(run) => run,
        Err(error)
            if matches!(
                error.kind,
                WaitErrorKind::InvalidRunId | WaitErrorKind::NotFound
            ) =>
        {
            return None;
        }
        Err(error) => {
            eprintln!("{}: {}", error.code(), error.message());
            return Some(1);
        }
    };
    let result = (|| {
        let cancel = CancelToken::new();
        let lookup = Budget {
            at: entered + DISCOVERY_BUDGET,
            cancel: &cancel,
        };
        let dir = RunDir::open(&saved)?;
        let queued = dir.record(&lookup)?;
        if queued["launcher"].get("worker_authorization").is_none() {
            return Ok(None);
        }
        let signals = signals::install().map_err(|_| STORAGE)?;
        run_authorized(
            env.clone(),
            dir,
            &root,
            stage,
            &queued,
            entered,
            signals.token(),
        )
        .map(Some)
    })();
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{}", error.text());
            Some(1)
        }
    }
}

fn run_authorized(
    mut env: Env,
    dir: RunDir<'_>,
    root: &Path,
    stage: &str,
    queued: &Value,
    entered: Instant,
    cancel: &CancelToken,
) -> Checked<u8> {
    let run = dir.run;
    check_queued(queued, run)?;
    if stage != "review" || queued["stage"] != stage || queued["engine"] != "codex" {
        return Err(INVALID);
    }
    let seal: Authority =
        serde_json::from_value(queued["launcher"]["worker_authorization"].clone())
            .map_err(|_| INVALID)?;
    let seconds = queued["launcher"]["timeout_s"]
        .as_f64()
        .filter(|s| *s > 0.0 && *s <= 540.0)
        .ok_or(INVALID)?;
    let duration = Duration::from_secs_f64(seconds);
    let budget = Budget {
        at: entered + duration,
        cancel,
    };
    let state = state(run);
    let review = state.join("reviews").join(run.task());
    let locks = review.join(".locks");
    if locks.canonicalize().ok().as_deref() != Some(locks.as_path()) {
        return Err(INVALID);
    }
    budget.check()?;
    let task_lock =
        StateLock::acquire_named(&locks, OsStr::new("task.lock"), no_wait()).map_err(|_| {
            Refusal(
                "OAH_REVIEW_SERIES_BUSY",
                "another review or paid start owns this task",
            )
        })?;
    let state_lock = lock_state(state, &budget)?;
    if seal.version != 1 {
        return Err(INVALID);
    }
    let current = dir.recheck_queue(queued, &budget)?;
    let launch_raw = sealed(
        dir.read("launch.json", STATE_LIMIT, &budget)?,
        &seal.launch,
        INVALID,
    )?;
    let launch: Launch = serde_json::from_value(object(&launch_raw)?).map_err(|_| INVALID)?;
    check_launch(&launch, &current, run, root, seconds)?;
    let prepared = (|| {
        verify_command_config(root, &seal, &budget)?;
        let expiry = check_lease(&dir, root, &seal, &budget)?;
        let rounds = check_task(&env, &dir, root, &seal, &review, &budget)?;
        let args = verify_target(&dir, root, &seal, &launch, &budget)?;
        let input = sealed(
            dir.read("prompt.md", PROMPT_LIMIT, &budget)?,
            &seal.prompt,
            INVALID,
        )?;
        std::str::from_utf8(&input).map_err(|_| INVALID)?;
        let last = dir.recheck_queue(&current, &budget)?;
        budget.check()?;
        unexpired(&expiry)?;
        Ok((expiry, rounds, args, input, last))
    })();
    let (expiry, rounds, args, input, last) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            let _ = dir.refuse(&current, &error, &state_lock, &budget);
            return Err(error);
        }
    };
    dir.claim()?;
    let started = Instant::now();
    let started_at = result::now();
    let mut running = last;
    running["status"] = json!("running");
    running["pid"] = json!(std::process::id());
    running["started_at"] = json!(started_at);
    result::write(&dir, &running, &state_lock, budget.at)?;
    let mut journal = rounds.0;
    let event = json!({"at": started_at, "event": "dispatch", "stage": launch.stage,
                       "run_id": launch.run_id, "task": launch.task, "max_rounds": rounds.1});
    journal.extend(result::line(&event));
    write_private_atomic_until(&review.join("rounds.jsonl"), &journal, budget.at, || {
        state_lock.verify_named(state, OsStr::new(".lock"))?;
        task_lock.verify_named(&locks, OsStr::new("task.lock"))?;
        dir.verify()
    })
    .map_err(|_| STORAGE)?;

    println!(
        "oah worker {}: codex review model={} effort={}; run folder {}",
        run.id(),
        launch.model,
        launch.launch_effort,
        run.path().display()
    );
    env.set("OAH_WORKER", "1");
    env.set("OAH_TASK", run.task());
    env.set("OAH_RUN_ID", run.id());
    let args: Vec<_> = args.iter().map(OsString::as_os_str).collect();
    let vars: Vec<_> = env
        .vars()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    let tree = TreeRun {
        program: Path::new(&seal.executable),
        args: &args,
        env: &vars,
        cwd: root,
        deadline: duration,
        stdout_limit: STATE_LIMIT,
        stderr_limit: STATE_LIMIT,
        grace: Duration::from_secs(1),
    };
    let mut partial = [Vec::new(), Vec::new()];
    let terminated = if unexpired(&expiry).is_ok() {
        run_tree_input_guarded(
            &tree,
            cancel,
            &input,
            budget.at,
            (state_lock, task_lock),
            &mut partial,
        )
    } else {
        drop((state_lock, task_lock));
        Err(TreeError::Timeout)
    };
    result::complete(&dir, &launch, &running, started, terminated, partial)
}

fn check_queued(record: &Value, run: &SavedRun) -> Checked<()> {
    if record["run_id"] != run.id() || record["task"] != run.task() {
        return Err(INVALID);
    }
    if record["status"] != "queued" || record["launcher"]["name"] != "orca" {
        return Err(NOT_QUEUED);
    }
    Ok(())
}

fn queue_identity(record: &Value) -> Value {
    let mut record = record.clone();
    if let Some(launcher) = record["launcher"].as_object_mut() {
        for key in [
            "terminal",
            "terminal_process_id",
            "host_platform",
            "terminal_cursor",
        ] {
            launcher.remove(key);
        }
    }
    record
}

fn check_launch(
    launch: &Launch,
    record: &Value,
    run: &SavedRun,
    root: &Path,
    seconds: f64,
) -> Checked<()> {
    if launch.run_id != run.id()
        || launch.task != run.task()
        || OsStr::new(&launch.run_dir) != run.path().as_os_str()
        || OsStr::new(&launch.cwd) != root.as_os_str()
        || record["cwd"] != launch.cwd
        || record["launcher"]["worktree"] != launch.cwd
        || launch.engine != "codex"
        || launch.stage != "review"
        || record["override_stage"] != false
        || record.get("command").is_some()
        || record.get("read_only").is_some()
        || record["launcher"].get("launch_digest").is_some()
        || record["launcher"]["command"]
            != format!("oah worker-run {} --stage review; exit", run.id())
        || record["launcher"]["worker_env"] != "env"
        || record["launcher"]["worktree_created"] != false
        || record["resolved_model"] != launch.model
        || record["launch_effort"] != launch.launch_effort
        || record["cli_version"] != launch.cli_version.as_deref().unwrap_or("unverified")
        || record["warnings"] != json!(launch.warnings)
        || launch.timeout_s != seconds
        || launch.model.is_empty()
        || launch.model.starts_with('-')
        || launch
            .model
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
        || worker_effort::rank(Some(&launch.launch_effort)).is_none()
    {
        return Err(INVALID);
    }
    Ok(())
}

fn check_lease(
    dir: &RunDir<'_>,
    root: &Path,
    seal: &Authority,
    budget: &Budget,
) -> Checked<String> {
    let run = dir.run;
    let saved = object(&sealed(
        dir.read("lease.json", STATE_LIMIT, budget)?,
        &seal.lease,
        LEASE,
    )?)?;
    budget.check()?;
    let snapshot = read_lease_snapshot(state(run)).map_err(|_| LEASE)?;
    budget.check()?;
    let document = read_lease_document(snapshot.raw()).map_err(|_| LEASE)?;
    let record = document
        .records
        .iter()
        .find(|record| record.task.as_ref() == run.task().as_bytes())
        .filter(|record| matches!(record.design, DesignField::Absent))
        .ok_or(LEASE)?;
    let live = object(&snapshot.raw().ok_or(LEASE)?[record.span.clone()])?;
    let scope = json!({"scope": live["scope"], "gates": live.get("gates").cloned().unwrap_or_else(|| json!([]))});
    if live["id"].as_str().is_none_or(str::is_empty)
        || live["id"] != saved["id"]
        || live.get("generation").unwrap_or(&json!(0)) != &saved["generation"]
        || live["intent"] != saved["intent"]
        || live["worktree"].as_str().map(OsStr::new) != Some(root.as_os_str())
        || !digest_is(
            crate::review::json::canonical(&scope).as_bytes(),
            &seal.scope,
        )
    {
        return Err(LEASE);
    }
    let expiry = live["expires_at"].as_str().ok_or(LEASE)?;
    unexpired(expiry)?;
    let bound = &live["intent"];
    let source = Path::new(bound["source"].as_str().ok_or(INTENT)?);
    if !source
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(INTENT);
    }
    let path = root.join(source);
    let packet = sealed(read(&path, STATE_LIMIT, budget)?, &seal.packet, INTENT)?;
    let text = std::str::from_utf8(&packet)
        .map_err(|_| INTENT)?
        .trim_start_matches('\u{feff}');
    let parsed = intent::parse(text).map_err(|_| INTENT)?;
    let binding_path = run.path().with_file_name("intent-binding.json");
    let binding = object(&sealed(
        read(&binding_path, STATE_LIMIT, budget)?,
        &seal.binding,
        INTENT,
    )?)?;
    if parsed.status != intent::Status::Accepted
        || bound["id"] != parsed.id
        || bound["digest"] != parsed.digest
        || bound["revision"]
            .as_u64()
            .is_none_or(|revision| parsed.revision != num_bigint::BigUint::from(revision))
        || ["id", "digest", "revision", "source"]
            .iter()
            .any(|key| binding[*key] != bound[*key])
    {
        return Err(INTENT);
    }
    Ok(expiry.to_owned())
}

fn check_task(
    env: &Env,
    dir: &RunDir<'_>,
    root: &Path,
    seal: &Authority,
    review: &Path,
    budget: &Budget,
) -> Checked<(Vec<u8>, Option<u64>)> {
    let run = dir.run;
    let state = state(run);
    absent(&review.join("index.jsonl"), POLICY)?;
    let rounds = read(&review.join("rounds.jsonl"), STATE_LIMIT, budget)?.ok_or(POLICY)?;
    let limit = check_rounds(&rounds, &seal.rounds, run, budget)?;
    let events = read(&state.join("events.jsonl"), STATE_LIMIT, budget)?.ok_or(INTENT)?;
    if !events.ends_with(b"\n") {
        return Err(INTENT);
    }
    let mut task_events = Sha256::new();
    for line in events.split_inclusive(|byte| *byte == b'\n') {
        budget.check()?;
        if task_event(line, run.task())? {
            task_events.update(line);
        }
    }
    if !matches_digest(task_events, &seal.events) {
        return Err(INTENT);
    }
    budget.check()?;
    let git = find_git(env).map_err(|_| INTENT)?;
    let head = proc::run_args_in(
        env,
        &git,
        &["rev-parse", "--verify", "HEAD"],
        budget
            .at
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(2)),
        128,
        Some(root),
        None,
    )
    .map_err(|_| INTENT)?;
    budget.check()?;
    if !head.status.success()
        || std::str::from_utf8(&head.stdout).ok().map(str::trim) != Some(&seal.head)
    {
        return Err(INTENT);
    }
    for name in [
        "native-offer.json",
        "design.json",
        "capabilities.json",
        "last-message.md",
    ] {
        absent(&run.path().join(name), INVALID)?;
    }
    absent(&state.join("skills/task-selections/index.json"), SKILLS)?;
    let skills = dir.read("skills.json", STATE_LIMIT, budget)?;
    match (&seal.skills, skills) {
        (None, None) => {}
        (Some(expected), Some(data)) if digest_is(&data, expected) => {
            let advisory = object(&data).map_err(|_| SKILLS)?;
            let allowed = [
                "rerank",
                "kind",
                "stage",
                "risk",
                "scope_count",
                "file_kinds",
                "mode",
                "skills",
                "unavailable",
                "warnings",
            ];
            if advisory["skills"] != json!([])
                || advisory
                    .as_object()
                    .unwrap()
                    .keys()
                    .any(|key| !allowed.contains(&key.as_str()))
            {
                return Err(SKILLS);
            }
        }
        _ => return Err(SKILLS),
    }
    Ok((rounds, limit))
}

fn task_event(line: &[u8], task: &str) -> Checked<bool> {
    if let Ok(row) = object(line) {
        return Ok(row["task"] == task);
    }
    let text = std::str::from_utf8(line).map_err(|_| INTENT)?;
    if source_decode_reason(text).is_none()
        && let Some(fields) = ordered_wtf8_members(text)
        && fields.iter().any(|(key, value)| {
            key.as_ref() == b"task"
                && source_string(value).is_some_and(|name| name.as_ref() != task.as_bytes())
        })
    {
        return Ok(false);
    }
    Err(INTENT)
}

fn check_rounds(
    bytes: &[u8],
    expected: &str,
    run: &SavedRun,
    budget: &Budget,
) -> Checked<Option<u64>> {
    let (prefix, appended) = bytes.split_at(sealed_rounds_len(bytes, expected, budget)?);
    if !appended.is_empty()
        && !crate::review_records::valid_worker_round_append(appended, run.task())
    {
        return Err(POLICY);
    }
    let mut reservation = false;
    let mut reserved = HashSet::new();
    let mut unnamed_starts = 0;
    let mut limit = None::<u64>;
    let rows = [(true, prefix), (false, appended)]
        .into_iter()
        .flat_map(|(in_prefix, part)| {
            part.split_inclusive(|byte| *byte == b'\n')
                .map(move |line| (in_prefix, line))
        });
    for (in_prefix, line) in rows {
        budget.check()?;
        let row = object(line.strip_suffix(b"\n").ok_or(POLICY)?).map_err(|_| POLICY)?;
        if !row["max_rounds"].is_null() {
            let current = row["max_rounds"]
                .as_u64()
                .filter(|limit| *limit > 0)
                .ok_or(POLICY)?;
            limit = Some(limit.map_or(current, |seen| seen.min(current)));
        }
        let event = row["event"].as_str();
        if row["run_id"] == run.id() {
            if !in_prefix
                || reservation
                || event != Some("reservation")
                || row["stage"] != "review"
                || row["task"] != run.task()
            {
                return Err(POLICY);
            }
            reservation = true;
        } else if !appended.is_empty()
            && (event == Some("start")
                || matches!(event, Some("reservation" | "dispatch")) && row["stage"] == "review")
        {
            if let Some(id) = row["run_id"].as_str() {
                reserved.insert(id.to_owned());
            } else {
                unnamed_starts += 1;
            }
        }
    }
    if !reservation {
        return Err(POLICY);
    }
    if !appended.is_empty()
        && limit.is_some_and(|limit| (reserved.len() + unnamed_starts) as u64 >= limit)
    {
        return Err(Refusal(
            "OAH_REVIEW_ROUNDS_EXHAUSTED",
            "the task has reached its saved max_rounds limit",
        ));
    }
    Ok(limit)
}

fn sealed_rounds_len(bytes: &[u8], expected: &str, budget: &Budget) -> Checked<usize> {
    if digest_is(bytes, expected) {
        return Ok(bytes.len());
    }
    let expected = Fingerprint::from_hex(expected).ok_or(POLICY)?;
    let mut hash = Sha256::new();
    let mut len = 0;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        budget.check()?;
        len += line.len();
        hash.update(line);
        if line.ends_with(b"\n") && expected.as_bytes() == hash.clone().finalize().as_slice() {
            return Ok(len);
        }
    }
    Err(POLICY)
}

fn verify_command_config(root: &Path, seal: &Authority, budget: &Budget) -> Checked<()> {
    let path = root.join(".oah/config.toml");
    let config = sealed(read(&path, STATE_LIMIT, budget)?, &seal.config, INVALID)?;
    let config = ConfigFile::from_bytes(&path, Some(config)).map_err(|_| INVALID)?;
    let command = config
        .values()
        .get_path(&["engines", "codex", "command"])
        .and_then(ConfigValue::as_array)
        .ok_or(INVALID)?;
    if command.len() != 1 || command[0].as_str() != Some(&seal.executable) {
        return Err(INVALID);
    }
    Ok(())
}

fn verify_target(
    dir: &RunDir<'_>,
    root: &Path,
    seal: &Authority,
    launch: &Launch,
    budget: &Budget,
) -> Checked<Vec<OsString>> {
    let program = Path::new(&seal.executable);
    if !program.is_absolute()
        || !program
            .canonicalize()
            .is_ok_and(|path| path.as_os_str() == program.as_os_str())
    {
        return Err(INVALID);
    }
    let mut file =
        open_single_state_file(program, OpenOptions::new().read(true)).map_err(|_| INVALID)?;
    let metadata = file.metadata().map_err(|_| INVALID)?;
    if metadata.len() > PROGRAM_LIMIT || metadata.mode() & 0o111 == 0 {
        return Err(INVALID);
    }
    let mut magic = [0; 4];
    file.read_exact(&mut magic).map_err(|_| INVALID)?;
    if !matches!(
        u32::from_be_bytes(magic),
        0xcffaedfe | 0xcefaedfe | 0xcafebabe | 0xcafebabf
    ) {
        return Err(INVALID);
    }
    let mut hash = Sha256::new();
    hash.update(magic);
    let mut chunk = [0; 64 * 1024];
    let mut remaining = file.take(PROGRAM_LIMIT);
    loop {
        budget.check()?;
        let count = remaining.read(&mut chunk).map_err(|_| INVALID)?;
        if count == 0 {
            break;
        }
        hash.update(&chunk[..count]);
    }
    if !matches_digest(hash, &seal.program) {
        return Err(INVALID);
    }
    let effort = format!("model_reasoning_effort=\"{}\"", launch.launch_effort);
    let output = dir.run.path().join("last-message.md");
    Ok([
        "exec".as_ref(),
        "-C".as_ref(),
        root.as_os_str(),
        "-s".as_ref(),
        "read-only".as_ref(),
        "-m".as_ref(),
        launch.model.as_ref(),
        "-c".as_ref(),
        effort.as_ref(),
        "-o".as_ref(),
        output.as_os_str(),
        "-".as_ref(),
    ]
    .into_iter()
    .map(OsString::from)
    .collect())
}

fn no_wait() -> LockOptions {
    LockOptions {
        wait: Duration::ZERO,
        ..LockOptions::default()
    }
}

fn lock_state(state: &Path, budget: &Budget) -> Checked<StateLock> {
    let until = budget.at.min(Instant::now() + LockOptions::default().wait);
    loop {
        budget.check()?;
        match StateLock::acquire_named(state, OsStr::new(".lock"), no_wait()) {
            Ok(lock) => return Ok(lock),
            Err(error) if error.code() == "OAH_STATE_LOCK_TIMEOUT" && Instant::now() < until => {
                std::thread::sleep(
                    until
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(20)),
                );
            }
            Err(_) => {
                return Err(Refusal(
                    "OAH_STATE_LOCK_TIMEOUT",
                    "cannot lock the saved worker state",
                ));
            }
        }
    }
}

fn unexpired(expiry: &str) -> Checked<()> {
    match lease_expired(expiry.as_bytes(), result::now().as_bytes()) {
        Ok(false) => Ok(()),
        _ => Err(LEASE),
    }
}

fn object(bytes: &[u8]) -> Checked<Value> {
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    let value = serde_json::from_str::<Value>(text).map_err(|_| INVALID)?;
    if !value.is_object() || source_decode_reason(text).is_some() {
        return Err(INVALID);
    }
    Ok(value)
}

fn absent(path: &Path, error: Refusal) -> Checked<()> {
    for entry in path.ancestors() {
        match entry.symlink_metadata() {
            Err(missing) if missing.kind() == io::ErrorKind::NotFound => {}
            Ok(meta)
                if entry != path
                    && meta.is_dir()
                    && entry
                        .canonicalize()
                        .is_ok_and(|name| name.as_os_str() == entry.as_os_str()) =>
            {
                return Ok(());
            }
            _ => return Err(error),
        }
    }
    Err(error)
}

fn read(path: &Path, limit: usize, budget: &Budget) -> Checked<Option<Vec<u8>>> {
    budget.check()?;
    match path.canonicalize() {
        Ok(actual) if actual.as_os_str() == path.as_os_str() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        _ => return Err(INVALID),
    }
    let file = open_single_state_file(path, OpenOptions::new().read(true)).map_err(|_| STORAGE)?;
    read_file(file, limit, budget).map(Some)
}

fn read_file(file: File, limit: usize, budget: &Budget) -> Checked<Vec<u8>> {
    let info = file.metadata().map_err(|_| STORAGE)?;
    if !info.is_file() || info.nlink() != 1 || info.len() > limit as u64 {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    let mut file = file.take(limit as u64 + 1);
    let mut chunk = [0; 16 * 1024];
    loop {
        budget.check()?;
        let count = file.read(&mut chunk).map_err(|_| STORAGE)?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    if bytes.len() > limit {
        return Err(INVALID);
    }
    Ok(bytes)
}

fn digest_is(bytes: &[u8], expected: &str) -> bool {
    Fingerprint::of(bytes).to_hex() == expected
}

fn matches_digest(hash: Sha256, expected: &str) -> bool {
    Fingerprint::from_hex(expected)
        .is_some_and(|expected| expected.as_bytes() == hash.finalize().as_slice())
}

fn sealed(data: Option<Vec<u8>>, expected: &str, error: Refusal) -> Checked<Vec<u8>> {
    data.filter(|bytes| digest_is(bytes, expected)).ok_or(error)
}
