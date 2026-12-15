mod orca;

use super::{RunRecord, SavedRun, WaitError, WaitErrorKind, WaitReport, WaitState, find_run_until};
use crate::lease_document::source_string;
use crate::paths::Env;
use crate::proc::Output;
use crate::proc::resolve::{Resolution, Rule, resolve};
use crate::proc::tree::{TreeError, TreeRun, run_tree};
use crate::tasks::CancelToken;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const WAIT_LIMIT: Duration = Duration::from_secs(540);
const GIT_LIMIT: Duration = Duration::from_secs(30);
const PROCESS_POLL: Duration = Duration::from_millis(200);

pub fn wait(env: &Env, id: &str, deadline: Instant, as_json: bool) -> WaitReport {
    wait_for_record(env, id, deadline)
        .map_or_else(|error| error.report(), |record| record.report(as_json))
}

fn wait_for_record(env: &Env, id: &str, deadline: Instant) -> Result<RunRecord, WaitError> {
    let (root, state) = repo_and_state(env, id, deadline)?;
    let saved = find_run_until(&state, id, Some(deadline))?;
    let mut current = saved.read(Some(deadline))?;
    let mut orca = None;
    while Instant::now() < deadline {
        let next = match current.state() {
            WaitState::Terminal(_) | WaitState::NativeOffer => break,
            WaitState::ActiveOrca => {
                if orca.is_none() {
                    let connected = orca::Client::connect(env, &root);
                    if remaining(id, deadline).is_err() {
                        break;
                    }
                    orca = Some(connected?);
                }
                orca.as_ref()
                    .expect("connected")
                    .step(&saved, &current, deadline)
            }
            WaitState::ActiveProcess => process_step(&saved, &current, deadline),
        };
        match next {
            Ok(record) => current = record,
            Err(error) if error.kind == WaitErrorKind::Deadline => break,
            Err(error) => return Err(error),
        }
    }
    Ok(current)
}

fn process_step(
    saved: &SavedRun,
    current: &RunRecord,
    deadline: Instant,
) -> Result<RunRecord, WaitError> {
    if let Some(pid) = active_pid(current)
        && !alive(pid)
    {
        let error = format!(
            "OAH_RUN_LOST: the runner (pid {pid}) exited without recording a result; read the run's logs and call the engine again"
        );
        return saved.publish_lost(deadline, &error, |latest| {
            latest.state() == WaitState::ActiveProcess && active_pid(latest) == Some(pid)
        });
    }
    std::thread::sleep(PROCESS_POLL.min(remaining(saved.id(), deadline)?));
    saved.read(Some(deadline))
}

fn active_pid(record: &RunRecord) -> Option<u32> {
    matches!(
        source_string(record.field("status")).as_deref(),
        Some(b"queued" | b"running")
    )
    .then(|| pid(record))
    .flatten()
}

fn pid(record: &RunRecord) -> Option<u32> {
    record.field("pid").parse().ok().filter(|pid| *pid != 0)
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    use rustix::{
        io::Errno,
        process::{Pid, test_kill_process},
    };
    i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .is_none_or(|pid| test_kill_process(pid) != Err(Errno::SRCH))
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, STILL_ACTIVE},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };

    let mut code = 0u32;
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let running = GetExitCodeProcess(handle, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(handle);
        running
    }
}

fn repo_and_state(env: &Env, id: &str, deadline: Instant) -> Result<(PathBuf, PathBuf), WaitError> {
    let git = match resolve(env, "git", Rule::host()) {
        Resolution::Found(found) => found.argv,
        Resolution::Missing => {
            return Err(environment("OAH_GIT_MISSING", "git was not found on PATH"));
        }
        Resolution::UnsupportedShim { reason, .. } => {
            return Err(environment("OAH_UNSUPPORTED_BATCH_SHIM", reason));
        }
    };
    let output = |directory: &Path, argv: &[&str]| {
        let mut args = git.clone();
        args.extend(["-C".into(), directory.into()]);
        args.extend(argv.iter().map(OsString::from));
        let reply = match execute(env, &args, deadline, GIT_LIMIT) {
            Ok(reply) => reply,
            Err(TreeError::Timeout) => return Err(WaitError::timeout(id)),
            Err(TreeError::Spawn(error) | TreeError::Wait(error)) => {
                return Err(WaitError::storage(directory, error));
            }
            Err(other) => {
                return Err(WaitError::storage(
                    directory,
                    std::io::Error::other(format!("{other:?}")),
                ));
            }
        };
        let stdout = String::from_utf8_lossy(&reply.stdout);
        if reply.status.success() && !stdout.trim().is_empty() {
            Ok(PathBuf::from(stdout.trim()))
        } else {
            Err(environment(
                "OAH_NOT_A_REPO",
                "cannot locate the repository; run oah wait inside its worktree",
            ))
        }
    };
    let root = output(env.cwd(), &["rev-parse", "--show-toplevel"])?;
    let common = output(
        &root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let state = env
        .non_empty("OAH_STATE_DIR")
        .map_or_else(|| common.join("oah"), |path| env.cwd().join(path));
    Ok((root, state))
}

fn remaining(id: &str, deadline: Instant) -> Result<Duration, WaitError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(WaitError::timeout(id))
    } else {
        Ok(remaining)
    }
}

fn execute(
    env: &Env,
    args: &[OsString],
    deadline: Instant,
    cap: Duration,
) -> Result<Output, TreeError> {
    let (program, args) = args.split_first().expect("resolved program");
    let args = args
        .iter()
        .map(OsString::as_os_str)
        .collect::<Vec<&OsStr>>();
    let vars = env
        .vars()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect::<Vec<_>>();
    let timeout = deadline.saturating_duration_since(Instant::now()).min(cap);
    if timeout.is_zero() {
        return Err(TreeError::Timeout);
    }
    run_tree(
        &TreeRun {
            program: Path::new(program),
            args: &args,
            env: &vars,
            cwd: env.cwd(),
            deadline: timeout,
            stdout_limit: 8 * 1024 * 1024,
            stderr_limit: 1024 * 1024,
            grace: Duration::ZERO,
        },
        &CancelToken::new(),
    )
}

fn environment(code: &'static str, message: impl Into<String>) -> WaitError {
    WaitError::new(WaitErrorKind::Environment(code), message.into())
}
