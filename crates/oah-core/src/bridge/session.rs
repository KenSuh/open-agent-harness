use crate::paths::Env;
use crate::proc::resolve::{self, Resolution, Rule};
use serde_json::Value;
use std::ffi::OsStr;
#[cfg(windows)]
use std::io::IsTerminal;
use std::path::Path;
use std::time::Duration;

pub fn interactive(env: &Env) -> bool {
    if env.vars().any(|(name, value)| {
        let key = name.to_string_lossy().to_ascii_uppercase();
        !value.is_empty()
            && (key.starts_with("MAH_ORCA_")
                || key.starts_with("ORCA_ORCHESTRATION_")
                || matches!(
                    key.as_str(),
                    "CI" | "GITHUB_ACTIONS" | "OAH_UNATTENDED" | "ORCA_DISPATCH_ID"
                ))
    }) || !foreground_terminal()
    {
        return false;
    }
    match env
        .non_empty("ORCA_TERMINAL_HANDLE")
        .and_then(|handle| handle.to_str())
    {
        Some(handle) if handle.starts_with("term_") => orca_user_terminal(env, handle),
        None if env.non_empty("ORCA_TERMINAL_HANDLE").is_none()
            && env.non_empty("ORCA_AGENT_SESSION_ID").is_none() =>
        {
            true
        }
        _ => false,
    }
}

#[cfg(unix)]
fn foreground_terminal() -> bool {
    std::fs::File::open("/dev/tty").is_ok_and(|terminal| {
        rustix::termios::tcgetpgrp(&terminal).is_ok_and(|group| group == rustix::process::getpgrp())
    })
}

#[cfg(windows)]
fn foreground_terminal() -> bool {
    std::fs::File::open("CONIN$").is_ok_and(|terminal| terminal.is_terminal())
}

fn orca_user_terminal(env: &Env, handle: &str) -> bool {
    let command = env
        .non_empty("ORCA_CLI_COMMAND")
        .unwrap_or(OsStr::new("orca"));
    let path = Path::new(command);
    let program = if path.is_absolute() {
        path.to_path_buf()
    } else if command == "orca" {
        let Resolution::Found(executable) = resolve::resolve(env, "orca", Rule::host()) else {
            return false;
        };
        executable.source
    } else {
        return false;
    };
    let args = [
        "orchestration",
        "run-current",
        "--from",
        handle,
        "--environment",
        "local",
        "--json",
        "--full",
    ];
    crate::proc::run_args(env, &program, &args, Duration::from_secs(2), 32_768)
        .is_ok_and(|output| output.status.success() && no_orchestration_run(&output.stdout))
}

fn no_orchestration_run(bytes: &[u8]) -> bool {
    serde_json::from_slice::<Value>(bytes).is_ok_and(|output| {
        output["ok"] == true && output["result"].get("run").is_some_and(Value::is_null)
    })
}

#[cfg(test)]
mod tests {
    use super::no_orchestration_run;

    #[test]
    fn orca_requires_an_explicit_unbound_terminal_receipt() {
        assert!(no_orchestration_run(
            br#"{"ok":true,"result":{"run":null}}"#
        ));
        for output in [
            r#"{"ok":true,"result":{"run":{"id":"run_test"}}}"#,
            r#"{"ok":true,"result":{}}"#,
            r#"{"ok":false,"error":{"code":"consumer_fenced"}}"#,
            "unreachable",
        ] {
            assert!(!no_orchestration_run(output.as_bytes()), "{output}");
        }
    }
}
