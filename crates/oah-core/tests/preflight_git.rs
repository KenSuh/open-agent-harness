use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use oah_core::paths::Env;
use oah_core::preflight::{BaseReport, BaseSettings, Check, CheckLevel, check_base, check_dirty};

const NO_REMOTE: &str = "there is no remote, so base freshness does not apply; that is fine for a local-only repository";
const NOT_COMPARED: &str = "; fetch once or run oah preflight without --offline, then retry";
const NOT_FETCHED: &str = "that the base is fresh: origin was not fetched (--offline)";
const NO_BRANCH: &str =
    "origin has no default branch yet; push a first commit or set [preflight] default_branch";
const UNBORN: &str = "this branch has no commits yet, so there is nothing to compare";
const REMOTE_ADVICE: &str =
    "Check the network or your sign-in, or pass --offline to compare with the last fetched state";
const CLEAN: &str = "the working tree is clean";

struct Fixture {
    tmp: tempfile::TempDir,
    repo: PathBuf,
    env: Env,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("working tree");
        let home = tmp.path().join("home");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&home).unwrap();
        let mut env = Env::new(&repo).unwrap();
        for key in ["PATH", "SYSTEMROOT", "WINDIR", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        for (key, value) in [
            ("LC_ALL", "C"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_ALLOW_PROTOCOL", "file"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_AUTHOR_NAME", "Fixture"),
            ("GIT_AUTHOR_EMAIL", "fixture@example.test"),
            ("GIT_COMMITTER_NAME", "Fixture"),
            ("GIT_COMMITTER_EMAIL", "fixture@example.test"),
        ] {
            env.set(key, value);
        }
        env.set("HOME", &home);
        env.set("USERPROFILE", &home);
        env.set("GIT_CONFIG_GLOBAL", home.join("absent-git-config"));
        let fixture = Self { tmp, repo, env };
        fixture.git(&["init", "-qb", "main", "--template="]);
        fixture.git(&["config", "status.renames", "true"]);
        fs::write(fixture.repo.join("old name.txt"), "rename me\n").unwrap();
        fs::write(fixture.repo.join("tracked.txt"), "track me\n").unwrap();
        fixture.git(&["add", "."]);
        fixture.git(&["commit", "-qm", "initial"]);
        fixture.git_in(
            fixture.tmp.path(),
            &["clone", "-q", "--bare", "./working tree", "remote.git"],
        );
        fixture.add_remote("origin", "../remote.git");
        fixture
    }

    fn git_in(&self, cwd: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(self.env.vars())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim_end().into()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.repo, args)
    }

    fn add_remote(&self, remote: &str, location: &str) {
        self.git(&["remote", "add", remote, location]);
    }

    fn base(&self, offline: bool) -> BaseReport {
        check_base(&self.env, &self.repo, &BaseSettings::default(), offline)
    }

    fn dirty(&self) -> Check {
        check_dirty(&self.env, &self.repo)
    }
}

fn expect(check: &Check, name: &str, level: CheckLevel, message: &str) {
    assert_eq!(
        (check.name, check.level, check.message.as_str()),
        (name, level, message)
    );
}

fn expect_base(report: &BaseReport, level: CheckLevel, message: &str) {
    expect(&report.check, "base", level, message);
    assert!(report.check.details.is_empty());
}

#[test]
fn preflight_current_ahead_and_offline_keep_the_pinned_outcomes() {
    let f = Fixture::new();
    for ahead in [false, true] {
        if ahead {
            f.git(&["commit", "--allow-empty", "-qm", "local work"]);
        }
        let online = f.base(false);
        expect_base(
            &online,
            CheckLevel::Ok,
            "HEAD is up to date with origin/main",
        );
        assert_eq!(online.evidence.remote.as_deref(), Some("origin"));
        let reference = online.evidence.tracking_ref.unwrap();
        assert_eq!(reference.full, "refs/remotes/origin/main");
        assert_eq!(reference.short, "origin/main");
        assert!(online.evidence.not_proven.is_empty());

        let offline = f.base(true);
        expect_base(
            &offline,
            CheckLevel::Warn,
            "offline: HEAD is up to date with the last fetched origin/main, which may be old",
        );
        assert_eq!(offline.evidence.not_proven, [NOT_FETCHED]);
    }
}

