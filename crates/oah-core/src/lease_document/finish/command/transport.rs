use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use super::super::LeaseWriteError;
use super::{FinishCommandError, FinishInputs, StoredLease};
use crate::fsx::open_regular;
use crate::intent::read::read_only_env;
use crate::lease_document::design_status::{
    FinishDesignCheck, TransportView, replay_transport_lines, repo_identity,
};
use crate::lease_document::{json, timestamp, transaction, validation};
use crate::paths::{Env, find_git};
use crate::proc;

mod retained;
#[cfg(test)]
mod tests;

pub(super) const DATA_DIR: &str = ".oah-design-data";

const TRANSPORT_COMMITTED: &str = "OAH_DESIGN_TRANSPORT_COMMITTED";
const TRANSPORT_STAGED: &str = "OAH_DESIGN_TRANSPORT_STAGED";
const TRANSPORT_CHANGED: &str = "OAH_DESIGN_TRANSPORT_CHANGED";
const TRANSPORT_HISTORY_UNKNOWN: &str = "OAH_DESIGN_TRANSPORT_HISTORY_UNKNOWN";
const TRANSPORT_NONTERMINAL: &str = "OAH_DESIGN_TRANSPORT_NONTERMINAL";
const TRANSPORT_RETAINED: &str = "OAH_DESIGN_TRANSPORT_RETAINED";
const TRANSPORT_NOT_DELIVERED: &str = "OAH_DESIGN_TRANSPORT_NOT_DELIVERED";

const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const GIT_LIMIT: usize = 32 * 1024 * 1024;
const POLICY_FILE_LIMIT: usize = 1024 * 1024;

