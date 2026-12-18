use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use tempfile::tempdir;

const ALL_WITHOUT_FLAGS: [&str; 10] = [
    "--without-agents",
    "--without-hooks",
    "--without-unlazy",
    "--without-graph",
    "--without-ci",
    "--without-orca",
    "--without-aside",
    "--without-jev",
    "--without-skill-updates",
    "--without-tool-updates",
];

fn oah_bin() -> &'static str {
    env!("CARGO_BIN_EXE_oah")
}

struct Fixture {
    _dir: tempfile::TempDir,
    project: PathBuf,
    home: PathBuf,
    #[allow(dead_code)]
    profile: PathBuf,
    tools: PathBuf,
    oah_home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let project = base.join("project");
        let home = base.join("home");
        let profile = base.join("profile");
        let tools = base.join("tools");
        let oah_home = home.join(".oah");

        fs::create_dir_all(project.join(".git/objects")).unwrap();
        fs::create_dir_all(project.join(".git/refs/heads")).unwrap();
        fs::write(project.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::create_dir_all(home.join(".cursor")).unwrap();
        fs::create_dir_all(home.join(".gemini/config")).unwrap();
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(&tools).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            for name in [
                "uv", "node", "claude", "codex", "graphify", "gh", "gitleaks", "jq", "rg",
            ] {
                symlink("/usr/bin/true", tools.join(name)).unwrap();
            }
            // Put maintained oah CLI copy in OAH_HOME/bin/oah so executable resolution finds it.
            fs::create_dir_all(oah_home.join("bin")).unwrap();
            symlink(oah_bin(), oah_home.join("bin/oah")).unwrap();
        }
        #[cfg(windows)]
        {
            for name in [
                "uv", "node", "claude", "codex", "graphify", "gh", "gitleaks", "jq", "rg",
            ] {
                fs::write(
                    tools.join(format!("{name}.cmd")),
                    "@echo off\r\nexit /b 0\r\n",
                )
                .unwrap();
            }
            fs::create_dir_all(oah_home.join("bin")).unwrap();
            fs::copy(oah_bin(), oah_home.join("bin/oah.exe")).unwrap();
        }

        Self {
            _dir: dir,
            project,
            home,
            profile,
            tools,
            oah_home,
        }
    }

    fn cmd(&self, extra_env: &[(&str, &Path)]) -> Command {
        let mut cmd = Command::new(oah_bin());
        cmd.current_dir(&self.project)
            .stdin(Stdio::null())
            .env_clear()
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("OAH_HOME", &self.oah_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("LANG", "en_US.UTF-8");

        #[cfg(unix)]
        {
            let path = format!("{}:/usr/bin:/bin", self.tools.display());
            cmd.env("PATH", path);
        }
        #[cfg(windows)]
        {
            for name in ["SystemRoot", "windir", "ComSpec", "PATHEXT", "TEMP", "TMP"] {
                if let Some(value) = std::env::var_os(name) {
                    cmd.env(name, value);
                }
            }
            let existing_path = std::env::var_os("PATH").unwrap_or_default();
            let mut path = std::ffi::OsString::from(&self.tools);
            if !existing_path.is_empty() {
                path.push(";");
                path.push(existing_path);
            }
            cmd.env("PATH", path);
        }
        for (key, value) in extra_env {
            cmd.env(key, value);
        }
        cmd
    }
}

