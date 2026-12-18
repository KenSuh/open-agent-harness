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
            for name in ["SystemRoot", "windir", "ComSpec", "PATHEXT", "TEMP", "TMP", "PATH"] {
                if let Some(value) = std::env::var_os(name) {
                    cmd.env(name, value);
                }
            }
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
    assert!(stdout.contains("MCP servers (`oah mcp serve`):"), "{stdout}");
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
    assert_eq!(fs::read_to_string(&claude_off).unwrap(), r#"{"theme":"dark"}"#);
    assert_eq!(fs::read_to_string(&codex_off).unwrap(), "model = \"gpt-5.4\"\n");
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
    fs::write(f_bad.home.join(".codex/config.toml"), "model = \"gpt-5.4\"\n").unwrap();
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