const QUIESCENT_KINDS: &[&str] = &[
    "exit-observed",
    "failed",
    "aborted",
    "no-spawn",
    "boot-settled",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(in crate::lease_document::finish) struct FinishTransportReport {
    pub version: u8,
    pub origins: Vec<String>,
    pub exempt: Vec<String>,
}

pub(super) struct FinishTransportHistory {
    lines: Vec<Vec<u8>>,
}

impl FinishTransportHistory {
    pub(super) fn read(state: &Path) -> Result<Self, FinishCommandError> {
        Ok(Self {
            lines: transaction::finish_transport_lines(state)?,
        })
    }

    pub(super) fn unchanged(&self, state: &Path) -> Result<bool, FinishCommandError> {
        Ok(transaction::finish_transport_lines(state)? == self.lines)
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

pub(super) struct FinishTransportCheck {
    pub exempt: Vec<String>,
    pub report: Option<FinishTransportReport>,
    pub watched_paths: Vec<PathBuf>,
    acknowledged: Vec<(String, String, Value)>,
}

impl FinishTransportCheck {
    fn empty() -> Self {
        Self {
            exempt: Vec::new(),
            report: None,
            watched_paths: Vec::new(),
            acknowledged: Vec::new(),
        }
    }

    pub(super) fn recheck_acknowledged(
        &self,
        root: &Path,
        task: &str,
    ) -> Result<(), FinishCommandError> {
        for (location, manifest, fact) in &self.acknowledged {
            match retained::check_acknowledged(root, manifest, fact) {
                retained::AcknowledgedCheck::Clean => {}
                retained::AcknowledgedCheck::Problem(why) => {
                    return Err(refuse(
                        TRANSPORT_CHANGED,
                        task,
                        &format!("{location}: {why}"),
                    ));
                }
                #[cfg(windows)]
                retained::AcknowledgedCheck::UnsupportedWindows => {
                    return Err(windows_acknowledged_compat());
                }
            }
        }
        Ok(())
    }
}

pub(super) fn check_finish_transport(
    inputs: &FinishInputs<'_>,
    state: &Path,
    lease: &StoredLease<'_, '_>,
    design: Option<&FinishDesignCheck>,
    history: &FinishTransportHistory,
) -> Result<FinishTransportCheck, FinishCommandError> {
    if history.is_empty() {
        return Ok(FinishTransportCheck::empty());
    }
    let env = inputs.env;
    let common_dir = inputs.common_dir;
    let root = &inputs.project.root;
    let task = inputs.options.task;

    let git = TransportGit::new(env);
    let repo = worktree_repo_identity(&git, root);
    let all_views = replay_transport_lines(&history.lines);
    let views: Vec<TransportView> = all_views
        .into_iter()
        .filter(|view| {
            repo.is_none()
                || view.task == task
                || view
                    .record
                    .get("repo_common_identity")
                    .and_then(Value::as_str)
                    == repo.as_deref()
                || view.task.is_empty()
        })
        .collect();
    if views.is_empty() {
        return Ok(FinishTransportCheck::empty());
    }

    let task_origins: Vec<String> = views
        .iter()
        .filter(|view| view.task == task)
        .map(|view| view.origin.clone())
        .collect();

    // 1. Unreadable / broken transport history across all candidate views.
    for view in &views {
        if let Some(problem) = view.problem {
            return Err(refuse(
                TRANSPORT_HISTORY_UNKNOWN,
                task,
                &format!("{}: {problem}", location_of(view)),
            ));
        }
    }

    // 2. Intersect check for other tasks' origins; keep only mine + intersecting others.
    let mut relevant: Vec<&TransportView> = Vec::new();
    for view in &views {
        if view.task != task {
            let checked = intersects(&git, &view.record, root);
            if checked.state == CheckState::Unknown {
                return Err(refuse(
                    checked.code.unwrap_or(TRANSPORT_HISTORY_UNKNOWN),
                    task,
                    &format!("{}: {}", location_of(view), checked.why),
                ));
            }
            if checked.state == CheckState::Clean {
                continue;
            }
        }
        relevant.push(view);
    }

    let mine: Vec<&TransportView> = views.iter().filter(|view| view.task == task).collect();

    // 3. Quiescence check for this task's own origins.
    for view in &mine {
        if !view.quiescent() {
            return Err(refuse(
                TRANSPORT_NONTERMINAL,
                task,
                &format!(
                    "{} has no recorded exit or settlement ({}); its process may still be writing. Inspect it with oah design task {task} --run {}",
                    location_of(view),
                    view.state(),
                    py_display(view.record.get("run")),
                ),
            ));
        }
    }

    // 4. Sticky exposure check across relevant views.
    for view in &relevant {
        if let Some(sticky) = view.exposure() {
            let state_name = sticky.get("state").and_then(Value::as_str).unwrap_or("");
            let code = match state_name {
                "committed" => TRANSPORT_COMMITTED,
                "staged" => TRANSPORT_STAGED,
                _ => TRANSPORT_HISTORY_UNKNOWN,
            };
            return Err(refuse(
                code,
                task,
                &format!(
                    "{}: its design data was {state_name} ({}). That exposure stays recorded (unstaging, deleting or cleanup do not clear it), so this task cannot finish or land; remove the data from the index and history, then continue the work as a new task",
                    location_of(view),
                    py_display(sticky.get("why")),
                ),
            ));
        }
    }

    // 5. Re-verify every relevant origin (full H0/index/roster for mine, intersects for others).
    let mut checks: HashMap<&str, (ExpectMode, OriginCheck)> = HashMap::new();
    let mut acknowledged_checks = Vec::new();
    let mut watched_paths = vec![common_dir.join("info/grafts"), root.join(DATA_DIR)];

    for view in &relevant {
        let resolution = view.resolution();
        let expect = match resolution {
            Some(obs) if obs.kind == "verified-cleaned" => ExpectMode::Cleaned,
            Some(_) => ExpectMode::Acknowledged,
            None => ExpectMode::Unresolved,
        };
        let checked = if view.task == task {
            let manifest = view
                .record
                .get("manifest")
                .and_then(Value::as_str)
                .unwrap_or_default();
            watched_paths.push(root.join(DATA_DIR).join(manifest));
            let verify_expect = match expect {
                ExpectMode::Acknowledged => {
                    let fact = &resolution.expect("acknowledged resolution").fact;
                    acknowledged_checks.push((
                        location_of(view),
                        manifest.to_owned(),
                        fact.clone(),
                    ));
                    VerifyExpect::Acknowledged(fact)
                }
                ExpectMode::Cleaned | ExpectMode::Unresolved => VerifyExpect::Cleaned,
            };
            verify_transport_origin(&git, &view.record, root, verify_expect)?
        } else {
            intersects(&git, &view.record, root)
        };
        if matches!(
            checked.state,
            CheckState::Committed | CheckState::Staged | CheckState::Unknown
        ) {
            return Err(refuse(
                checked.code.unwrap_or(TRANSPORT_HISTORY_UNKNOWN),
                task,
                &format!("{}: {}", location_of(view), checked.why),
            ));
        }
        checks.insert(view.origin.as_str(), (expect, checked));
    }

    // 6. Resolution, retirement, integrity, and exempt leaf collection for mine.
    let mut exempt = Vec::new();
    for view in &mine {
        let (expect, checked) = &checks[view.origin.as_str()];
        if view.has_retirement() && view.last(&["retired", "retirement-ack-retained"]).is_none() {
            return Err(refuse(
                TRANSPORT_RETAINED,
                task,
                &format!(
                    "{} has an unresolved owned review snapshot",
                    location_of(view)
                ),
            ));
        }
        if *expect == ExpectMode::Unresolved {
            return Err(refuse(
                TRANSPORT_RETAINED,
                task,
                &format!(
                    "{} still has its design data ({}); clean or acknowledge it with oah design task {task} --run {} --transport-cleanup",
                    location_of(view),
                    view.state(),
                    py_display(view.record.get("run")),
                ),
            ));
        }
        if checked.state != CheckState::Clean {
            return Err(refuse(
                checked.code.unwrap_or(TRANSPORT_CHANGED),
                task,
                &format!("{}: {}", location_of(view), checked.why),
            ));
        }
        if *expect == ExpectMode::Acknowledged
            && let Some(resolution) = view.resolution()
            && let Some(leaves) = resolution.fact.get("leaves").and_then(Value::as_object)
            && let Some(manifest) = view.record.get("manifest").and_then(Value::as_str)
        {
            for (name, item) in leaves {
                if item.get("state").and_then(Value::as_str) == Some("present-unchanged") {
                    let rel = format!("{DATA_DIR}/{manifest}/{name}");
                    watched_paths.push(root.join(&rel));
                    exempt.push(rel);
                }
            }
        }
    }

    // 7. Complete design delivery check for current task instance + basis.
    let current = current_identity(lease);
    if let Some((instance_id, basis_digest)) = &current {
        let own_work: Vec<&TransportView> = mine
            .iter()
            .copied()
            .filter(|view| {
                view.record
                    .get("task_identity")
                    .and_then(|id| id.get("task_instance_id"))
                    .and_then(Value::as_str)
                    == Some(instance_id.as_str())
                    && view.record.get("task_basis_digest").and_then(Value::as_str)
                        == Some(basis_digest.as_str())
                    && view
                        .record
                        .get("profile")
                        .and_then(|profile| profile.get("operation"))
                        .and_then(Value::as_str)
                        == Some("work")
                    && (view.last(&["no-spawn"]).is_none() || view.spawned())
            })
            .collect();
        if let Some(&last_work) = own_work.last()
            && !last_work.delivered()
        {
            match later_delivery(
                state,
                task,
                instance_id,
                basis_digest,
                last_work,
                &mine,
                design,
            ) {
                Some((result_path, design_path)) => {
                    watched_paths.push(result_path);
                    watched_paths.push(design_path);
                }
                None => {
                    return Err(refuse(
                        TRANSPORT_NOT_DELIVERED,
                        task,
                        &format!(
                            "the latest design-bound run {} did not receive its complete design (its required originals were not all read); its edits stay, but completion needs a run that received it. Run oah call claude --stage initial --task {task}; for a whole-inline design, oah call codex --stage correction --task {task} also delivers it",
                            py_display(last_work.record.get("run")),
                        ),
                    ));
                }
            }
        }
    }

    Ok(FinishTransportCheck {
        report: Some(FinishTransportReport {
            version: 1,
            origins: task_origins,
            exempt: exempt.clone(),
        }),
        exempt,
        watched_paths,
        acknowledged: acknowledged_checks,
    })
}

fn current_identity(lease: &StoredLease<'_, '_>) -> Option<(String, String)> {
    let raw = lease.value("design").filter(|&raw| raw != "null")?;
    let record: Value = serde_json::from_str(raw).ok()?;
    let instance = record
        .get("task_identity")
        .and_then(Value::as_object)?
        .get("task_instance_id")
        .and_then(Value::as_str)?
        .to_owned();
    let basis = record.get("basis").and_then(Value::as_str)?.to_owned();
    Some((instance, basis))
}

fn later_delivery(
    state: &Path,
    task: &str,
    instance_id: &str,
    basis_digest: &str,
    after: &TransportView,
    origins: &[&TransportView],
    design: Option<&FinishDesignCheck>,
) -> Option<(PathBuf, PathBuf)> {
    let design = design?;
    let record = design.record();
    if record["task_identity"]["task_instance_id"].as_str() != Some(instance_id)
        || record["basis"].as_str() != Some(basis_digest)
    {
        return None;
    }
    let terminal = after.last(QUIESCENT_KINDS)?;
    let cutoff = timestamp::aware_timestamp(terminal.ts.as_deref()?)?;
    let report = design.prepared_report(None);
    let expected_key = report.evidence_key;
    let expected_fingerprint = report.fingerprint;

    let folder = state.join("runs").join(task);
    let mut entries: Vec<(String, PathBuf)> = fs::read_dir(&folder)
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            Some((name, entry.path()))
        })
        .collect();
    entries.sort_by(|a, b| b.0.cmp(&a.0));

    for (run_name, path) in entries {
        let result_path = path.join("result.json");
        let design_path = path.join("design.json");
        let Some(raw) = read_regular_bounded(&result_path, POLICY_FILE_LIMIT) else {
            continue;
        };
        let Some(saved) = read_regular_bounded(&design_path, POLICY_FILE_LIMIT) else {
            continue;
        };
        let (Ok(result_text), Ok(saved_text)) =
            (std::str::from_utf8(&raw), std::str::from_utf8(&saved))
        else {
            continue;
        };
        if !json::strict(result_text) || !json::strict(saved_text) {
            continue;
        }
        let (Ok(result), Ok(data)) = (
            serde_json::from_str::<Value>(result_text),
            serde_json::from_str::<Value>(saved_text),
        ) else {
            continue;
        };
        if !result.is_object() || !data.is_object() {
            continue;
        }
        let Some(started) = result
            .get("started_at")
            .and_then(Value::as_str)
            .and_then(timestamp::aware_timestamp)
        else {
            continue;
        };
        let Some(finished) = result
            .get("finished_at")
            .and_then(Value::as_str)
            .and_then(timestamp::aware_timestamp)
        else {
            continue;
        };
        let receiving = data.get("receiving").and_then(Value::as_object);
        let receiving_delivered = receiving
            .and_then(|map| map.get("delivered"))
            .is_some_and(|v| v == &Value::Bool(true));
        let exit_zero = result
            .get("exit_code")
            .and_then(Value::as_i64)
            .is_some_and(|code| code == 0);
        let valid_stage = matches!(
            result.get("stage").and_then(Value::as_str),
            Some("initial" | "correction" | "review")
        );
        if started > cutoff
            && finished >= started
            && result.get("status").and_then(Value::as_str) == Some("finished")
            && valid_stage
            && exit_zero
            && result.get("timed_out") == Some(&Value::Bool(false))
            && data.get("evidence_key").and_then(Value::as_str) == Some(expected_key.as_str())
            && data.get("fingerprint").and_then(Value::as_str)
                == Some(expected_fingerprint.as_str())
            && data.get("inline_complete") == Some(&Value::Bool(true))
            && receiving_delivered
        {
            let reference_delivery = receiving
                .and_then(|map| map.get("reference_delivery"))
                .and_then(Value::as_str);
            let transport = data.get("transport");
            if reference_delivery == Some("not-required")
                && transport.is_none_or(Value::is_null)
                && data.get("delivered") == Some(&Value::Bool(true))
            {
                return Some((result_path, design_path));
            }
            if reference_delivery == Some("complete")
                && let Some(transport_obj) = transport.and_then(Value::as_object)
                && let Some(origin_id) = data.get("origin").and_then(Value::as_str)
                && let Some(linked) = origins.iter().find(|item| {
                    item.origin == origin_id
                        && item.record.get("run").and_then(Value::as_str) == Some(run_name.as_str())
                })
                && linked.delivered()
                && linked.quiescent()
                && transport_obj.get("task_identity") == linked.record.get("task_identity")
                && transport_obj.get("task_basis_digest") == linked.record.get("task_basis_digest")
                && transport_obj.get("view") == linked.record.get("view")
                && let Some(manifest) = linked.record.get("manifest").and_then(Value::as_str)
                && transport_obj
                    .get("read_plan")
                    .and_then(|plan| plan.get("manifest_sha256"))
                    .and_then(Value::as_str)
                    == Some(format!("sha256:{manifest}").as_str())
            {
                return Some((result_path, design_path));
            }
        }
    }
    None
}

fn read_regular_bounded(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let (file, meta) = open_regular(path).ok()?;
    if meta.len() > limit as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > limit {
        return None;
    }
    Some(bytes)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExpectMode {
    Cleaned,
    Acknowledged,
    Unresolved,
}

enum VerifyExpect<'a> {
    Cleaned,
    Acknowledged(&'a Value),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckState {
    Clean,
    Staged,
    Committed,
    IntegrityFailed,
    Unknown,
}

struct OriginCheck {
    state: CheckState,
    code: Option<&'static str>,
    why: String,
}

impl OriginCheck {
    fn new(state: CheckState, why: impl Into<String>) -> Self {
        let code = match state {
            CheckState::Clean => None,
            CheckState::Committed => Some(TRANSPORT_COMMITTED),
            CheckState::Staged => Some(TRANSPORT_STAGED),
            CheckState::IntegrityFailed => Some(TRANSPORT_CHANGED),
            CheckState::Unknown => Some(TRANSPORT_HISTORY_UNKNOWN),
        };
        Self {
            state,
            code,
            why: why.into(),
        }
    }
}

#[derive(PartialEq, Eq)]
struct GitHead {
    head: Option<String>,
    unborn: bool,
}

struct TransportGit {
    env: Env,
    program: Option<PathBuf>,
}

impl TransportGit {
    fn new(env: &Env) -> Self {
        let env = read_only_env(env).with("GIT_LITERAL_PATHSPECS", "1");
        let program = find_git(&env).ok();
        Self { env, program }
    }

    fn run(&self, root: &Path, args: &[&str]) -> Result<proc::Output, String> {
        let program = self
            .program
            .as_ref()
            .ok_or_else(|| "git was not found on PATH".to_owned())?;
        let argv = [&["--no-pager", "--literal-pathspecs"][..], args].concat();
        proc::run_args_in(
            &self.env,
            program,
            &argv,
            GIT_TIMEOUT,
            GIT_LIMIT,
            Some(root),
            None,
        )
        .map_err(|error| error.to_string())
    }
}

fn worktree_repo_identity(git: &TransportGit, root: &Path) -> Option<String> {
    let out = git
        .run(
            root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let common = std::str::from_utf8(&out.stdout).ok()?.trim();
    if common.is_empty() {
        return None;
    }
    repo_identity(Path::new(common))
}

fn git_head(git: &TransportGit, root: &Path) -> Result<GitHead, String> {
    let found = git.run(root, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]);
    if let Ok(ref out) = found
        && out.status.success()
        && let Ok(text) = std::str::from_utf8(&out.stdout)
    {
        let oid = text.trim();
        if is_commit_oid(oid) {
            return Ok(GitHead {
                head: Some(oid.to_owned()),
                unborn: false,
            });
        }
    }
    if found.is_ok()
        && let Ok(symbolic) = git.run(root, &["symbolic-ref", "--quiet", "HEAD"])
        && symbolic.status.success()
        && let Ok(reference) = std::str::from_utf8(&symbolic.stdout)
    {
        let reference = reference.trim();
        if reference.starts_with("refs/heads/")
            && let Ok(absent) = git.run(root, &["show-ref", "--verify", "--quiet", reference])
            && absent.status.code() == Some(1)
            && absent.stderr.is_empty()
        {
            return Ok(GitHead {
                head: None,
                unborn: true,
            });
        }
    }
    Err(format!(
        "{TRANSPORT_HISTORY_UNKNOWN}: the HEAD of {} cannot be read",
        root.display()
    ))
}

fn is_commit_oid(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64) && validation::lower_hex(value.as_bytes(), value.len())
}

fn intersects(git: &TransportGit, record: &Value, root: &Path) -> OriginCheck {
    let Some(manifest) = record.get("manifest").and_then(Value::as_str) else {
        return OriginCheck::new(CheckState::Unknown, "missing origin manifest");
    };
    let path = format!("{DATA_DIR}/{manifest}");
    let head = match git_head(git, root) {
        Ok(head) => head,
        Err(why) => return OriginCheck::new(CheckState::Unknown, why),
    };
    if let Some(target) = &head.head {
        let Ok(listed) = git.run(root, &["rev-list", "--full-history", target, "--", &path]) else {
            return OriginCheck::new(CheckState::Unknown, "the history cannot be listed");
        };
        if !listed.status.success() {
            return OriginCheck::new(CheckState::Unknown, "the history cannot be listed");
        }
        let commits = String::from_utf8_lossy(&listed.stdout)
            .split_whitespace()
            .count();
        if commits > 0 {
            return OriginCheck::new(
                CheckState::Committed,
                format!("{commits} commit(s) reachable from the candidate hold {path}"),
            );
        }
    }
    let Ok(index) = git.run(root, &["ls-files", "-s", "-z", "--", &path]) else {
        return OriginCheck::new(CheckState::Unknown, "the index cannot be listed");
    };
    if !index.status.success() {
        return OriginCheck::new(CheckState::Unknown, "the index cannot be listed");
    }
    if index.stdout.iter().any(|&byte| byte != 0) {
        return OriginCheck::new(CheckState::Staged, format!("the index holds {path}"));
    }
    OriginCheck::new(
        CheckState::Clean,
        "no reachable commit or index entry holds it",
    )
}

fn verify_transport_origin(
    git: &TransportGit,
    origin: &Value,
    root: &Path,
    expect: VerifyExpect<'_>,
) -> Result<OriginCheck, FinishCommandError> {
    let Some(manifest) = origin.get("manifest").and_then(Value::as_str) else {
        return Ok(OriginCheck::new(
            CheckState::Unknown,
            "missing origin manifest",
        ));
    };
    let path = format!("{DATA_DIR}/{manifest}");
    let before = match git_head(git, root) {
        Ok(head) => head,
        Err(why) => return Ok(OriginCheck::new(CheckState::Unknown, why)),
    };
    let shallow = git.run(root, &["rev-parse", "--is-shallow-repository"]);
    if !shallow.is_ok_and(|out| {
        out.status.success()
            && std::str::from_utf8(&out.stdout).is_ok_and(|text| text.trim() == "false")
    }) {
        return Ok(OriginCheck::new(
            CheckState::Unknown,
            "the repository is shallow or its history cannot be read",
        ));
    }
    let replaced = git.run(
        root,
        &[
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            "refs/replace/",
        ],
    );
    let grafts = git.run(root, &["rev-parse", "--git-path", "info/grafts"]);
    let graft_exists = match grafts {
        Ok(out) if out.status.success() => match std::str::from_utf8(&out.stdout) {
            Ok(text) => root.join(text.trim()).exists(),
            Err(_) => true,
        },
        _ => true,
    };
    let has_replaced = !replaced.is_ok_and(|out| {
        out.status.success()
            && std::str::from_utf8(&out.stdout).is_ok_and(|text| text.trim().is_empty())
    });
    if has_replaced || graft_exists {
        return Ok(OriginCheck::new(
            CheckState::Unknown,
            "replacement refs or grafts can rewrite the history",
        ));
    }

    let Some(h0) = origin.get("h0").and_then(Value::as_object) else {
        return Ok(OriginCheck::new(
            CheckState::Unknown,
            "the origin has no start commit record",
        ));
    };
    let h0_head = match h0.get("head") {
        Some(Value::Null) => None,
        Some(Value::String(oid)) => Some(oid.as_str()),
        _ => {
            return Ok(OriginCheck::new(
                CheckState::Unknown,
                "the origin has an invalid start commit record",
            ));
        }
    };
    if h0_head.is_some() && before.head.is_none() {
        return Ok(OriginCheck::new(
            CheckState::Unknown,
            "HEAD became unborn after the run started",
        ));
    }

    let mut commits = 0usize;
    if let Some(before_head) = &before.head {
        let listed = if let Some(h0_oid) = h0_head {
            let ancestor = git.run(root, &["merge-base", "--is-ancestor", h0_oid, before_head]);
            if !ancestor.is_ok_and(|out| out.status.success()) {
                return Ok(OriginCheck::new(
                    CheckState::Unknown,
                    "the run's start commit is no longer an ancestor of HEAD (rewritten, diverged or missing history)",
                ));
            }
            let exclude = format!("^{h0_oid}");
            git.run(
                root,
                &[
                    "rev-list",
                    "--full-history",
                    before_head,
                    &exclude,
                    "--",
                    &path,
                ],
            )
        } else {
            git.run(
                root,
                &["rev-list", "--full-history", before_head, "--", &path],
            )
        };
        let Ok(listed) = listed else {
            return Ok(OriginCheck::new(
                CheckState::Unknown,
                "the new commits cannot be listed",
            ));
        };
        if !listed.status.success() {
            return Ok(OriginCheck::new(
                CheckState::Unknown,
                "the new commits cannot be listed",
            ));
        }
        commits = String::from_utf8_lossy(&listed.stdout)
            .split_whitespace()
            .count();
    }

    let Ok(index) = git.run(root, &["ls-files", "-s", "-z", "--", &path]) else {
        return Ok(OriginCheck::new(
            CheckState::Unknown,
            "the index cannot be listed",
        ));
    };
    if !index.status.success() {
        return Ok(OriginCheck::new(
            CheckState::Unknown,
            "the index cannot be listed",
        ));
    }

    let after = match git_head(git, root) {
        Ok(head) => head,
        Err(why) => return Ok(OriginCheck::new(CheckState::Unknown, why)),
    };
    if after != before {
        return Ok(OriginCheck::new(
            CheckState::Unknown,
            "HEAD moved while it was checked",
        ));
    }

    if commits > 0 {
        return Ok(OriginCheck::new(
            CheckState::Committed,
            format!("{commits} new commit(s) hold {path}"),
        ));
    }
    let staged_entries = index
        .stdout
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
        .count();
    if staged_entries > 0 {
        return Ok(OriginCheck::new(
            CheckState::Staged,
            format!("the index holds {staged_entries} entr(ies) under {path}"),
        ));
    }

    let present = fs::symlink_metadata(root.join(DATA_DIR).join(manifest)).is_ok();
    match expect {
        VerifyExpect::Cleaned => {
            if present {
                return Ok(OriginCheck::new(
                    CheckState::IntegrityFailed,
                    format!("{path} exists again after its verified cleanup"),
                ));
            }
        }
        VerifyExpect::Acknowledged(acknowledged) => {
            match retained::check_acknowledged(root, manifest, acknowledged) {
                retained::AcknowledgedCheck::Clean => {}
                retained::AcknowledgedCheck::Problem(why) => {
                    return Ok(OriginCheck::new(CheckState::IntegrityFailed, why));
                }
                #[cfg(windows)]
                retained::AcknowledgedCheck::UnsupportedWindows => {
                    return Err(windows_acknowledged_compat());
                }
            }
        }
    }

    Ok(OriginCheck::new(
        CheckState::Clean,
        "no commit or index entry holds the design data",
    ))
}

#[cfg(windows)]
fn windows_acknowledged_compat() -> FinishCommandError {
    FinishCommandError::Compatibility(LeaseWriteError::new(
        TRANSPORT_HISTORY_UNKNOWN,
        "rechecking retained Design transport acknowledgments on Windows requires the released Python finish guard; set OPEN_AGENT_HARNESS_PYTHON to its console interpreter",
    ))
}

fn location_of(view: &TransportView) -> String {
    format!(
        "run {} of task {}",
        py_display(view.record.get("run")),
        view.task
    )
}

fn py_display(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

fn refuse(code: &'static str, task: &str, reason: &str) -> FinishCommandError {
    LeaseWriteError::new(code, format!("task {task}: {reason}; the lease stays open")).into()
}
