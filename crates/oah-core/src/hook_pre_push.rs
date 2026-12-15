use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::ExitStatus;
use std::time::Duration;

use crate::intent::python_space;
use crate::lease_document::{
    LeaseStatusSnapshotError, resolve_with_missing, with_lease_status_entries,
};
use crate::paths::{Env, git_worktree_paths};
use crate::proc::resolve::{Resolution, Rule, resolve, resolve_in};
use crate::proc::tree::{TreeError, TreeRun, run_tree_with_timeout_output};
use crate::tasks::CancelToken;

const SCAN_TIMEOUT: Duration = Duration::from_secs(300);
const OUTPUT_LIMIT: usize = 16 * 1024 * 1024;

pub enum Decision {
    Allow,
    Warn(&'static str),
    Refuse(String),
}

pub fn check(env: &Env, remote: &str, input: &str) -> Decision {
    match check_push(env, remote, input) {
        Ok(decision) => decision,
        Err(error) => Decision::Refuse(error),
    }
}

fn check_push(env: &Env, remote: &str, input: &str) -> Result<Decision, String> {
    let (root, common_dir) = git_worktree_paths(env)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                env.cwd().display()
            )
        })?;
    let state_override = env.non_empty("OAH_STATE_DIR").map(Path::new);
    let state = state_override.map_or_else(|| common_dir.join("oah"), |path| env.cwd().join(path));
    let root_identity = resolve_with_missing(&root).map_err(|error| path_error(&root, &error))?;
    let lease = with_lease_status_entries(
        &state,
        || chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
        |_, entries| {
            for entry in entries {
                let worktree = entry.worktree();
                let path = std::str::from_utf8(&worktree)
                    .map_err(|_| "OAH_STATE_CORRUPT: lease worktree is not UTF-8")?;
                let path = env.cwd().join(path);
                let identity = resolve_with_missing(&path).map_err(|error| path_error(&path, &error))?;
                if !same_path(&root_identity, &identity) {
                    continue;
                }
                let task = String::from_utf8_lossy(&entry.record.task);
                let agent: String = serde_json::from_str(entry.core_field("agent").unwrap_or("null"))
                    .map_err(|error| format!("OAH_STATE_CORRUPT: {error}"))?;
                let label = if entry.stale { " (stale)" } else { "" };
                return Ok(Some(format!(
                    "OAH_PUSH_REFUSED: task {task} held by {agent} is still open on this worktree{label}. \
                     Finish it with oah finish --task {task} --agent {agent} --summary \"<what you did>\", \
                     or drop it with oah release --task {task} --agent {agent} --reason \"<why>\", \
                     then push again.\n"
                )));
            }
            Ok::<_, String>(None)
        },
    )
    .map_err(|error| match error {
        LeaseStatusSnapshotError::Storage(error) => error.status_diagnostic(state_override),
        LeaseStatusSnapshotError::Comparison(error) => format!("OAH_STATE_CORRUPT: {error}"),
    })??;
    if let Some(message) = lease {
        return Ok(Decision::Refuse(message));
    }

    let command = match find_gitleaks(env) {
        Resolution::Found(found) => found.argv,
        Resolution::Missing => {
            return Ok(Decision::Warn(
                "oah pre-push: gitleaks is not installed, so the pushed commits were not scanned for secrets \
             (unused(no gitleaks)). Install it from https://github.com/gitleaks/gitleaks#installing\n",
            ));
        }
        Resolution::UnsupportedShim { path, reason } => {
            return Err(format!(
                "OAH_GITLEAKS_FAILED: OAH_UNSUPPORTED_BATCH_SHIM: {}: {reason}. Install the tool's native executable, \
             or configure an explicit command such as [\"node.exe\", \"<path to the script>\"] in .oah/config.toml.",
                path.display()
            ));
        }
    };
    let environment = env
        .vars()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect::<Vec<_>>();
    let cancel = CancelToken::new();
    for range in ranges(input, remote) {
        let mut args = command[1..]
            .iter()
            .map(|arg| arg.as_os_str())
            .collect::<Vec<_>>();
        args.extend([
            OsStr::new("detect"),
            OsStr::new("--source"),
            root.as_os_str(),
            OsStr::new("--log-opts"),
            OsStr::new(&range),
            OsStr::new("--redact"),
            OsStr::new("--no-banner"),
            OsStr::new("--exit-code"),
            OsStr::new("1"),
        ]);
        let run = TreeRun {
            program: Path::new(&command[0]),
            args: &args,
            env: &environment,
            cwd: env.cwd(),
            deadline: SCAN_TIMEOUT,
            stdout_limit: OUTPUT_LIMIT,
            stderr_limit: OUTPUT_LIMIT,
            grace: Duration::ZERO,
        };
        let mut partial = Default::default();
        let (stdout, stderr, diagnostic) = match run_tree_with_timeout_output(
            &run,
            &cancel,
            &mut partial,
        ) {
            Ok(output) if output.status.success() => continue,
            Ok(output) => {
                let code = exit_status(output.status);
                let message = if code == 1 {
                    String::from(
                        "OAH_PUSH_SECRETS: gitleaks found possible secrets in the commits being pushed (redacted above). \
                         Remove them from those commits, rotate any real key, then push again.\n",
                    )
                } else {
                    scan_failure(&format!("exited {code}"))
                };
                (output.stdout, output.stderr, message)
            }
            Err(TreeError::Timeout) => {
                let [stdout, stderr] = partial;
                (stdout, stderr, scan_failure("timed out"))
            }
            Err(TreeError::Spawn(error) | TreeError::Wait(error)) => {
                return Err(scan_failure(&format!("could not run: {error}")));
            }
            Err(TreeError::TooLarge) => return Err(scan_failure("printed more than expected")),
            Err(TreeError::Cancelled) => return Err(scan_failure("was cancelled")),
            Err(TreeError::NotAbsolute) => return Err(scan_failure("path is not absolute")),
        };
        return Ok(Decision::Refuse(format!(
            "{}{}{diagnostic}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        )));
    }
    Ok(Decision::Allow)
}

fn path_error(path: &Path, error: &io::Error) -> String {
    format!("OAH_STATE_IO: cannot resolve {}: {error}", path.display())
}

fn same_path(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        left.to_string_lossy().to_lowercase() == right.to_string_lossy().to_lowercase()
    } else {
        left == right
    }
}

fn find_gitleaks(env: &Env) -> Resolution {
    if cfg!(windows) {
        return resolve(env, "gitleaks", Rule::Windows);
    }
    let path = env.var("PATH").unwrap_or(OsStr::new("/bin:/usr/bin"));
    if path.is_empty() {
        return Resolution::Missing;
    }
    std::env::split_paths(path)
        .map(|folder| resolve_in(env, &env.cwd().join(folder), "gitleaks", Rule::Unix))
        .find(|result| *result != Resolution::Missing)
        .unwrap_or(Resolution::Missing)
}

fn ranges<'a>(input: &'a str, remote: &'a str) -> impl Iterator<Item = String> + 'a {
    input
        .split_terminator([
            '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .filter_map(move |line| {
            let mut parts = line.split(python_space).filter(|part| !part.is_empty());
            let [Some(_), Some(local), Some(_), Some(remote_sha), None] =
                std::array::from_fn(|_| parts.next())
            else {
                return None;
            };
            let zero = |sha: &str| sha.bytes().all(|byte| byte == b'0');
            if zero(local) {
                return None;
            }
            Some(if zero(remote_sha) {
                format!("{local} --not --remotes={remote}")
            } else {
                format!("{remote_sha}..{local}")
            })
        })
}

fn scan_failure(state: &str) -> String {
    format!("OAH_GITLEAKS_FAILED: gitleaks {state}; fix the error above, then push again.\n")
}

fn exit_status(status: ExitStatus) -> i64 {
    if let Some(code) = status.code() {
        return if cfg!(windows) {
            i64::from(code.cast_unsigned())
        } else {
            i64::from(code)
        };
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        -i64::from(status.signal().unwrap_or(1))
    }
    #[cfg(not(unix))]
    -1
}
