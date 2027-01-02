use std::fs;
use std::path::Path;
use std::process::{Command, Output};

struct Fixture {
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            temp: tempfile::tempdir().unwrap(),
        };
        fs::create_dir(fixture.temp.path().join("home")).unwrap();
        fixture.git(&["init", "-q", "--template="]);
        fixture
    }

    fn command(&self, program: &str) -> Command {
        let home = self.temp.path().join("home");
        let mut command = Command::new(program);
        command.env_clear();
        for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("XDG_CONFIG_HOME", &home)
            .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(self.temp.path());
        command
    }

    fn git(&self, args: &[&str]) {
        let output = self.command("git").args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_oah"))
            .current_dir(cwd)
            .args(args)
            .env(
                "OPEN_AGENT_HARNESS_PYTHON",
                self.temp.path().join("missing-python"),
            )
            .output()
            .unwrap()
    }
}

fn text(output: &[u8]) -> &str {
    std::str::from_utf8(output).unwrap()
}

#[test]
fn hooks_status_classifies_local_shared_and_git_hooks_without_writes() {
    let fixture = Fixture::new();
    let repo = fixture.temp.path();
    let settings_dir = repo.join(".claude");
    fs::create_dir(&settings_dir).unwrap();
    let local = settings_dir.join("settings.local.json");
    let shared = settings_dir.join("settings.json");
    let local_bytes =
        br#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"oah hook stop"}]}]}}"#;
    let shared_bytes = br#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"oah hook session-start"}]}]}}"#;
    fs::write(&local, local_bytes).unwrap();
    fs::write(&shared, shared_bytes).unwrap();
    let default_hooks = repo.join(".git/hooks");
    fs::create_dir(&default_hooks).unwrap();
    fs::write(default_hooks.join("pre-push"), b"foreign hook\n").unwrap();
    let custom_hooks = repo.join("custom hooks");
    fs::create_dir(&custom_hooks).unwrap();
    fs::write(custom_hooks.join("pre-commit"), b"foreign custom hook\n").unwrap();
    fixture.git(&["config", "core.hooksPath", "custom hooks"]);
    let nested = repo.join("nested");
    fs::create_dir(&nested).unwrap();

    let out = fixture.run(&nested, &["hooks", "status"]);
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty());
    assert_eq!(
        text(&out.stdout).lines().collect::<Vec<_>>(),
        [
            "stop           installed .claude/settings.local.json",
            "session-start  absent    .claude/settings.local.json",
            "impact-hint    absent    .claude/settings.local.json",
            "pre-commit     foreign   custom hooks/pre-commit",
            "post-commit    absent    custom hooks/post-commit",
            "post-merge     absent    custom hooks/post-merge",
            "pre-push       absent    custom hooks/pre-push",
            "usage-track    absent    .claude/settings.local.json",
        ]
    );
    let out = fixture.run(&nested, &["hooks", "status", "--shared"]);
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty());
    assert_eq!(
        text(&out.stdout).lines().take(3).collect::<Vec<_>>(),
        [
            "stop           absent    .claude/settings.json",
            "session-start  installed .claude/settings.json",
            "impact-hint    absent    .claude/settings.json",
        ]
    );
    assert_eq!(fs::read(local).unwrap(), local_bytes);
    assert_eq!(fs::read(shared).unwrap(), shared_bytes);
    assert_eq!(
        fs::read(default_hooks.join("pre-push")).unwrap(),
        b"foreign hook\n"
    );
    assert_eq!(
        fs::read(custom_hooks.join("pre-commit")).unwrap(),
        b"foreign custom hook\n"
    );

    let pre_commit = fixture.run(repo, &["hook", "pre-commit", "--help"]);
    assert!(pre_commit.status.success(), "{pre_commit:?}");
    assert!(pre_commit.stdout.is_empty() && pre_commit.stderr.is_empty());

    let installed = fixture.run(repo, &["hooks", "install", "pre-push"]);
    assert!(installed.status.success(), "{installed:?}");
    let installed_hook = custom_hooks.join("pre-push");
    assert!(text(&fs::read(&installed_hook).unwrap()).contains("exec oah hook pre-push \"$@\""));
    let status = fixture.run(repo, &["hooks", "status"]);
    assert!(status.status.success(), "{status:?}");
    assert!(text(&status.stdout).contains("pre-push       installed custom hooks/pre-push"));
    let removed = fixture.run(repo, &["hooks", "uninstall", "pre-push"]);
    assert!(removed.status.success(), "{removed:?}");
    assert!(!installed_hook.exists());
    assert_eq!(
        fs::read(default_hooks.join("pre-push")).unwrap(),
        b"foreign hook\n"
    );

    let hook_help = fixture.run(repo, &["hook", "--help"]);
    assert!(hook_help.status.success(), "{hook_help:?}");
    assert!(hook_help.stderr.is_empty());
    assert_eq!(
        text(&hook_help.stdout).lines().next(),
        Some("usage: oah hook [-h] name ...")
    );
}

