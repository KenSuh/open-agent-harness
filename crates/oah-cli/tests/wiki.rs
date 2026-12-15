use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, UNIX_EPOCH};

use oah_core::paths::Env;
use oah_core::wiki::Wiki;
use serde_json::Value;

struct Fixture {
    _fixture: tempfile::TempDir,
    root: PathBuf,
    state: PathBuf,
    env: Env,
}

impl Fixture {
    fn new() -> Self {
        let fixture = tempfile::tempdir().unwrap();
        let fixture_root = fixture.path().canonicalize().unwrap();
        let root = fixture_root.join("repo");
        fs::create_dir(&root).unwrap();
        let state = fixture_root.join("state");
        let mut env = Env::new(&root).unwrap();
        for name in ["PATH", "SYSTEMROOT", "WINDIR"] {
            if let Some(value) = std::env::var_os(name) {
                env.set(name, value);
            }
        }
        env.set("OAH_STATE_DIR", state.as_os_str());
        env.set("OAH_HOME", fixture_root.join("home").into_os_string());
        env.set("HOME", fixture_root.as_os_str());
        env.set("USERPROFILE", fixture_root.as_os_str());
        env.set("GIT_CONFIG_NOSYSTEM", "1");
        env.set(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
        let status = Command::new("git")
            .current_dir(&root)
            .env_clear()
            .envs(env.vars())
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(status.success());
        Self {
            _fixture: fixture,
            root,
            state,
            env,
        }
    }

    fn write(&self, path: impl AsRef<Path>, data: impl AsRef<[u8]>) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_oah"))
            .current_dir(&self.root)
            .env_clear()
            .envs(self.env.vars())
            .env("OPEN_AGENT_HARNESS_PYTHON", "invalid-python-path")
            .args(args)
            .output()
            .unwrap()
    }
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn implemented_actions_and_help_bypass_source_compat() {
    let f = Fixture::new();
    let help = f.cli(&["wiki", "--help"]);
    assert!(help.status.success() && text(&help.stdout).contains("<wiki command>"));
    assert!(!f.state.exists());
    f.write("docs/wiki/index.md", "# Heading\n   [[uncertain]]\n");
    let lint = f.cli(&["wiki", "lint", "--json"]);
    assert!(lint.status.success(), "{}", text(&lint.stderr));
    let report: Value = serde_json::from_slice(&lint.stdout).unwrap();
    assert_eq!(report["warnings"][0]["kind"], "uncertain_link");
    assert_eq!(report["counts"]["broken_links"], 0);
    let state = f.state.join("wiki");
    assert!(!state.join("hygiene.json").exists());
    assert!(!state.join("index-candidates.json").exists());
    let indexed = f.cli(&["wiki", "lint", "--index"]);
    assert_eq!(indexed.status.code(), Some(1), "{}", text(&indexed.stderr));
    assert!(text(&indexed.stdout).contains("index.md:1: banner"));
    assert!(state.join("index-candidates.json").is_file());
    let hygiene = f.cli(&["wiki", "hygiene"]);
    assert!(hygiene.status.success(), "{}", text(&hygiene.stderr));
    assert!(state.join("hygiene.json").is_file());
    for action in ["new", "maintain"] {
        let result = f.cli(&["wiki", action]);
        assert_eq!(result.status.code(), Some(69), "{action}");
        assert!(
            text(&result.stderr).contains("OAH_SOURCE_PYTHON_INVALID"),
            "{action}"
        );
    }
}

#[test]
fn log_rollover_and_recovery_dispatch_without_python() {
    let f = Fixture::new();
    let log = "docs/wiki/log.md";
    let original =
        "# Log\r\n\r\n<!-- OAH:LOG_INSERT_BELOW -->\r\n\r\n## 2020-01-01 Older\r\n\r\nBody\r\n";
    f.write(log, original);
    f.write(
        ".oah/config.toml",
        "[wiki]\nrollover_trigger_bytes=1\nrollover_target_bytes=30\n",
    );
    let result = f.cli(&[
        "wiki",
        "log",
        "Newest",
        "--date",
        "2020-W02-1",
        "--body",
        "A\nB",
    ]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert!(text(&result.stdout).contains("OAH_WIKI_LOGGED 2020-01-06 Newest"));
    let updated = fs::read(f.root.join(log)).unwrap();
    assert!(
        text(&updated).contains("## 2020-01-06 Newest\r\n\r\nA\r\nB\r\n\r\n## 2020-01-01 Older")
    );

    let planned = f.cli(&["wiki", "rollover"]);
    assert!(planned.status.success(), "{}", text(&planned.stderr));
    assert!(
        text(&planned.stdout)
            .contains("OAH_WIKI_ROLLOVER_PLAN archive=log_archive_01.md moved=1 kept=1")
    );
    let refused = f.cli(&["wiki", "rollover", "--apply"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(text(&refused.stderr).contains("OAH_WIKI_LEASE_REQUIRED"));
    let recovered = f.cli(&["wiki", "recover", "--resolved"]);
    assert!(recovered.status.success(), "{}", text(&recovered.stderr));
    assert!(text(&recovered.stdout).contains("OAH_WIKI_RECOVER_NOTHING"));
    assert_eq!(fs::read(f.root.join(log)).unwrap(), updated);
    assert!(!f.root.join("docs/wiki/log_archive_01.md").exists());
    assert_eq!(fs::read_dir(f.state.join("wiki")).unwrap().count(), 1);
}

#[test]
fn finish_scan_reads_baseline_and_never_publishes_lint_state() {
    let f = Fixture::new();
    f.write("docs/wiki/index.md", "# Heading\n");
    f.write("docs/wiki/log.md", "");
    let wiki = Wiki::open(&f.env).unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let scan = wiki.scan_for_finish(now).unwrap();
    assert_eq!(scan.lint, "OAH_WIKI_LINT_CLEAN notes=0");
    assert!(scan.hygiene.contains("banners=1(n/a)"));
    let state = f.state.join("wiki");
    assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
    assert!(state.join(".lock").is_file());

    wiki.hygiene().unwrap();
    wiki.lint(true).unwrap();
    let baseline = state.join("hygiene.json");
    let candidates = state.join("index-candidates.json");
    let before = (fs::read(&baseline).unwrap(), fs::read(&candidates).unwrap());
    f.write("docs/wiki/index.md", "[[gone]]\n");
    let scan = wiki.scan_for_finish(now + Duration::from_secs(60)).unwrap();
    assert_eq!(scan.lint, "OAH_WIKI_LINT problems=1 broken_links=1");
    assert!(scan.hygiene.contains("broken_links=1(+1)"));
    assert!(scan.hygiene.contains("banners=0(-1)"));

    fs::write(state.join("rollover-journal.json"), b"{}\n").unwrap();
    let error = wiki.scan_for_finish(now).err().unwrap();
    assert_eq!(error.exit_code(), 69);
    assert!(error.to_string().contains("OAH_WIKI_RECOVERY_PENDING"));
    assert_eq!(
        before,
        (fs::read(baseline).unwrap(), fs::read(candidates).unwrap())
    );
}

#[cfg(unix)]
#[test]
fn outside_note_and_state_aliases_refuse_before_publication() {
    use std::os::unix::fs::symlink;

    let f = Fixture::new();
    f.write("docs/wiki/index.md", "");
    let outside = f.root.parent().unwrap().join("outside.md");
    fs::write(&outside, b"[[outside]]\n").unwrap();
    let alias = f.root.join("docs/wiki/alias.md");
    symlink(&outside, &alias).unwrap();
    let result = f.cli(&["wiki", "hygiene"]);
    assert_eq!(result.status.code(), Some(69));
    assert!(text(&result.stderr).contains("wiki page resolves outside this repository"));
    assert!(!f.state.join("wiki/hygiene.json").exists());
    fs::remove_file(alias).unwrap();

    let baseline = f.state.join("wiki/hygiene.json");
    symlink(&outside, &baseline).unwrap();
    let result = f.cli(&["wiki", "hygiene"]);
    assert_eq!(result.status.code(), Some(69));
    assert!(text(&result.stderr).contains("expected a regular wiki state file"));
    assert!(fs::symlink_metadata(baseline).unwrap().is_symlink());

    let redirected = f.root.parent().unwrap().join("redirected state");
    fs::create_dir(&redirected).unwrap();
    symlink(f.root.join("docs/wiki"), redirected.join("wiki")).unwrap();
    let mut env = f.env.clone();
    env.set("OAH_STATE_DIR", redirected.into_os_string());
    let error = Wiki::open(&env).unwrap().hygiene().unwrap_err();
    assert!(error.to_string().contains("wiki state is inside the wiki"));
    assert_eq!(fs::read_dir(f.root.join("docs/wiki")).unwrap().count(), 1);
    assert_eq!(fs::read(outside).unwrap(), b"[[outside]]\n");
}
