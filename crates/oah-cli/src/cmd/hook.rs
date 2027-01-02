mod stop;

use clap::{Arg, ArgMatches, Command, value_parser};
use oah_core::hook_pre_push::{self, Decision as PushDecision};
use oah_core::intent::python_repr;
use oah_core::paths::Env;
use std::ffi::OsString;
use std::io::{self, IsTerminal, Read};
use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use super::impact;
use super::impact::emit;

const USAGE: &str = "usage: oah hook [-h] name ...";
const HELP: &str = "
positional arguments:
  name        the hook to run, for example stop or pre-push
  hook_args   arguments the caller passes through

options:
  -h, --help  show this help message and exit";
const KNOWN: &str =
    "post-commit, post-merge, pre-commit, pre-push, session-start, stop, usage-track";

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let args = if matches!(args, [separator, ..] if separator == "--") {
        &args[1..]
    } else {
        args
    };
    let (command, args) = args.split_first()?;
    if command != "hook" {
        return None;
    }

    let mut args = args.iter().map(|arg| arg.to_string_lossy());
    let mut extras = Vec::new();
    let mut separator_before_name = false;
    let name = loop {
        let Some(arg) = args.next() else {
            break None;
        };
        if arg == "--" {
            separator_before_name = true;
            break args.next();
        }
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg.as_ref(), None), |(flag, value)| (flag, Some(value)));
        let long_help = flag.starts_with("--") && "--help".starts_with(flag);
        if long_help || flag.starts_with("-h") {
            if let Some(value) = value.filter(|_| long_help || flag == "-h") {
                emit(
                    io::stderr(),
                    format_args!(
                        "{USAGE}\noah hook: error: argument -h/--help: ignored explicit argument {}\n",
                        python_repr(value)
                    ),
                );
                return Some(ExitCode::from(super::USAGE));
            }
            emit(io::stdout(), format_args!("{USAGE}\n{HELP}\n"));
            return Some(ExitCode::SUCCESS);
        }
        let is_option = arg.strip_prefix('-').is_some_and(|suffix| {
            !suffix.is_empty()
                && !arg.contains(' ')
                && !suffix
                    .strip_prefix('.')
                    .unwrap_or(suffix)
                    .starts_with(|ch: char| ch.is_ascii_digit())
        });
        if !is_option {
            break Some(arg);
        }
        extras.push(arg);
    };

    match name.as_deref() {
        None => emit(
            io::stderr(),
            format_args!("{USAGE}\noah hook: error: the following arguments are required: name\n"),
        ),
        Some(_) if !extras.is_empty() => emit(
            io::stderr(),
            format_args!(
                "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}\n",
                extras.join(" ")
            ),
        ),
        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
        Some(name @ ("post-commit" | "post-merge")) => {
            return Some(run_impact(name));
        }
        Some("session-start") => return Some(run_session_start()),
        Some("usage-track") => return Some(run_usage_track()),
        Some("pre-commit") => return Some(run_pre_commit()),
        Some("pre-push") => {
            let mut remote = args.next();
            if !separator_before_name && remote.as_deref() == Some("--") {
                remote = args.next();
            }
            return Some(run_pre_push(remote.as_deref().unwrap_or("origin")));
        }
        Some("stop") => return Some(stop::run()),
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        Some("post-commit" | "post-merge") => return None,
        Some(name) => emit(
            io::stderr(),
            format_args!(
                "OAH_HOOK_UNKNOWN: {} is not a hook this oah provides; known hooks: {KNOWN}. Reinstall it with oah hooks install <kind>\n",
                python_repr(name)
            ),
        ),
    }
    Some(ExitCode::from(super::USAGE))
}

