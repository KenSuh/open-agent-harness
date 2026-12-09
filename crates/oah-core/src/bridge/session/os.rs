use crate::paths::Env;
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Host {
    Orca,
    Desktop,
}

#[cfg(unix)]
pub(super) fn terminal_host(env: &Env, needs_agent: bool) -> Option<Host> {
    use std::collections::HashMap;

    let terminal = std::fs::File::open("/dev/tty").ok()?;
    let foreground = rustix::termios::tcgetpgrp(&terminal).ok()?;
    let rows = run(env, Path::new("/bin/ps"), &["-axo", "pid=,ppid=,comm="])?;
    let rows: HashMap<_, _> = rows
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let (pid, rest) = line.split_once(char::is_whitespace)?;
            let (parent, command) = rest.trim_start().split_once(char::is_whitespace)?;
            Some((
                pid.parse::<u32>().ok()?,
                (parent.parse::<u32>().ok()?, command.trim()),
            ))
        })
        .collect();
    let mut pid = std::process::id();
    let mut agents = false;
    let mut hosts = Vec::new();
    for _ in 0..24 {
        let Some(&(parent, program)) = rows.get(&pid) else {
            break;
        };
        let name = executable_name(program);
        if is_agent(&name) {
            if agents {
                return None;
            }
            let agent = rustix::process::Pid::from_raw(pid.try_into().ok()?)?;
            if rustix::process::getpgid(Some(agent)).ok()? != foreground {
                return None;
            }
            let pid_arg = pid.to_string();
            let args = run(
                env,
                Path::new("/bin/ps"),
                &["-ww", "-p", &pid_arg, "-o", "args="],
            )?;
            if !agent_is_interactive(&name, &args) {
                return None;
            }
            agents = true;
        }
        hosts.push(name);
        if parent == 0 || parent == pid {
            break;
        }
        pid = parent;
    }
    if !agents && (needs_agent || rustix::process::getpgrp() != foreground) {
        return None;
    }
    classify_hosts(hosts.iter().map(String::as_str))
}

#[cfg(windows)]
pub(super) fn terminal_host(env: &Env, needs_agent: bool) -> Option<Host> {
    use serde::Deserialize;
    use std::io::IsTerminal;
    use std::path::PathBuf;

    #[derive(Deserialize)]
    struct Process {
        name: String,
        args: Option<String>,
    }

    if !std::fs::File::open("CONIN$").is_ok_and(|file| file.is_terminal()) {
        return None;
    }
    let root = PathBuf::from(env.non_empty("SystemRoot")?);
    let powershell = root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut child_env = env.clone();
    child_env.set("OAH_BRIDGE_CHECK_PID", std::process::id().to_string());
    let script = r#"
        $id = [uint32]$env:OAH_BRIDGE_CHECK_PID
        $rows = @()
        for ($i=0; $i -lt 24 -and $id -ne 0; $i++) {
            $process = Get-CimInstance Win32_Process -Filter ("ProcessId=" + $id)
            if (-not $process) { break }
            $command = if ($process.Name -in 'codex.exe','claude.exe','agy.exe') {$process.CommandLine} else {$null}
            $rows += @{name=$process.Name; args=$command}
            if ($process.ParentProcessId -eq $id) { break }
            $id = $process.ParentProcessId
        }
        ConvertTo-Json -Compress -InputObject $rows
    "#;
    let rows = run(
        &child_env,
        &powershell,
        &["-NoProfile", "-NonInteractive", "-Command", script],
    )?;
    let rows: Vec<Process> = serde_json::from_str(&rows).ok()?;
    let agents: Vec<_> = rows
        .iter()
        .filter(|row| is_agent(&executable_name(&row.name)))
        .collect();
    match agents.as_slice() {
        [] if !needs_agent => (),
        [agent] if agent_is_interactive(&executable_name(&agent.name), agent.args.as_deref()?) => {
            ()
        }
        _ => return None,
    }
    let names: Vec<_> = rows.iter().map(|row| executable_name(&row.name)).collect();
    classify_hosts(names.iter().map(String::as_str))
}

fn executable_name(program: &str) -> String {
    let name = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).into()
}

fn classify_hosts<'a>(hosts: impl IntoIterator<Item = &'a str>) -> Option<Host> {
    let mut known = None;
    for name in hosts {
        match name {
            "script" | "tmux" | "screen" | "sshd" => return None,
            "orca" | "orca agents" | "orca-terminal-host" | "orca-ide" | "orca terminal host" => {
                known = Some(Host::Orca);
            }
            "terminal"
            | "iterm2"
            | "itermserver"
            | "ghostty"
            | "wezterm-gui"
            | "alacritty"
            | "kitty"
            | "gnome-terminal-server"
            | "konsole"
            | "kgx"
            | "xterm"
            | "foot"
            | "windowsterminal"
            | "openconsole"
            | "conhost"
                if known.is_none() =>
            {
                known = Some(Host::Desktop)
            }
            _ => (),
        }
    }
    known
}

fn is_agent(name: &str) -> bool {
    matches!(name, "codex" | "claude" | "agy")
}

fn agent_is_interactive(name: &str, args: &str) -> bool {
    !args.trim().is_empty()
        && !args.split_ascii_whitespace().any(|arg| {
            let arg = arg.trim_matches('"');
            matches!(
                arg,
                "--print" | "--non-interactive" | "--headless" | "--print-only"
            ) || (name != "codex" && arg == "-p")
                || (name == "codex" && matches!(arg, "exec" | "e" | "review" | "app-server"))
                || arg.starts_with("--print=")
        })
}

fn run(env: &Env, program: &Path, args: &[&str]) -> Option<String> {
    let output =
        crate::proc::run_args(env, program, args, Duration::from_secs(3), 512 * 1024).ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::{Host, agent_is_interactive, classify_hosts};

    #[test]
    fn a_pty_by_itself_is_not_a_known_desktop_terminal() {
        assert_eq!(classify_hosts(["codex", "script", "terminal"]), None);
        assert_eq!(classify_hosts(["claude", "zsh"]), None);
        assert_eq!(
            classify_hosts(["agy", "login", "orca-terminal-host"]),
            Some(Host::Orca)
        );
        assert_eq!(
            classify_hosts(["codex", "zsh", "terminal"]),
            Some(Host::Desktop)
        );
        assert_eq!(
            classify_hosts(["codex", "zsh", "conhost", "orca"]),
            Some(Host::Orca)
        );
        assert!(!agent_is_interactive("codex", "codex --model example exec"));
        assert!(!agent_is_interactive("claude", "claude --print"));
        assert!(!agent_is_interactive("agy", "agy -p example"));
        assert!(agent_is_interactive(
            "codex",
            "codex --model example -p default"
        ));
    }
}
