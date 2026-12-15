use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, UNIX_EPOCH};

use oah_core::paths::Env;
use oah_core::wiki::{
    MaintenanceStep, Wiki, maintenance_output_paths, parse_date, verify_maintenance,
};
use serde_json::{Value, json};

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
    let result = f.cli(&["wiki", "new"]);
    assert_eq!(result.status.code(), Some(2));
    assert!(text(&result.stderr).contains("the following arguments are required: title"));
    let created = f.cli(&["wiki", "new", "example", "--source=fixture"]);
    assert!(created.status.success(), "{}", text(&created.stderr));
    assert!(text(&created.stdout).contains("OAH_WIKI_NOTE_CREATED docs/wiki/example.md"));
    assert!(f.root.join("docs/wiki/example.md").is_file());
    let maintain = f.cli(&["wiki", "maintain"]);
    assert_eq!(maintain.status.code(), Some(2));
    assert!(text(&maintain.stderr).contains("the following arguments are required: --task"));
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

#[test]
fn maintenance_check_reports_missing_stale_and_malformed_records_without_writing() {
    let f = Fixture::new();
    let folder = "notes/Team Wiki";
    let log = format!("{folder}/log.md");
    let index = format!("{folder}/index.md");
    let archive = format!("{folder}/log_archive_099.md");
    let header = "# Log\r\n\r\n<!-- OAH:LOG_INSERT_BELOW -->\r\n\r\n";
    let marked = format!("{header}## 2026-01-01 Done\r\n\r\n<!-- oah-task: t-1 -->\r\n\r\n");
    let state = f.state.join("wiki");
    let record = state.join("maintenance.jsonl");
    let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let verify = || verify_maintenance(&f.env, "t-1", Some(now)).unwrap();

    f.write(".oah/config.toml", format!("[wiki]\ndir = \"{folder}\"\n"));
    f.write(&log, header);
    f.write(&index, "Tasks:\r\n");
    let check = verify();
    assert!(!check.ok && check.record.is_none());
    assert_eq!(check.wiki_dir, folder);
    assert_eq!(check.lint.as_deref(), Some("OAH_WIKI_LINT_CLEAN notes=0"));
    assert!(check.hygiene.unwrap().contains("banners=0(n/a)"));
    assert_eq!(check.problems.len(), 3);
    assert!(check.problems[0].contains("0 log entries carry <!-- oah-task: t-1 -->"));
    assert!(check.problems[1].contains("index.md has 0 '- task t-1:'"));
    assert!(check.problems[2].contains("no maintenance record for task t-1 in this worktree"));

    let first = f.cli(&["wiki", "maintain", "--task=t-1"]);
    assert!(first.status.success(), "{}", text(&first.stderr));
    let first_bytes = fs::read(&record).unwrap();
    let check = verify();
    assert!(check.ok, "{:?}", check.problems);
    assert_eq!(check.task_pages, ["log.md"]);
    assert_eq!(check.record.as_ref().unwrap()["version"], 1);
    let pairs = check.outputs().unwrap();
    assert_eq!(
        pairs.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
        [index.as_str(), log.as_str()]
    );
    assert_eq!(fs::read(&record).unwrap(), first_bytes);

    f.write(&log, header);
    f.write(&archive, &marked);
    let check = verify();
    assert!(!check.ok);
    assert!(check.problems[0].contains(&format!("{archive} has no recorded digest")));
    assert!(check.problems[1].contains(&format!("{log} changed since the last maintenance")));
    let retried = f.cli(&["wiki", "maintain", "--ta=t-1", "--ti=ignored"]);
    assert!(retried.status.success(), "{}", text(&retried.stderr));
    assert!(text(&retried.stdout).contains("log=present index=present"));
    let check = verify();
    assert!(check.ok, "{:?}", check.problems);
    assert_eq!(check.task_pages, ["log_archive_099.md"]);
    let fixed = maintenance_output_paths(
        folder,
        [
            "log_archive_00.md",
            "log_archive_099.md",
            "log_archive_100.md",
        ],
        [],
    );
    assert_eq!(
        fixed.into_iter().collect::<Vec<_>>(),
        [
            index.clone(),
            log.clone(),
            format!("{folder}/log_archive_100.md")
        ]
    );
    assert!(check.outputs().unwrap().iter().any(|(p, _)| *p == archive));

    let history = fs::read(&record).unwrap();
    assert!(history.starts_with(&first_bytes));
    assert_eq!(history.iter().filter(|&&byte| byte == b'\n').count(), 2);
    let replace_record = |replacement: &Value| {
        let mut extended = history.clone();
        extended.extend_from_slice(replacement.to_string().as_bytes());
        extended.push(b'\n');
        fs::write(&record, &extended).unwrap();
        extended
    };
    let latest = check.record.unwrap();
    let mut foreign = latest.clone();
    foreign["worktree"] = json!("separate worktree");
    foreign["outputs"] = json!({"malformed": "foreign"});
    replace_record(&foreign);
    assert!(verify().ok);

    for (path, digest) in [
        (format!("{folder}/unrelated.md"), "a".repeat(64)),
        (format!("{folder}/../log.md"), "a".repeat(64)),
        (format!("{folder}/log_archive_100.md"), "A".repeat(64)),
    ] {
        let mut malformed = latest.clone();
        malformed["outputs"] = json!({path: digest});
        let bytes = replace_record(&malformed);
        let check = verify();
        assert!(!check.ok && check.outputs().is_none());
        assert_eq!(check.record, Some(malformed));
        assert!(check.problems[0].contains("has malformed outputs"));
        assert_eq!(fs::read(&record).unwrap(), bytes);
    }

    fs::write(&record, &history).unwrap();
    f.write(&log, &marked);
    f.write(
        &index,
        "Tasks:\r\n- task t-1: first\r\n- task t-1: duplicate\r\n",
    );
    let check = verify();
    assert!(check.problems[0].contains("2 log entries carry"));
    assert!(check.problems[1].contains("index.md has 2"));
    assert!(!state.join("hygiene.json").exists());
    assert!(!state.join("index-candidates.json").exists());

    fs::write(&record, b"{\"torn\": true}").unwrap();
    let check = verify();
    assert!(!check.ok && check.lint.is_none() && check.hygiene.is_none());
    assert!(check.problems[0].contains("incomplete final event line (missing newline)"));
    fs::write(
        state.join("rollover-journal.json"),
        b"{\"phase\":\"staged\"}\n",
    )
    .unwrap();
    assert!(verify().problems[0].starts_with("OAH_WIKI_RECOVERY_PENDING:"));
    assert!(verify_maintenance(&f.env, "../invalid", Some(now)).is_err());
    assert_eq!(fs::read(&record).unwrap(), b"{\"torn\": true}");

    fs::remove_file(state.join("rollover-journal.json")).unwrap();
    fs::write(&record, &history).unwrap();
    let index_before = fs::read(f.root.join(&index)).unwrap();
    let wiki = Wiki::open(&f.env).unwrap();
    let date = parse_date("2026-01-01");
    let lines = wiki
        .maintain_task("partial", None, "", date, &[MaintenanceStep::Log])
        .unwrap();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("log=added index=skipped rollover=skipped"));
    assert!(text(&fs::read(f.root.join(&log)).unwrap()).contains("## 2026-01-01 Task partial"));
    assert_eq!(fs::read(f.root.join(&index)).unwrap(), index_before);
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