fn run_pre_push(remote: &str) -> ExitCode {
    let mut input = Vec::new();
    if let Err(error) = io::stdin().lock().read_to_end(&mut input) {
        emit(
            io::stderr(),
            format_args!("OAH_PUSH_REFUSED: cannot read hook input: {error}\n"),
        );
        return ExitCode::FAILURE;
    }
    let decision = match Env::from_process() {
        Ok(env) => hook_pre_push::check(&env, remote, &String::from_utf8_lossy(&input)),
        Err(error) => PushDecision::Refuse(error.to_string()),
    };
    match decision {
        PushDecision::Allow => ExitCode::SUCCESS,
        PushDecision::Warn(message) => {
            emit(io::stderr(), format_args!("{message}"));
            ExitCode::SUCCESS
        }
        PushDecision::Refuse(message) => {
            let ending = if message.ends_with('\n') { "" } else { "\n" };
            emit(io::stderr(), format_args!("{message}{ending}"));
            ExitCode::FAILURE
        }
    }
}

fn run_pre_commit() -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            emit(io::stderr(), format_args!("{error}\n"));
            return ExitCode::from(super::ENVIRONMENT);
        }
    };

    // Supervisor deterministic pre-commit staged-scope guard (§6.3):
    // only active when the current worktree holds an active non-stale lease.
    if let Ok(project) = oah_core::paths::locate_project(&env, env.cwd())
        && let Ok(check) = oah_core::supervisor::evidence::check_staged_scope(&env, &project.root)
        && !check.out_of_scope_files.is_empty()
    {
        let files = check.out_of_scope_files.join(", ");
        let task_label = check.task.as_deref().unwrap_or("active-lease");
        emit(
            io::stderr(),
            format_args!(
                "{}: staged files outside active lease scope ({task_label}): {files}\n",
                oah_core::error::codes::SUP_SCOPE_VIOLATION
            ),
        );
        let sup_opts = oah_core::supervisor::ClientOptions {
            project_root: Some(project.root.clone()),
            ..Default::default()
        };
        let _ = oah_core::supervisor::record_event_if_running(
            &env,
            oah_core::supervisor::protocol::RecordEventParams {
                project_id: oah_core::supervisor::checkin::resolve_project_id(&env, &project.root),
                worker_id: None,
                task: check.task,
                severity: oah_core::supervisor::protocol::EventSeverity::Error,
                kind: oah_core::supervisor::protocol::EventKind::ScopeViolation,
                code: Some(oah_core::error::codes::SUP_SCOPE_VIOLATION.to_string()),
                summary: format!("Pre-commit blocked out-of-scope staged files: {files}"),
                recommended_action: Some(String::from(
                    "Unstage out-of-scope files or expand the active lease scope with `oah renew`.",
                )),
                details: serde_json::json!({ "out_of_scope_files": check.out_of_scope_files }),
            },
            &sup_opts,
        );
        return ExitCode::FAILURE;
    }

    let verdict = match oah_core::wiki::pre_commit::check(&env) {
        Ok(verdict) => verdict,
        Err(error) => {
            emit(io::stderr(), format_args!("{error}\n"));
            return ExitCode::from(error.exit_code());
        }
    };
    let mut stderr = io::stderr().lock();
    for line in verdict.warnings.iter().chain(&verdict.blocked) {
        emit(&mut stderr, format_args!("{line}\n"));
    }
    if verdict.blocked.is_empty() {
        return ExitCode::SUCCESS;
    }
    emit(
        stderr,
        format_args!(
            "The wiki commit check refused this commit. Fix the lines above, stage the fixes and commit again.\n"
        ),
    );
    ExitCode::FAILURE
}

fn run_usage_track() -> ExitCode {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return ExitCode::SUCCESS;
    }
    let mut bytes = Vec::new();
    let _ = stdin.lock().take(2 * 1024 * 1024).read_to_end(&mut bytes);
    if !bytes.is_empty()
        && let Ok(payload) = std::str::from_utf8(&bytes)
        && let Ok(env) = Env::from_process()
    {
        oah_core::app::skill_usage_sync::record_claude_post_tool_use(&env, payload);
    }
    ExitCode::SUCCESS
}