#[test]
fn preflight_only_online_fetch_advances_the_tracking_ref() {
    let f = Fixture::new();
    f.base(false);
    let initial = f.git(&["rev-parse", "refs/remotes/origin/main"]);
    f.git_in(f.tmp.path(), &["clone", "-q", "./remote.git", "other"]);
    let other = f.tmp.path().join("other");
    f.git_in(
        &other,
        &["commit", "--allow-empty", "-qm", "remote advance"],
    );
    let remote = f.tmp.path().join("remote.git");
    f.git_in(&remote, &["fetch", "-q", "../other", "main:main"]);

    expect_base(
        &f.base(true),
        CheckLevel::Warn,
        "offline: HEAD is up to date with the last fetched origin/main, which may be old",
    );
    assert_eq!(f.git(&["rev-parse", "refs/remotes/origin/main"]), initial);
    expect_base(
        &f.base(false),
        CheckLevel::Abort,
        "HEAD is 1 commit behind origin/main. Update first: git rebase origin/main",
    );
    assert_ne!(f.git(&["rev-parse", "refs/remotes/origin/main"]), initial);
    expect_base(
        &f.base(true),
        CheckLevel::Abort,
        "HEAD is 1 commit behind last fetched origin/main. Update first: git rebase origin/main",
    );

    f.git_in(
        &other,
        &["commit", "--allow-empty", "-qm", "another advance"],
    );
    f.git_in(&remote, &["fetch", "-q", "../other", "main:main"]);
    expect_base(
        &f.base(false),
        CheckLevel::Abort,
        "HEAD is 2 commits behind origin/main. Update first: git rebase origin/main",
    );
}

#[test]
fn preflight_remote_and_branch_selection_obey_config_and_symbolic_head() {
    let f = Fixture::new();
    let remote = f.tmp.path().join("remote.git");
    f.git_in(&remote, &["branch", "release/current"]);
    f.git_in(
        &remote,
        &["symbolic-ref", "HEAD", "refs/heads/release/current"],
    );
    f.add_remote("mirror", "../remote.git");
    expect_base(
        &f.base(false),
        CheckLevel::Ok,
        "HEAD is up to date with origin/release/current",
    );
    f.git(&["remote", "remove", "origin"]);
    expect_base(
        &f.base(false),
        CheckLevel::Ok,
        "HEAD is up to date with mirror/release/current",
    );

    f.add_remote("upstream", "../remote.git");
    expect_base(
        &f.base(false),
        CheckLevel::Abort,
        "there are several remotes (mirror, upstream) and none is called origin; set [preflight] remote in .oah/config.toml",
    );
    let mut settings = BaseSettings {
        remote: "mirror".into(),
        default_branch: "main".into(),
        ..Default::default()
    };
    expect_base(
        &check_base(&f.env, &f.repo, &settings, false),
        CheckLevel::Ok,
        "HEAD is up to date with mirror/main",
    );
    f.git(&[
        "symbolic-ref",
        "refs/remotes/mirror/HEAD",
        "refs/remotes/mirror/release/current",
    ]);
    settings.default_branch.clear();
    expect_base(
        &check_base(&f.env, &f.repo, &settings, true),
        CheckLevel::Warn,
        "offline: HEAD is up to date with the last fetched mirror/release/current, which may be old",
    );
    settings.remote = "typo".into();
    let report = check_base(&f.env, &f.repo, &settings, true);
    expect_base(
        &report,
        CheckLevel::Abort,
        &format!(
            "the configured remote 'typo' does not exist; set [preflight] remote in .oah/config.toml to an existing remote, then run oah preflight again{NOT_COMPARED}"
        ),
    );
    assert_eq!(
        report.evidence.not_proven,
        ["that the base is fresh: no remote was compared"]
    );

    f.git(&["remote", "remove", "upstream"]);
    f.git(&["remote", "remove", "mirror"]);
    for offline in [true, false] {
        let report = check_base(&f.env, &f.repo, &settings, offline);
        expect_base(&report, CheckLevel::Warn, NO_REMOTE);
        assert!(report.evidence.remote.is_none());
        assert!(report.evidence.tracking_ref.is_none());
        assert_eq!(
            report.evidence.not_proven,
            ["that nobody else changed the default branch: this repository has no remote"]
        );
    }
}

#[test]
fn preflight_unborn_and_missing_branch_require_an_offline_comparison() {
    let f = Fixture::new();
    let settings = BaseSettings {
        default_branch: "main".into(),
        ..Default::default()
    };
    let missing = check_base(&f.env, &f.repo, &settings, true);
    expect_base(
        &missing,
        CheckLevel::Abort,
        &format!("origin/main is not known locally; run git fetch origin{NOT_COMPARED}"),
    );
    assert!(missing.evidence.tracking_ref.is_none());
    assert_eq!(
        missing.evidence.not_proven,
        [
            NOT_FETCHED,
            "that the base is fresh: the default branch was never fetched"
        ]
    );

    f.base(false);
    let expression = BaseSettings {
        default_branch: "main^{commit}".into(),
        ..Default::default()
    };
    expect_base(
        &check_base(&f.env, &f.repo, &expression, true),
        CheckLevel::Abort,
        &format!("origin/main^{{commit}} is not known locally; run git fetch origin{NOT_COMPARED}"),
    );

    let unborn = f.tmp.path().join("unborn");
    fs::create_dir(&unborn).unwrap();
    f.git_in(&unborn, &["init", "-qb", "main", "--template="]);
    f.git_in(&unborn, &["remote", "add", "origin", "../remote.git"]);
    expect_base(
        &check_base(&f.env, &unborn, &settings, false),
        CheckLevel::Warn,
        UNBORN,
    );
    let offline = check_base(&f.env, &unborn, &settings, true);
    expect_base(
        &offline,
        CheckLevel::Abort,
        &format!("{UNBORN}{NOT_COMPARED}"),
    );
    assert_eq!(offline.evidence.not_proven, [NOT_FETCHED]);
    assert!(offline.evidence.tracking_ref.is_some());

    f.git_in(
        f.tmp.path(),
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            "--template=",
            "empty.git",
        ],
    );
    f.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    f.git(&["remote", "set-url", "origin", "../empty.git"]);
    for (offline, level, suffix) in [
        (false, CheckLevel::Warn, ""),
        (true, CheckLevel::Abort, NOT_COMPARED),
    ] {
        let empty = f.base(offline);
        expect_base(&empty, level, &format!("{NO_BRANCH}{suffix}"));
        assert_eq!(
            empty.evidence.not_proven,
            ["that the base is fresh: the remote has no default branch to compare with"]
        );
        assert!(empty.evidence.tracking_ref.is_none());
    }
}

