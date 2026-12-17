use oah_core::hooks::{CLAUDE_SETTINGS, git_hook};
use oah_core::init::render::{HookFact, RenderPlan, RuleFact, render_plan};
use oah_core::init::{Answer, AnswerSource, HookAction, HookKind, HookStep, plan_hooks};
use oah_core::paths::{Env, canonical_folder};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

const SETTINGS: &[u8] = "{\r\n  \"zzz\": \"한글\",\r\n  \"Authorization\": \"fixture hidden value\",\r\n  \"aaa\": { \"theme\": \"dark\", \"weights\": [1e-8, 1e+20] }\r\n}\r\n".as_bytes();
const FOREIGN: &[u8] = b"#!/bin/sh\n# Authorization: Bearer synthetic-hook-preview\n";

struct Fixture {
    temp: tempfile::TempDir,
    repo: PathBuf,
    env: Env,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical_folder(temp.path()).unwrap();
        let repo = root.join("repo");
        let home = root.join("home");
        let templates = root.join("empty-template");
        for folder in [&repo, &home, &templates] {
            fs::create_dir(folder).unwrap();
        }
        let mut env = Env::new(&repo)
            .unwrap()
            .with("PATH", std::env::var_os("PATH").unwrap())
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with("GIT_CONFIG_GLOBAL", home.join("absent-git-config"))
            .with("GIT_OPTIONAL_LOCKS", "0");
        for var in [
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "OAH_HOME",
        ] {
            env.set(var, &home);
        }
        for var in ["SystemRoot", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(var) {
                env.set(var, value);
            }
        }
        let fixture = Self { temp, repo, env };
        fixture.git(&[
            "init",
            "-q",
            "-b",
            "main",
            "--template",
            templates.to_str().unwrap(),
        ]);
        fixture.git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=none",
            "commit",
            "-qm",
            "seed",
            "--allow-empty",
            "--no-gpg-sign",
        ]);
        fixture
    }

    fn git(&self, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(&self.repo)
            .env_clear()
            .envs(self.env.vars())
            .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn put(&self, path: &str, data: impl AsRef<[u8]>) {
        let file = self.repo.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }

    fn link_folder(&self, from: &Path, to: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(from, to).unwrap();
        #[cfg(windows)]
        junction::create(from, to).unwrap();
    }

    fn linked_worktree(&self) -> PathBuf {
        let linked = self.repo.with_file_name("linked");
        self.git(&[
            "-c",
            "core.hooksPath=none",
            "worktree",
            "add",
            "-qd",
            linked.to_str().unwrap(),
        ]);
        linked
    }

    fn oracle(&self, root: &Path, force: bool) -> Value {
        let vars: BTreeMap<_, _> = self.env.vars().collect();
        let vars: BTreeMap<_, _> = vars
            .iter()
            .filter(|(key, _)| !matches!(key.to_str().unwrap(), "TEMP" | "TMP"))
            .map(|(key, value)| (key.to_str().unwrap(), value.to_str().unwrap()))
            .collect();
        json!({"op": "hook_plan", "root": root, "force": force, "git_env": vars})
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Link(PathBuf),
    File(SystemTime, Vec<u8>),
    Directory(SystemTime, BTreeMap<PathBuf, Entry>),
}

fn snapshot(path: &Path) -> Entry {
    let info = fs::symlink_metadata(path)
        .unwrap_or_else(|error| panic!("symlink_metadata {path:?}: {error}"));
    if info.is_symlink() {
        return Entry::Link(
            fs::read_link(path).unwrap_or_else(|error| panic!("read_link {path:?}: {error}")),
        );
    }
    #[cfg(windows)]
    if junction::exists(path).unwrap_or(false) {
        return Entry::Link(
            junction::get_target(path)
                .unwrap_or_else(|error| panic!("junction target {path:?}: {error}")),
        );
    }
    let mtime = info
        .modified()
        .unwrap_or_else(|error| panic!("modified time {path:?}: {error}"));
    if info.is_dir() {
        Entry::Directory(
            mtime,
            fs::read_dir(path)
                .unwrap_or_else(|error| panic!("read_dir {path:?}: {error}"))
                .map(|entry| {
                    let entry = entry.unwrap_or_else(|error| {
                        panic!("read directory entry in {path:?}: {error}")
                    });
                    (PathBuf::from(entry.file_name()), snapshot(&entry.path()))
                })
                .collect(),
        )
    } else {
        Entry::File(
            mtime,
            fs::read(path).unwrap_or_else(|error| panic!("read {path:?}: {error}")),
        )
    }
}

fn preview(hooks: Vec<HookFact>) -> Vec<String> {
    let lines = render_plan(&RenderPlan {
        root: "repo".into(),
        answers: vec![(
            "hooks",
            Answer {
                value: true,
                source: AnswerSource::Flag,
            },
        )],
        notes: vec![],
        tool_steps: vec![],
        sign_ins: vec![],
        files: vec![],
        aside: None,
        rules: RuleFact {
            agents: "unchanged".into(),
            claude: "unchanged".into(),
            lang: "en".into(),
            block_bytes: 0,
            target_agents: "AGENTS.md".into(),
            target_claude: "CLAUDE.md".into(),
            agents_before: None,
            agents_after: None,
            claude_before: None,
            claude_after: None,
        },
        hooks,
        unlazy: None,
        ci: None,
        apps: vec![],
        companions: vec![],
        branch: "main".into(),
        how: String::new(),
        map_state: "unavailable".into(),
        map_reason: String::new(),
    });
    lines
        .into_iter()
        .skip_while(|line| line != "Hooks:")
        .take_while(|line| line != "unlazy:")
        .collect()
}

fn result(steps: Vec<HookStep>) -> Value {
    let mut run = None;
    let rows: Vec<_> = steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let backup = step.backup.as_ref().map(|backup| {
                assert_eq!(backup.run.len(), 32);
                assert!(backup.run.bytes().all(|byte| byte.is_ascii_hexdigit()));
                assert_eq!(backup.position, index + 1);
                assert_eq!(*run.get_or_insert(&backup.run), &backup.run);
                backup.position
            });
            json!([
                step.kind.as_str(),
                step.action.as_str(),
                step.path,
                step.target,
                step.note,
                step.diff,
                backup,
                step.before,
                step.data
            ])
        })
        .collect();
    let lines = preview(steps.into_iter().map(HookFact::from).collect());
    for line in &lines {
        assert!(!line.contains("fixture hidden value"));
        assert!(!line.contains("synthetic-hook-preview"));
        assert!(!line.contains("fixture@private.corp"));
        assert!(!line.contains("Authorization"));
    }
    json!({"steps": rows, "preview": lines})
}