#[test]
fn init_dry_run_previews_mcp_targets_respects_no_mcp_and_writes_nothing() {
    let f = Fixture::new();
    let claude = f.home.join(".claude.json");
    let codex = f.home.join(".codex/config.toml");
    fs::write(&claude, r#"{"theme":"dark"}"#).unwrap();
    fs::write(&codex, "model = \"gpt-5.4\"\n").unwrap();
    let claude_before = fs::read(&claude).unwrap();
    let codex_before = fs::read(&codex).unwrap();

    let out = f
        .cmd(&[])
        .arg("init")
        .args(ALL_WITHOUT_FLAGS)
        .arg("--dry-run")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("MCP servers (`oah mcp serve`):"),
        "{stdout}"
    );
    assert!(stdout.contains("Claude Code"), "{stdout}");
    assert!(stdout.contains("Codex"), "{stdout}");
    assert!(stdout.contains("Cursor"), "{stdout}");
    assert!(
        stdout.contains("automated tool updates never change MCP servers"),
        "{stdout}"
    );
    assert_eq!(fs::read(&claude).unwrap(), claude_before);
    assert_eq!(fs::read(&codex).unwrap(), codex_before);
    assert!(!f.home.join(".cursor/mcp.json").exists());

    // --no-mcp suppresses the MCP preview section completely.
    let out_no_mcp = f
        .cmd(&[])
        .arg("init")
        .args(ALL_WITHOUT_FLAGS)
        .args(["--dry-run", "--no-mcp"])
        .output()
        .unwrap();
    assert!(out_no_mcp.status.success());
    let stdout_no_mcp = String::from_utf8_lossy(&out_no_mcp.stdout);
    assert!(
        !stdout_no_mcp.contains("MCP servers (`oah mcp serve`):"),
        "{stdout_no_mcp}"
    );
}

