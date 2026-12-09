use crate::paths::Env;
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Host {
    Orca,
    Desktop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AgentParent {
    Required,
    Allowed,
    Absent,
}

#[cfg(unix)]
pub(super) fn terminal_host(env: &Env, expected: AgentParent) -> Option<Host> {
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
        #[cfg(target_os = "linux")]
        let absolute = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
        #[cfg(target_os = "linux")]
        let program = absolute
            .as_deref()
            .and_then(Path::to_str)
            .unwrap_or(program);
        let name = executable_name(program);
        if is_agent(&name) {
            if agents || expected == AgentParent::Absent {
                return None;
            }
            let agent = rustix::process::Pid::from_raw(pid.try_into().ok()?)?;
            if rustix::process::getpgid(Some(agent)).ok()? != foreground {
                return None;
            }
            let args = process_arguments(pid)?;
            if !agent_is_interactive(&name, &args)
                || crate::bridge::profile::remote_startup(env, &name)
            {
                return None;
            }
            #[cfg(target_os = "macos")]
            if name == "claude" && !has_terminal_output(env, pid) {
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
    if !agents && (expected == AgentParent::Required || rustix::process::getpgrp() != foreground) {
        return None;
    }
    classify_hosts(hosts.iter().map(String::as_str))
}

#[cfg(target_os = "macos")]
fn has_terminal_output(env: &Env, pid: u32) -> bool {
    run(
        env,
        Path::new("/usr/sbin/lsof"),
        &["-nP", "-w", "-a", "-p", &pid.to_string(), "-d", "1", "-Fn"],
    )
    .is_some_and(|rows| rows.lines().any(|line| line.starts_with("n/dev/tty")))
}

#[cfg(target_os = "macos")]
fn process_arguments(pid: u32) -> Option<Vec<String>> {
    let pid = i32::try_from(pid).ok()?;
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut bytes = vec![0_u8; 1024 * 1024];
    let mut length = bytes.len();
    // KERN_PROCARGS2 copies argc, the executable path, padding and null-terminated argv strings.
    let result = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as _,
            bytes.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return None;
    }
    let bytes = bytes.get(..length)?;
    let count = usize::try_from(i32::from_ne_bytes(bytes.get(..4)?.try_into().ok()?)).ok()?;
    let body = bytes.get(4..)?;
    let path_end = body.iter().position(|byte| *byte == 0)?;
    let args = body.get(path_end + 1..)?;
    let first = args.iter().position(|byte| *byte != 0)?;
    let rows: Vec<_> = args[first..].split(|byte| *byte == 0).take(count).collect();
    (rows.len() == count && count != 0).then(|| {
        rows.into_iter()
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect()
    })
}

#[cfg(target_os = "linux")]
fn process_arguments(pid: u32) -> Option<Vec<String>> {
    let bytes = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args = bytes.strip_suffix(&[0])?;
    Some(
        args.split(|byte| *byte == 0)
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect(),
    )
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn process_arguments(_: u32) -> Option<Vec<String>> {
    None
}

#[cfg(windows)]
pub(super) fn terminal_host(env: &Env, expected: AgentParent) -> Option<Host> {
    use serde::Deserialize;
    use std::io::IsTerminal;
    use std::path::PathBuf;
    use windows_sys::Win32::System::Console::GetConsoleWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
    };

    #[derive(Deserialize)]
    struct Process {
        name: String,
        args: Option<String>,
        id: u32,
    }

    if !std::fs::File::open("CONIN$").is_ok_and(|file| file.is_terminal()) {
        return None;
    }
    let (classic_console, foreground_pid) = unsafe {
        let foreground = GetForegroundWindow();
        if foreground.is_null() {
            return None;
        }
        let console = GetConsoleWindow();
        let mut owner = 0;
        GetWindowThreadProcessId(foreground, &mut owner);
        (
            console == foreground && IsWindowVisible(console) != 0,
            owner,
        )
    };
    let root = PathBuf::from(env.non_empty("SystemRoot")?);
    let powershell = root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut child_env = env.clone();
    child_env.set("OAH_BRIDGE_CHECK_PID", std::process::id().to_string());
    let script = r#"
        $id = [uint32]$env:OAH_BRIDGE_CHECK_PID
        $ErrorActionPreference = 'Stop'
        $table = @{}
        Get-CimInstance Win32_Process -Property Name,ProcessId,ParentProcessId | ForEach-Object {
            $table[$_.ProcessId] = $_
        }
        $rows = @()
        for ($i=0; $i -lt 24 -and $id -ne 0; $i++) {
            $process = $table[$id]
            if (-not $process) { break }
            $command = if ($process.Name -in 'codex.exe','claude.exe','agy.exe') {
                (Get-CimInstance Win32_Process -Filter ("ProcessId=" + $id) -Property CommandLine).CommandLine
            } else {$null}
            $rows += @{name=$process.Name; args=$command; id=$id}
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
        [] if expected != AgentParent::Required => {}
        [agent] if expected != AgentParent::Absent => {
            let name = executable_name(&agent.name);
            if !agent_is_interactive(&name, &windows_arguments(agent.args.as_deref()?)?)
                || crate::bridge::profile::remote_startup(env, &name)
            {
                return None;
            }
        }
        _ => return None,
    }
    let host = classify_hosts(
        rows.iter()
            .map(|row| executable_name(&row.name))
            .collect::<Vec<_>>()
            .iter()
            .map(String::as_str)
            .chain(classic_console.then_some("terminal")),
    )?;
    let foreground_host = rows.iter().any(|row| {
        row.id == foreground_pid
            && matches!(
                executable_name(&row.name).as_str(),
                "windowsterminal"
                    | "wezterm-gui"
                    | "alacritty"
                    | "orca"
                    | "orca agents"
                    | "orca-ide"
            )
    });
    (classic_console || foreground_host).then_some(host)
}

#[cfg(windows)]
fn windows_arguments(command: &str) -> Option<Vec<String>> {
    use windows_sys::Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW};

    if command.trim().is_empty() {
        return None;
    }
    let wide: Vec<u16> = command.encode_utf16().chain([0]).collect();
    let mut count = 0;
    // The API allocates one contiguous array of null-terminated arguments.
    let args = unsafe { CommandLineToArgvW(wide.as_ptr(), &mut count) };
    if args.is_null() {
        return None;
    }
    let result = unsafe {
        let args = std::slice::from_raw_parts(args, count as usize);
        args.iter()
            .map(|arg| {
                let mut length = 0;
                while *arg.add(length) != 0 {
                    length += 1;
                }
                String::from_utf16_lossy(std::slice::from_raw_parts(*arg, length))
            })
            .collect()
    };
    unsafe {
        LocalFree(args.cast());
    }
    Some(result)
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

fn agent_is_interactive(name: &str, args: &[String]) -> bool {
    let Some((_, args)) = args.split_first() else {
        return false;
    };
    let mut args = args.iter().map(String::as_str).peekable();
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, _)) => (flag, true),
            None => (arg, false),
        };
        if flag.starts_with('-') {
            if excluded_option(name, flag) {
                return false;
            }
            if !inline {
                let has_plain_value = args.peek().is_some_and(|next| !next.starts_with('-'));
                if takes_argument(name, flag) {
                    if (!has_plain_value && name != "agy") || args.next().is_none() {
                        return false;
                    }
                } else if name == "claude" {
                    if optional_claude_value(flag) {
                        if has_plain_value {
                            args.next();
                        }
                    } else if args.peek().is_some_and(|next| next.starts_with('-'))
                        && !claude_switch(flag)
                    {
                        return false;
                    }
                }
            }
        } else if excluded_mode(name, arg) {
            return false;
        }
    }
    is_agent(name)
}