#[test]
fn hooks_status_refuses_malformed_settings_and_help_is_registered() {
    let fixture = Fixture::new();
    let repo = fixture.temp.path();
    let dir = repo.join(".claude");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("settings.local.json");
    fs::write(&file, b"{broken").unwrap();

    let bad = fixture.run(repo, &["hooks", "status"]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(bad.stdout.is_empty());
    assert!(text(&bad.stderr).starts_with("OAH_HOOKS_SETTINGS_INVALID:"));
    assert!(text(&bad.stderr).contains(
        "is not valid JSON (Expecting property name enclosed in double quotes: line 1 column 2 (char 1)); fix it, then retry. oah left it untouched"
    ));
    assert_eq!(fs::read(&file).unwrap(), b"{broken");

    for (direct, alias, usage) in [
        (
            &["hooks", "--help"][..],
            &["help", "hooks"][..],
            "usage: oah hooks [-h] <action> ...",
        ),
        (
            &["hooks", "status", "--help"][..],
            &["help", "hooks", "status"][..],
            "usage: oah hooks status [-h] [--shared]",
        ),
        (
            &["hooks", "install", "--help"][..],
            &["help", "hooks", "install"][..],
            "usage: oah hooks install [-h] [--dry-run] [--shared] [--force] kind [kind ...]",
        ),
        (
            &["hooks", "uninstall", "--help"][..],
            &["help", "hooks", "uninstall"][..],
            "usage: oah hooks uninstall [-h] [--dry-run] [--shared] kind [kind ...]",
        ),
    ] {
        let help = fixture.run(repo, direct);
        let alternate = fixture.run(repo, alias);
        assert!(help.status.success(), "{help:?}");
        assert!(help.stderr.is_empty());
        assert_eq!(text(&help.stdout).lines().next(), Some(usage));
        assert_eq!(alternate.status, help.status);
        assert_eq!(alternate.stderr, help.stderr);
        assert_eq!(alternate.stdout, help.stdout);
        if cfg!(windows) {
            assert!(!text(&help.stdout).replace("\r\n", "").contains('\n'));
        }
    }
}

#[test]
fn usage_track_hook_installs_post_tool_use_matcher_and_records_skill_usage() {
    use std::io::Write;
    use std::process::Stdio;

    let fixture = Fixture::new();
    let repo = fixture.temp.path();
    let home = repo.join("home");
    let oah_home = home.join(".oah");
    let skill_dir = home.join(".claude/skills/demo-skill");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: demo\n---\n",
    )
    .unwrap();

    let installed = fixture.run(repo, &["hooks", "install", "usage-track"]);
    assert!(installed.status.success(), "{installed:?}");
    let settings_text = fs::read_to_string(repo.join(".claude/settings.local.json")).unwrap();
    assert!(settings_text.contains("\"PostToolUse\""));
    assert!(settings_text.contains("\"matcher\": \"Read|Skill|mcp__.*\""));
    assert!(settings_text.contains("\"command\": \"oah hook usage-track\""));

    let payload = serde_json::json!({
        "tool_name": "Read",
        "tool_input": { "file_path": skill_dir.join("SKILL.md") },
        "cwd": repo,
    })
    .to_string();

    let mut child = fixture
        .command(env!("CARGO_BIN_EXE_oah"))
        .current_dir(repo)
        .env("OAH_HOME", &oah_home)
        .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
        .args(["hook", "usage-track"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");

    let meta_path = oah_home.join("skill-plugin-meta.json");
    let meta_text = fs::read_to_string(&meta_path).expect("skill-plugin-meta.json created");
    assert!(meta_text.contains("\"count\": 1"), "meta: {meta_text}");
}