#[test]
fn hook_plan_is_read_only_and_chains_claude_additions() {
    let repo = Fixture::new();
    repo.put(CLAUDE_SETTINGS, SETTINGS);
    repo.put(".git/hooks/pre-push", FOREIGN);
    let before = snapshot(repo.temp.path());

    let first = plan_hooks(&repo.env, &repo.repo, false).unwrap();
    assert_eq!(first[0].kind, HookKind::Stop);
    assert_eq!(first[0].action, HookAction::Install);
    assert_eq!(first[0].before.as_deref(), Some(SETTINGS));
    assert_eq!(first[0].backup.as_ref().unwrap().position, 1);
    assert_eq!(first[1].kind, HookKind::SessionStart);
    assert_eq!(first[1].before, first[0].data);
    assert!(first[1].backup.is_none());
    assert_eq!(first[6].action, HookAction::Keep);
    let combined = first[1].data.as_deref().unwrap();
    assert!(str::from_utf8(combined).unwrap().ends_with("}\r\n"));
    let combined: Value = serde_json::from_slice(combined).unwrap();
    assert_eq!(
        combined["hooks"]["Stop"][0]["hooks"][0]["command"],
        "oah hook stop"
    );
    assert_eq!(
        combined["hooks"]["SessionStart"][0]["hooks"][0]["command"],
        "oah hook session-start"
    );

    let forced = plan_hooks(&repo.env, &repo.repo, true).unwrap();
    assert_eq!(forced[6].action, HookAction::Install);
    assert_eq!(forced[6].backup.as_ref().unwrap().position, 7);
    assert_eq!(
        forced[6].backup.as_ref().unwrap().run,
        forced[0].backup.as_ref().unwrap().run
    );
    assert!(!format!("{forced:?}").contains("fixture hidden value"));
    let _ = result(first);
    let _ = result(forced);
    assert_eq!(snapshot(repo.temp.path()), before);
}