#[test]
fn init_fallback_never_reports_unrecognized_subcommand() {
    let f = Fixture::new();

    for extra in [&[][..], &["--no-mcp"][..]] {
        let out = f.cmd(&[]).arg("init").args(extra).output().unwrap();
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("unrecognized subcommand"),
            "fallback must not fall through to clap: {stderr}"
        );
        assert!(
            stderr.contains("OAH_INIT_ANSWERS_REQUIRED") || stderr.contains("OAH_INIT_UNSUPPORTED"),
            "expected explicit init refusal, got: {stderr}"
        );
    }

    // Companion setup requested -> explicit unsupported diagnostic, not unrecognized subcommand.
    let mut companion_flags: Vec<&str> = ALL_WITHOUT_FLAGS
        .iter()
        .copied()
        .filter(|flag| *flag != "--without-orca")
        .collect();
    companion_flags.push("--with-orca");
    let out = f
        .cmd(&[])
        .arg("init")
        .args(&companion_flags)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("unrecognized subcommand"),
        "fallback must not fall through to clap: {stderr}"
    );
    assert!(
        stderr.contains("OAH_INIT_UNSUPPORTED"),
        "expected OAH_INIT_UNSUPPORTED, got: {stderr}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn init_apply_preserves_0600_honors_overrides_no_mcp_and_reports_partial_failure() {
    use std::os::unix::fs::PermissionsExt;

    // 1. Apply with --no-mcp leaves 0600 configs untouched and creates no Cursor file.
    let f_off = Fixture::new();
    let claude_off = f_off.home.join(".claude.json");
    let codex_off = f_off.home.join(".codex/config.toml");
    fs::write(&claude_off, r#"{"theme":"dark"}"#).unwrap();
    fs::write(&codex_off, "model = \"gpt-5.4\"\n").unwrap();
    fs::set_permissions(&claude_off, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&codex_off, fs::Permissions::from_mode(0o600)).unwrap();
    let out_off = f_off
        .cmd(&[])
        .arg("init")
        .args(ALL_WITHOUT_FLAGS)
        .arg("--no-mcp")
        .output()
        .unwrap();
    assert!(
        out_off.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_off.stderr)
    );
    assert_eq!(
        fs::read_to_string(&claude_off).unwrap(),
        r#"{"theme":"dark"}"#
    );
    assert_eq!(
        fs::read_to_string(&codex_off).unwrap(),
        "model = \"gpt-5.4\"\n"
    );
    assert_eq!(
        fs::metadata(&claude_off).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!f_off.home.join(".cursor/mcp.json").exists());

    // 2. Apply with profile overrides writes to overrides, preserves 0600, and creates private 0600 new files.
    let f_on = Fixture::new();
    let claude_default = f_on.home.join(".claude.json");
    let codex_default = f_on.home.join(".codex/config.toml");
    fs::write(&claude_default, r#"{"default":true}"#).unwrap();
    fs::write(&codex_default, "default = true\n").unwrap();
    let claude_override = f_on.profile.join(".claude.json");
    let codex_override = f_on.profile.join("config.toml");
    fs::write(&claude_override, r#"{"profile":"claude"}"#).unwrap();
    fs::write(&codex_override, "profile = \"codex\"\n").unwrap();
    fs::set_permissions(&claude_override, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&codex_override, fs::Permissions::from_mode(0o600)).unwrap();

    let out_on = f_on
        .cmd(&[
            ("CLAUDE_CONFIG_DIR", &f_on.profile),
            ("CODEX_HOME", &f_on.profile),
        ])
        .arg("init")
        .args(ALL_WITHOUT_FLAGS)
        .output()
        .unwrap();
    assert!(
        out_on.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_on.stdout),
        String::from_utf8_lossy(&out_on.stderr)
    );
    assert_eq!(
        fs::read_to_string(&claude_default).unwrap(),
        r#"{"default":true}"#
    );
    assert_eq!(
        fs::read_to_string(&codex_default).unwrap(),
        "default = true\n"
    );
    assert_eq!(
        fs::metadata(&claude_override).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&codex_override).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(f_on.home.join(".cursor/mcp.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let claude_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&claude_override).unwrap()).unwrap();
    assert_eq!(
        claude_json["mcpServers"]["oah"]["command"].as_str(),
        Some(f_on.oah_home.join("bin/oah").to_str().unwrap())
    );

    // 3. Partial failure (whitespace-only Claude JSON) leaves Claude untouched, updates Codex & Cursor,
    //    and exits 1 with OAH_INIT_INCOMPLETE pending=mcp.
    let f_bad = Fixture::new();
    let bad_claude = f_bad.home.join(".claude.json");
    fs::write(&bad_claude, "  \n").unwrap();
    fs::write(
        f_bad.home.join(".codex/config.toml"),
        "model = \"gpt-5.4\"\n",
    )
    .unwrap();
    let out_bad = f_bad
        .cmd(&[])
        .arg("init")
        .args(ALL_WITHOUT_FLAGS)
        .output()
        .unwrap();
    assert_eq!(out_bad.status.code(), Some(1));
    let stdout_bad = String::from_utf8_lossy(&out_bad.stdout);
    assert!(stdout_bad.contains("OAH_INIT_INCOMPLETE"), "{stdout_bad}");
    assert!(stdout_bad.contains("pending=mcp"), "{stdout_bad}");
    assert_eq!(fs::read_to_string(&bad_claude).unwrap(), "  \n");
    assert!(f_bad.home.join(".cursor/mcp.json").is_file());
    assert!(
        fs::read_to_string(f_bad.home.join(".codex/config.toml"))
            .unwrap()
            .contains("mcp_servers")
    );
}

#[test]
fn init_dry_run_flags_unsupported_with_orca_without_advertising_mcp_writes() {
    let f = Fixture::new();
    let mut flags: Vec<&str> = ALL_WITHOUT_FLAGS
        .iter()
        .copied()
        .filter(|flag| *flag != "--without-orca")
        .collect();
    flags.push("--with-orca");
    flags.push("--dry-run");

    let out = f.cmd(&[]).arg("init").args(&flags).output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("OAH_INIT_UNSUPPORTED"), "{stdout}");
    assert!(stdout.contains("supported=false"), "{stdout}");
    assert!(
        !stdout.contains("MCP servers (`oah mcp serve`):"),
        "unsupported dry-run must not advertise MCP writes: {stdout}"
    );
    assert!(
        !stdout.contains("Run oah init without --dry-run"),
        "unsupported dry-run must not invite applying without --dry-run: {stdout}"
    );
    assert!(!f.home.join(".cursor/mcp.json").exists());
}

#[test]
fn init_redacts_trailing_slash_home_in_preview_and_apply() {
    let f = Fixture::new();
    let claude = f.home.join(".claude.json");
    fs::write(&claude, r#"{"theme":"dark"}"#).unwrap();
    let trailing_home = PathBuf::from(format!("{}{}", f.home.display(), std::path::MAIN_SEPARATOR));
    let raw_home = f.home.display().to_string();

    let out_preview = f
        .cmd(&[("HOME", &trailing_home), ("USERPROFILE", &trailing_home)])
        .arg("init")
        .args(ALL_WITHOUT_FLAGS)
        .arg("--dry-run")
        .output()
        .unwrap();
    assert!(
        out_preview.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_preview.stderr)
    );
    let preview_stdout = String::from_utf8_lossy(&out_preview.stdout);
    let mcp_preview_lines: Vec<&str> = preview_stdout
        .lines()
        .filter(|line| line.contains("Claude Code") || line.contains("Cursor"))
        .collect();
    assert!(!mcp_preview_lines.is_empty(), "{preview_stdout}");
    for line in &mcp_preview_lines {
        assert!(
            !line.contains(&raw_home),
            "preview MCP line leaked raw trailing-slash HOME: {line}"
        );
        assert!(line.contains('~'), "expected `~` redacted path in: {line}");
    }

    #[cfg(target_os = "macos")]
    {
        let out_apply = f
            .cmd(&[("HOME", &trailing_home), ("USERPROFILE", &trailing_home)])
            .arg("init")
            .args(ALL_WITHOUT_FLAGS)
            .output()
            .unwrap();
        assert!(
            out_apply.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out_apply.stdout),
            String::from_utf8_lossy(&out_apply.stderr)
        );
        let apply_stdout = String::from_utf8_lossy(&out_apply.stdout);
        let mcp_apply_lines: Vec<&str> = apply_stdout
            .lines()
            .filter(|line| line.contains("Claude Code") || line.contains("Cursor"))
            .collect();
        assert!(!mcp_apply_lines.is_empty(), "{apply_stdout}");
        for line in &mcp_apply_lines {
            assert!(
                !line.contains(&raw_home),
                "apply MCP line leaked raw trailing-slash HOME: {line}"
            );
            assert!(line.contains('~'), "expected `~` redacted path in: {line}");
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn init_interactive_confirmation_never_writes_unpreviewed_target_that_appears_during_prompt() {
    use std::ffi::{c_char, c_int, c_void};
    use std::io::{Read, Write};
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::time::{Duration, Instant};

    unsafe extern "C" {
        fn openpty(
            amaster: *mut c_int,
            aslave: *mut c_int,
            name: *mut c_char,
            termp: *const c_void,
            winp: *const c_void,
        ) -> c_int;
        fn dup(fd: c_int) -> c_int;
        fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    }
    const F_GETFL: c_int = 3;
    const F_SETFL: c_int = 4;
    const O_NONBLOCK: c_int = 0x0004;

    fn run_interactive_case(reply: &[u8]) -> (Fixture, i32, String, String) {
        let f = Fixture::new();
        // Start with ONLY Cursor detected (remove .codex and .gemini/config).
        fs::remove_dir_all(f.home.join(".codex")).unwrap();
        fs::remove_dir_all(f.home.join(".gemini")).unwrap();

        let (mut master_raw, mut slave_raw) = (-1, -1);
        assert_eq!(
            unsafe {
                openpty(
                    &mut master_raw,
                    &mut slave_raw,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                )
            },
            0,
            "openpty failed"
        );
        let master_fd = unsafe { OwnedFd::from_raw_fd(master_raw) };
        let slave_in = unsafe { OwnedFd::from_raw_fd(slave_raw) };
        let slave_out_raw = unsafe { dup(slave_raw) };
        assert!(slave_out_raw >= 0);
        let slave_out = unsafe { OwnedFd::from_raw_fd(slave_out_raw) };
        let slave_err_raw = unsafe { dup(slave_raw) };
        assert!(slave_err_raw >= 0);
        let slave_err = unsafe { OwnedFd::from_raw_fd(slave_err_raw) };

        let flags = unsafe { fcntl(master_raw, F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(unsafe { fcntl(master_raw, F_SETFL, flags | O_NONBLOCK) }, 0);

        let mut master = fs::File::from(master_fd);
        let mut cmd = f.cmd(&[]);
        cmd.arg("init")
            .args(ALL_WITHOUT_FLAGS)
            .stdin(Stdio::from(slave_in))
            .stdout(Stdio::from(slave_out))
            .stderr(Stdio::from(slave_err));
        let mut child = cmd.spawn().unwrap();

        let mut captured = String::new();
        let mut buf = [0u8; 4096];
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut prompt_seen = false;
        while Instant::now() < deadline {
            match master.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    captured.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if captured.contains("Apply this plan? [Y/n] ") {
                        prompt_seen = true;
                        break;
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
        assert!(prompt_seen, "never saw confirmation prompt:\n{captured}");
        assert!(captured.contains("Cursor"), "{captured}");
        assert!(
            !captured.contains("Claude Code"),
            "Claude Code must not be in the previewed plan:\n{captured}"
        );

        // Claude profile becomes available WHILE waiting for confirmation!
        let claude_path = f.home.join(".claude.json");
        let claude_orig = String::from(r#"{"theme":"dark"}"#);
        fs::write(&claude_path, &claude_orig).unwrap();

        // Answer the confirmation prompt.
        master.write_all(reply).unwrap();
        master.flush().unwrap();

        let status = loop {
            match master.read(&mut buf) {
                Ok(n) if n > 0 => {
                    captured.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
                _ => {}
            }
            if let Some(status) = child.try_wait().unwrap() {
                // Drain any remaining output.
                for _ in 0..10 {
                    match master.read(&mut buf) {
                        Ok(n) if n > 0 => {
                            captured.push_str(&String::from_utf8_lossy(&buf[..n]));
                        }
                        _ => break,
                    }
                }
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for interactive oah init:\n{captured}"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        drop(master);
        (f, status.code().unwrap_or(-1), captured, claude_orig)
    }

    // 1. Accepting writes ONLY the previewed Cursor target, leaves newly appeared Claude untouched,
    //    and reports incomplete pending=mcp (exit 1).
    let (f_yes, code_yes, out_yes, claude_orig) = run_interactive_case(b"y\n");
    assert_eq!(
        code_yes, 1,
        "expected exit 1 for pending unpreviewed target:\n{out_yes}"
    );
    assert!(f_yes.home.join(".cursor/mcp.json").is_file(), "{out_yes}");
    assert_eq!(
        fs::read_to_string(f_yes.home.join(".claude.json")).unwrap(),
        claude_orig,
        "unpreviewed Claude config must not be written after confirmation"
    );
    assert!(out_yes.contains("OAH_INIT_INCOMPLETE"), "{out_yes}");
    assert!(out_yes.contains("pending=mcp"), "{out_yes}");

    // 2. Declining writes NEITHER Cursor nor Claude and exits 1 with OAH_INIT_DECLINED.
    let (f_no, code_no, out_no, claude_orig_no) = run_interactive_case(b"n\n");
    assert_eq!(code_no, 1, "{out_no}");
    assert!(!f_no.home.join(".cursor/mcp.json").exists(), "{out_no}");
    assert_eq!(
        fs::read_to_string(f_no.home.join(".claude.json")).unwrap(),
        claude_orig_no
    );
    assert!(out_no.contains("OAH_INIT_DECLINED"), "{out_no}");
}