fn run_session_start() -> ExitCode {
    if std::env::var_os("OAH_WORKER").is_some_and(|value| value == "1") {
        return ExitCode::SUCCESS;
    }
    if let Ok(env) = Env::from_process() {
        let Ok(cwd) = payload_cwd().transpose() else {
            return ExitCode::SUCCESS;
        };
        let target_cwd = cwd.as_deref().unwrap_or(env.cwd());
        let sup_opts = oah_core::supervisor::ClientOptions {
            project_root: Some(target_cwd.to_path_buf()),
            ..Default::default()
        };
        let _ = oah_core::supervisor::ensure_started_with(
            &env,
            oah_core::supervisor::StartReason::AutoCli,
            &sup_opts,
        );
        let lines = oah_core::init::session_start(&env, target_cwd);
        let mut stdout = io::stdout().lock();
        for line in lines {
            emit(&mut stdout, format_args!("{line}\n"));
        }
    }
    ExitCode::SUCCESS
}

fn payload_cwd() -> Option<Result<PathBuf, ()>> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return None;
    }
    let mut payload = String::new();
    stdin.lock().read_to_string(&mut payload).ok()?;
    let data = super::check::json::parse(&payload).ok()?;
    let cwd = data.root().get("cwd")?.string_units()?;
    (!cwd.is_empty()).then(|| cwd_path(cwd))
}

#[cfg(windows)]
fn cwd_path(cwd: &[u16]) -> Result<PathBuf, ()> {
    use std::os::windows::ffi::OsStringExt;
    Ok(OsString::from_wide(cwd).into())
}

#[cfg(unix)]
fn cwd_path(cwd: &[u16]) -> Result<PathBuf, ()> {
    use std::os::unix::ffi::OsStringExt;
    let mut bytes = Vec::new();
    for unit in char::decode_utf16(cwd.iter().copied()) {
        match unit {
            Ok(ch) => bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes()),
            Err(error) => match error.unpaired_surrogate() {
                byte @ 0xdc80..=0xdcff => bytes.push(byte as u8),
                _ => return Err(()),
            },
        }
    }
    Ok(OsString::from_vec(bytes).into())
}

#[cfg(not(any(unix, windows)))]
fn cwd_path(cwd: &[u16]) -> Result<PathBuf, ()> {
    String::from_utf16(cwd).map(PathBuf::from).map_err(|_| ())
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn run_impact(name: &str) -> ExitCode {
    let outcome = impact::ensure_fresh().and_then(|result| {
        let map = impact::refresh_info(&result)?;
        let commit: String = map.commit.chars().take(12).collect();
        emit(
            io::stdout(),
            format_args!(
                "oah {name}: map {} at {commit} ({} changed files)\n",
                map.action, map.changed
            ),
        );
        impact::show_warnings(&map, false);
        Ok(())
    });
    if let Err((code, message)) = outcome {
        emit(
            io::stderr(),
            format_args!(
                "{code}: {message}\noah {name}: the impact map was not refreshed; your git operation itself is fine. Run oah impact refresh to retry.\n"
            ),
        );
        return ExitCode::from(super::ENVIRONMENT);
    }
    ExitCode::SUCCESS
}

/// The v0.4.0 hook entry (v0.4:src/oah/hooks.py:63): `oah hook <kind> [args…]`, hidden from help (§12.1 Q8).
pub fn command() -> Command {
    Command::new("hook")
        .hide(true)
        .arg(
            Arg::new("kind")
                .required(true)
                .value_parser(value_parser!(OsString)),
        )
        .arg(
            Arg::new("args")
                .num_args(0..)
                .trailing_var_arg(true)
                .allow_hyphen_values(true)
                .value_parser(value_parser!(OsString)),
        )
}

/// Exit 0 with one stderr line (CONTRACTS C5): the 0.4 hook did not run. Nothing is read or written.
pub fn run(matches: &ArgMatches) -> ExitCode {
    let kind = matches
        .get_one::<OsString>("kind")
        .map(|kind| kind.to_string_lossy().into_owned())
        .unwrap_or_default();
    eprintln!("oah: the 0.4 hook {kind:?} did not run; OAH 1.0 does not run 0.4 hooks");
    ExitCode::SUCCESS
}