fn excluded_option(name: &str, flag: &str) -> bool {
    let option = if name == "agy" {
        flag.trim_start_matches('-')
    } else {
        flag.trim_start_matches("--")
    };
    if matches!(
        option,
        "print"
            | "non-interactive"
            | "headless"
            | "print-only"
            | "remote-control"
            | "remote-agent"
            | "rc"
    ) {
        return true;
    }
    match name {
        "codex" => matches!(option, "remote" | "cloud" | "remote-auth-token-env"),
        "claude" => {
            matches!(
                option,
                "cloud" | "environment" | "bg" | "background" | "teleport"
            ) || flag
                .strip_prefix('-')
                .is_some_and(|short| !short.starts_with('-') && short.contains('p'))
        }
        "agy" => {
            option == "prompt"
                || (flag.starts_with("-p")
                    && !matches!(flag, "-prompt-interactive" | "-project" | "-print-timeout"))
        }
        _ => false,
    }
}

fn optional_claude_value(flag: &str) -> bool {
    matches!(
        flag,
        "-d" | "--debug"
            | "-r"
            | "--resume"
            | "-w"
            | "--worktree"
            | "--from-pr"
            | "--prompt-suggestions"
    )
}

fn claude_switch(flag: &str) -> bool {
    matches!(
        flag,
        "-c" | "--continue"
            | "--fork-session"
            | "--bare"
            | "--verbose"
            | "--ide"
            | "--strict-mcp-config"
            | "--disable-slash-commands"
            | "--permission-mode-plan"
            | "--no-session-persistence"
            | "--dangerously-skip-permissions"
            | "--allow-dangerously-skip-permissions"
    )
}