#[test]
fn preflight_discovery_and_fetch_failures_have_distinct_advice() {
    let f = Fixture::new();
    let mut settings = BaseSettings {
        fetch_timeout: Duration::ZERO,
        ..Default::default()
    };
    expect_base(
        &check_base(&f.env, &f.repo, &settings, false),
        CheckLevel::Abort,
        &format!("cannot reach origin (timed out after 0.0 s). {REMOTE_ADVICE}"),
    );
    settings.default_branch = "main".into();
    expect_base(
        &check_base(&f.env, &f.repo, &settings, false),
        CheckLevel::Abort,
        &format!("cannot fetch origin/main (timed out after 0.0 s). {REMOTE_ADVICE}"),
    );

    f.base(false);
    f.git(&["remote", "set-url", "origin", "../gone.git"]);
    let unreachable = f.base(false);
    assert_eq!(unreachable.check.level, CheckLevel::Abort);
    assert!(
        unreachable
            .check
            .message
            .starts_with("cannot reach origin (")
    );
    assert!(unreachable.check.message.ends_with(REMOTE_ADVICE));
    expect_base(
        &f.base(true),
        CheckLevel::Warn,
        "offline: HEAD is up to date with the last fetched origin/main, which may be old",
    );
}

#[test]
fn preflight_dirty_tree_keeps_rename_destinations_and_caps_details() {
    let f = Fixture::new();
    let clean = f.dirty();
    expect(&clean, "dirty", CheckLevel::Ok, CLEAN);
    assert!(clean.details.is_empty());
    f.git(&["mv", "old name.txt", "new name.txt"]);
    let rename = f.dirty();
    expect(
        &rename,
        "dirty",
        CheckLevel::Warn,
        "1 uncommitted change; commit or stash them, or continue knowing they are there",
    );
    assert_eq!(rename.details, ["new name.txt"]);
    fs::write(f.repo.join("tracked.txt"), "modified\n").unwrap();
    fs::write(f.repo.join("untracked.txt"), "new\n").unwrap();
    let modified = f.dirty();
    expect(
        &modified,
        "dirty",
        CheckLevel::Warn,
        "3 uncommitted changes; commit or stash them, or continue knowing they are there",
    );
    assert_eq!(
        modified.details,
        ["new name.txt", "tracked.txt", "untracked.txt"]
    );

    for i in 0..22 {
        fs::write(f.repo.join(format!("untracked-{i:02}.txt")), "").unwrap();
    }
    let capped = f.dirty();
    assert_eq!(
        capped.message,
        "25 uncommitted changes; commit or stash them, or continue knowing they are there"
    );
    assert_eq!(capped.details.len(), 21);
    assert_eq!(&capped.details[..2], ["new name.txt", "tracked.txt"]);
    assert_eq!(capped.details[19], "untracked-17.txt");
    assert_eq!(capped.details[20], "and 5 more");
}

#[test]
fn preflight_dirty_tree_reads_worktree_renames_and_index_copies_from_git() {
    let f = Fixture::new();
    let source = f.repo.join("old name.txt");
    let destination = f.repo.join("new name.txt");
    fs::rename(&source, &destination).unwrap();
    f.git(&["add", "-N", "new name.txt"]);
    assert_eq!(
        f.git(&["status", "--porcelain=v1", "-z"]),
        " R new name.txt\0old name.txt\0"
    );
    let renamed = f.dirty();
    assert_eq!(renamed.details, ["new name.txt"]);
    assert!(renamed.message.starts_with("1 uncommitted change;"));

    fs::rename(&destination, &source).unwrap();
    f.git(&["reset", "-q", "HEAD", "--", "new name.txt"]);
    f.git(&["config", "status.renames", "copies"]);
    fs::copy(&source, f.repo.join("copy.txt")).unwrap();
    fs::write(&source, "rename me\nmore\n").unwrap();
    f.git(&["add", "."]);
    assert_eq!(
        f.git(&["status", "--porcelain=v1", "-z"]),
        "C  copy.txt\0old name.txt\0M  old name.txt\0"
    );
    let copied = f.dirty();
    assert_eq!(copied.details, ["copy.txt", "old name.txt"]);
    assert!(copied.message.starts_with("2 uncommitted changes;"));
}