#[test]
#[cfg_attr(
    any(target_os = "macos", windows),
    ignore = "requires pinned v1.7.14 Git objects and OAH_INIT_ORACLE_PYTHON"
)]
#[cfg_attr(
    not(any(target_os = "macos", windows)),
    ignore = "native post-commit and post-merge are unavailable on this host"
)]
fn pinned_python_init_hook_plan_parity() {
    let mut fixtures = Vec::new();
    let mut add = |name, repo: Fixture, root: PathBuf, force| {
        let case = repo.oracle(&root, force);
        let before = snapshot(repo.temp.path());
        let actual = result(plan_hooks(&repo.env, &root, force).unwrap());
        assert_eq!(snapshot(repo.temp.path()), before, "native changed {name}");
        fixtures.push((name, repo, case, before, actual));
    };
    let mut basic = |name, repo: Fixture, force| {
        let root = repo.repo.clone();
        add(name, repo, root, force);
    };

    basic("missing", Fixture::new(), false);
    for force in [false, true] {
        let repo = Fixture::new();
        repo.put(CLAUDE_SETTINGS, SETTINGS);
        repo.git(&["config", "core.hooksPath", "custom hooks"]);
        repo.put("custom hooks/pre-commit", git_hook("pre-commit"));
        repo.put("custom hooks/post-commit", FOREIGN);
        repo.put("custom hooks/post-merge", [0xff]);
        repo.put("custom hooks/pre-push", "#!/bin/sh\n# foreign\n");
        repo.put("custom hooks/pre-push.oah.bak", "# stale backup\n");
        basic(if force { "force" } else { "keep" }, repo, force);
    }
    let repo = Fixture::new();
    repo.put(CLAUDE_SETTINGS, br#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"oah hook stop"}]}],"Other":[{"hooks":false}]},"tag":1}"#);
    let custom = repo.repo.join("inside");
    repo.git(&["config", "core.hooksPath", custom.to_str().unwrap()]);
    basic(
        "current Claude and absolute project-local hooks",
        repo,
        false,
    );

    for name in [CLAUDE_SETTINGS, ".claude/settings.local.json.oah.bak"] {
        let repo = Fixture::new();
        repo.put(name, "{}");
        repo.git(&["add", "--", name]);
        basic(name, repo, true);
    }
    for (name, bytes) in [
        ("invalid JSON", b"{\"hooks\":" as &[u8]),
        ("invalid shape", br#"{"hooks":{"Stop":[false]}}"#),
        ("invalid settings encoding", &[0xff]),
    ] {
        let repo = Fixture::new();
        repo.put(CLAUDE_SETTINGS, bytes);
        basic(name, repo, true);
    }
    let repo = Fixture::new();
    repo.git(&["config", "core.hooksPath", "../external"]);
    basic("parent-relative hooks", repo, true);

    let repo = Fixture::new();
    repo.git(&["config", "core.hooksPath", "fixture@private.corp"]);
    basic("private Git hook location metadata", repo, false);

    let repo = Fixture::new();
    let outside = repo.repo.with_file_name("outside-backup");
    fs::create_dir(&outside).unwrap();
    repo.put(CLAUDE_SETTINGS, "{}");
    repo.link_folder(
        &outside,
        &repo.repo.join(".claude/settings.local.json.oah.bak"),
    );
    basic("settings backup alias leaves the worktree", repo, true);

    let repo = Fixture::new();
    repo.put("inside/settings.local.json", "{}");
    repo.put("inside/pre-commit", git_hook("pre-commit"));
    repo.link_folder(&repo.repo.join("inside"), &repo.repo.join(".claude"));
    repo.link_folder(&repo.repo.join("inside"), &repo.repo.join(".githooks"));
    repo.git(&["config", "core.hooksPath", ".githooks"]);
    basic("internal settings and Git aliases", repo, false);

    let repo = Fixture::new();
    let outside = repo.repo.with_file_name("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("settings.local.json"), SETTINGS).unwrap();
    fs::write(outside.join("pre-commit"), FOREIGN).unwrap();
    repo.link_folder(&outside, &repo.repo.join(".claude"));
    repo.link_folder(&outside, &repo.repo.join(".githooks"));
    repo.git(&["config", "core.hooksPath", ".githooks"]);
    basic("outside settings and Git aliases", repo, true);

    let repo = Fixture::new();
    let linked = repo.linked_worktree();
    add("linked worktree refuses shared hooks", repo, linked, true);
    let repo = Fixture::new();
    let linked = repo.linked_worktree();
    repo.git(&["config", "core.hooksPath", ".githooks"]);
    add("linked worktree with local hooks", repo, linked, true);

    let cases: Vec<_> = fixtures
        .iter()
        .map(|(_, _, case, _, _)| case.clone())
        .collect();
    let expected = super::pinned_results(&cases);
    assert_eq!(expected.len(), fixtures.len());
    for (expected, (name, repo, _, before, actual)) in expected.into_iter().zip(fixtures) {
        assert_eq!(
            snapshot(repo.temp.path()),
            before,
            "pinned dry-run changed {name}"
        );
        assert_eq!(
            actual["preview"], expected["preview"],
            "{name} terminal preview"
        );
        assert_eq!(actual["steps"], expected["steps"], "{name} typed steps");
    }
    eprintln!(
        "{} temporary repositories matched pinned v1.7.14",
        cases.len()
    );
}