fn excluded_mode(name: &str, arg: &str) -> bool {
    match name {
        "codex" => matches!(
            arg,
            "exec"
                | "e"
                | "review"
                | "app-server"
                | "exec-server"
                | "remote-control"
                | "mcp-server"
                | "cloud"
                | "apply"
        ),
        "claude" => matches!(
            arg,
            "remote-control"
                | "rc"
                | "setup-token"
                | "mcp"
                | "agents"
                | "attach"
                | "logs"
                | "respawn"
                | "ultrareview"
        ),
        "agy" => matches!(arg, "acp" | "remote-control" | "mic-serve" | "mcp"),
        _ => false,
    }
}

fn takes_argument(name: &str, flag: &str) -> bool {
    match name {
        "codex" => matches!(
            flag,
            "-c" | "-m"
                | "-p"
                | "-s"
                | "-a"
                | "-C"
                | "-i"
                | "--config"
                | "--image"
                | "--model"
                | "--profile"
                | "--sandbox"
                | "--ask-for-approval"
                | "--cd"
                | "--add-dir"
                | "--enable"
                | "--disable"
                | "--oss-provider"
                | "--local-provider"
                | "--service-tier"
        ),
        "agy" => matches!(
            flag.trim_start_matches('-'),
            "m" | "model"
                | "r"
                | "resume"
                | "conversation"
                | "i"
                | "prompt-interactive"
                | "mode"
                | "effort"
                | "settings"
                | "project"
                | "agent"
                | "add-dir"
                | "output-format"
                | "input-format"
                | "json-schema"
                | "log-file"
        ),
        "claude" => matches!(
            flag,
            "-m" | "-n"
                | "--model"
                | "--session-id"
                | "--name"
                | "--effort"
                | "--permission-mode"
                | "--settings"
                | "--agent"
                | "--append-system-prompt"
                | "--system-prompt"
                | "--mcp-config"
                | "--output-format"
                | "--input-format"
        ),
        _ => false,
    }
}

fn run(env: &Env, program: &Path, args: &[&str]) -> Option<String> {
    let output = crate::proc::run_args(
        env,
        program,
        args,
        Duration::from_secs(if cfg!(windows) { 8 } else { 3 }),
        512 * 1024,
    )
    .ok()?;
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
    }

    #[test]
    fn interactive_arguments_distinguish_prompts_from_agent_modes() {
        for (name, arguments, expected) in [
            ("codex", &["--model", "example", "exec"][..], false),
            ("codex", &["-i", "example.png", "exec"], false),
            ("codex", &["--image", "example.png", "review"], false),
            ("codex", &["--image", "review", "analyze this image"], true),
            ("codex", &["--remote=ws://127.0.0.1:9000"], false),
            ("codex", &["--cloud"], false),
            ("codex", &["--", "exec"], true),
            ("codex", &["resume", "--last"], true),
            ("codex", &["exec-server"], false),
            ("codex", &["--remote-control"], false),
            ("codex", &["--model", "example", "-p", "review"], true),
            ("codex", &["review this patch"], true),
            ("codex", &["explain exec"], true),
            ("claude", &["--print"], false),
            ("claude", &["-pPrompt"], false),
            ("claude", &["--remote-control=example"], false),
            ("claude", &["--resume", "-p", "example"], false),
            ("claude", &["-r", "--remote-control"], false),
            ("claude", &["--resume"], true),
            ("claude", &["-r"], true),
            ("claude", &["--resume", "mcp"], true),
            ("claude", &["--resume", "--", "-p"], true),
            ("claude", &["--model", "--print"], false),
            ("claude", &["--tools", "--", "-p", "example"], false),
            ("claude", &["--add-dir", "--", "--bg"], false),
            ("claude", &["--fallback-model", "-d", "ultrareview"], false),
            ("claude", &["--continue", "--", "-p"], true),
            ("claude", &["-cp", "example"], false),
            ("claude", &["-rp"], false),
            ("claude", &["-dp"], false),
            ("claude", &["--cloud"], false),
            ("claude", &["--bg"], false),
            ("claude", &["--background"], false),
            ("claude", &["--teleport"], false),
            ("claude", &["ultrareview"], false),
            ("claude", &["-n", "local project", "example"], true),
            ("agy", &["-p", "example"], false),
            ("agy", &["-p=example"], false),
            ("agy", &["--prompt=example"], false),
            ("agy", &["-print", "example"], false),
            ("agy", &["acp"], false),
            ("agy", &["--remote-agent"], false),
            ("agy", &["--prompt-interactive", "review this patch"], true),
        ] {
            let argv: Vec<_> = std::iter::once(name)
                .chain(arguments.iter().copied())
                .map(str::to_owned)
                .collect();
            assert_eq!(agent_is_interactive(name, &argv), expected, "{argv:?}");
        }
    }
}
