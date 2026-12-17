use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use oah_core::impact_targets::{Request, gather};
use oah_core::paths::{Env, canonical_folder};
use serde_json::{Value, json};

fn git(env: &Env, root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env_clear()
        .envs(env.vars())
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn fixture(compare_python: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let temporary = canonical_folder(tmp.path()).unwrap();
    let root = temporary.join("repo");
    let cwd = root.join("src");
    let state = temporary.join("state");
    fs::create_dir_all(&cwd).unwrap();
    fs::create_dir(&state).unwrap();
    let mut env = Env::new(&cwd)
        .unwrap()
        .with("PATH", std::env::var_os("PATH").unwrap())
        .with("GIT_CONFIG_NOSYSTEM", "1")
        .with(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .with("GIT_AUTHOR_NAME", "Fixture")
        .with("GIT_COMMITTER_NAME", "Fixture")
        .with("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .with("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .with("GIT_ALLOW_PROTOCOL", "")
        .with("OAH_STATE_DIR", "../../state");
    for key in ["SystemRoot", "WINDIR", "PATHEXT", "TMPDIR", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(key) {
            env.set(key, value);
        }
    }
    git(&env, &root, &["init", "-q"]);
    git(&env, &root, &["config", "core.autocrlf", "false"]);
    fs::write(root.join(".gitignore"), "ignored.py\n").unwrap();
    for name in ["deleted.py", "dirty.py", "shared.py", "staged.py"] {
        fs::write(cwd.join(name), "base\n").unwrap();
    }
    git(&env, &root, &["add", "."]);
    git(&env, &root, &["commit", "-qm", "base"]);
    let since = git(&env, &root, &["rev-parse", "HEAD"]);
    git(&env, &root, &["tag", "baseline"]);
    git(&env, &root, &["rm", "src/deleted.py"]);
    fs::write(cwd.join("shared.py"), "committed\n").unwrap();
    git(&env, &root, &["add", "src/shared.py"]);
    git(&env, &root, &["commit", "-qm", "comparison"]);
    git(&env, &root, &["tag", "comparison"]);
    fs::remove_file(cwd.join("dirty.py")).unwrap();
    fs::write(cwd.join("staged.py"), "staged\n").unwrap();
    git(&env, &root, &["add", "src/staged.py"]);
    fs::write(root.join("loose file.py"), "untracked\n").unwrap();
    fs::write(root.join("ignored.py"), "ignored\n").unwrap();
    #[cfg(unix)]
    {
        fs::write(cwd.join("new\nline.py"), "untracked\n").unwrap();
        std::os::unix::fs::symlink(&cwd, temporary.join("alias")).unwrap();
        std::os::unix::fs::symlink(temporary.join("absent"), cwd.join("points-out")).unwrap();
    }

    let leases = json!({"version": 1, "leases": [
        lease("stale", &["SRC/"], "2000-01-01T00:00:00Z"),
        lease("repository", &["repo"], "2090-01-01T00:00:00Z"),
        lease("scoped", &["scope-only"], "2090-01-01T00:00:00Z"),
    ]});
    let lease_file = state.join("leases.json");
    let lease_bytes = serde_json::to_vec(&leases).unwrap();
    fs::write(&lease_file, &lease_bytes).unwrap();
    let empty_store = temporary.join("empty-state");
    let malformed_store = temporary.join("malformed-state");
    let empty_bytes = br#"{"version":1,"leases":[]}"#;
    let malformed_bytes = serde_json::to_vec(&json!({"version": 1, "leases": [
        lease("empty-scope", &[], "2090-01-01T00:00:00Z"),
    ]}))
    .unwrap();
    for (dir, bytes) in [
        (&empty_store, empty_bytes.as_slice()),
        (&malformed_store, &malformed_bytes),
    ] {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join("leases.json"), bytes).unwrap();
    }
    let index = fs::read(root.join(".git/index")).unwrap();

    let primary = json!({
        "src/shared.py": "code", "src/mine.py": "code", "src-work/neighbor.py": "test",
        "flip": "doc", "turn/child.py": "code", "scope-only/a.sql": "migration",
    });
    let branch = json!({
        "src/early.py": "test", "src/shared.py": "test", "src-work/neighbor.py": "test",
        "flip/child.sh": "test", "turn": "doc", "scope-only/b.sql": "migration",
    });
    let absolute = root.join("src/shared.py");
    let cases = [
        (
            "combined",
            Request {
                targets: &[
                    "./",
                    "../flip/",
                    "../turn",
                    "db_table: Public.Foo  ",
                    "db_table:PUBLIC.FOO",
                    "db_routine:  PROC()",
                    "db_grant: Role",
                    "db_table: ",
                    "removed-or-new.py",
                    absolute.to_str().unwrap(),
                ],
                task: Some("scoped"),
                kinds: &["migration"],
                changed_since: Some("baseline"),
                ..Request::default()
            },
        ),
        (
            "revision",
            Request {
                changed_since: Some("baseline"),
                ref_commit: Some("comparison"),
                ..Request::default()
            },
        ),
        (
            "no-changes",
            Request {
                changed_since: Some("comparison"),
                ref_commit: Some("comparison"),
                ..Request::default()
            },
        ),
        (
            "stale",
            Request {
                task: Some("stale"),
                kinds: &["test"],
                ..Request::default()
            },
        ),
        (
            "filtered",
            Request {
                task: Some("repository"),
                kinds: &["migration", "doc"],
                ..Request::default()
            },
        ),
        (
            "no-match",
            Request {
                task: Some("repository"),
                kinds: &["no-such-kind", "other-kind"],
                ..Request::default()
            },
        ),
        (
            "repo",
            Request {
                task: Some("repository"),
                kinds: &["test"],
                ..Request::default()
            },
        ),
        (
            "outside",
            Request {
                targets: &["../../repo-sibling/wrong.py"],
                ..Request::default()
            },
        ),
        (
            "root",
            Request {
                targets: &[".."],
                ..Request::default()
            },
        ),
        (
            "missing-lease",
            Request {
                task: Some("unknown"),
                ..Request::default()
            },
        ),
        (
            "missing-store",
            Request {
                task: Some("unknown"),
                ..Request::default()
            },
        ),
        (
            "empty-store",
            Request {
                task: Some("unknown"),
                ..Request::default()
            },
        ),
        (
            "empty-scope",
            Request {
                task: Some("empty-scope"),
                ..Request::default()
            },
        ),
        (
            "bad-rev",
            Request {
                changed_since: Some("no-such-rev"),
                ..Request::default()
            },
        ),
        (
            "invalid-kind",
            Request {
                kinds: &["test"],
                ..Request::default()
            },
        ),
        ("no-input", Request::default()),
        (
            "primary-only",
            Request {
                targets: &["./"],
                ..Request::default()
            },
        ),
        #[cfg(unix)]
        (
            "links",
            Request {
                targets: &["../../alias/missing.py", "points-out/child.py"],
                ..Request::default()
            },
        ),
    ];

    let mut inputs = Vec::new();
    let mut outputs = serde_json::Map::new();
    for (name, mut request) in cases {
        let explicit_ref = request.ref_commit;
        let commit = explicit_ref.map(|rev| git(&env, &root, &["rev-parse", rev]));
        request.ref_commit = commit.as_deref();
        let default_branch = name != "primary-only";
        let state_override = match name {
            "missing-store" => None,
            "empty-store" => Some("../../empty-state"),
            "empty-scope" => Some("../../malformed-state"),
            _ => Some("../../state"),
        };
        let mut case_env = env.clone();
        if let Some(dir) = state_override {
            case_env.set("OAH_STATE_DIR", dir);
        } else {
            case_env.remove("OAH_STATE_DIR");
        }
        inputs.push(
            json!({"name": name, "targets": request.targets, "task": request.task,
            "kind": request.kinds, "changed_since": request.changed_since, "ref": explicit_ref,
            "commit": commit, "two_maps": default_branch, "state_override": state_override}),
        );
        let result = gather(
            &case_env,
            &root,
            &request,
            primary.as_object().unwrap(),
            default_branch.then(|| branch.as_object().unwrap()),
        );
        let value = match result {
            Ok(selection) => json!({"targets": selection.targets, "since": selection.since,
                "changed": selection.changed, "warnings": selection.warnings}),
            Err(error) => {
                json!({"code": error.code, "message": error.message, "exit": error.exit_code})
            }
        };
        outputs.insert(name.to_owned(), value);
    }

    let changed = json!(vec![
        "loose file.py",
        "src/deleted.py",
        "src/dirty.py",
        #[cfg(unix)]
        "src/new\nline.py",
        #[cfg(unix)]
        "src/points-out",
        "src/shared.py",
        "src/staged.py"
    ]);
    assert_eq!(
        outputs["combined"]["changed"], changed,
        "{}",
        outputs["combined"]
    );
    assert_eq!(outputs["combined"]["since"], since);
    let mut combined = vec![
        "src/mine.py",
        "src/shared.py",
        "src/early.py",
        "flip",
        "flip/child.sh",
        "turn/child.py",
        "turn",
        "db_table:public.foo",
        "db_routine:proc()",
        "db_grant:role",
        "db_table:",
        "src/removed-or-new.py",
        "scope-only/a.sql",
        "scope-only/b.sql",
    ];
    combined.extend(
        changed
            .as_array()
            .unwrap()
            .iter()
            .map(|path| path.as_str().unwrap())
            .filter(|path| *path != "src/shared.py"),
    );
    assert_eq!(outputs["combined"]["targets"], json!(combined));
    assert_eq!(
        outputs["revision"]["changed"],
        json!(["src/deleted.py", "src/shared.py"])
    );
    assert_eq!(outputs["no-changes"]["targets"], json!([]));
    assert_eq!(outputs["stale"]["targets"], json!(["src/early.py"]));
    assert_eq!(
        outputs["repo"]["targets"],
        json!(["flip/child.sh", "src-work/neighbor.py", "src/early.py"])
    );
    assert_eq!(
        outputs["filtered"]["targets"],
        json!(["flip", "scope-only/a.sql", "scope-only/b.sql", "turn"])
    );
    assert_eq!(outputs["no-match"]["warnings"].as_array().unwrap().len(), 1);
    assert!(
        outputs["no-match"]["warnings"][0]
            .as_str()
            .unwrap()
            .contains("no-such-kind/other-kind")
    );
    assert_eq!(outputs["root"]["targets"].as_array().unwrap().len(), 10);
    assert_eq!(
        outputs["primary-only"]["targets"],
        json!(["src/mine.py", "src/shared.py"])
    );
    assert_eq!(outputs["outside"]["code"], "OAH_IMPACT_PATH");
    assert_eq!(outputs["missing-lease"]["code"], "OAH_IMPACT_NO_TASK");
    assert_eq!(outputs["missing-store"], outputs["missing-lease"]);
    assert_eq!(outputs["empty-store"], outputs["missing-lease"]);
    assert_eq!(outputs["empty-scope"]["code"], "OAH_STATE_CORRUPT");
    assert_eq!(outputs["invalid-kind"]["code"], "OAH_IMPACT_USAGE");
    assert_eq!(outputs["no-input"]["code"], "OAH_IMPACT_USAGE");
    assert_eq!(outputs["bad-rev"]["code"], "OAH_IMPACT_BAD_REF");
    #[cfg(unix)]
    assert_eq!(
        outputs["links"]["targets"],
        json!(["src/missing.py", "src/points-out/child.py"])
    );

    if compare_python {
        let python = std::env::var_os("OAH_IMPACT_TARGETS_ORACLE_PYTHON")
            .expect("set the pinned Python interpreter");
        let source = std::env::var_os("OAH_IMPACT_TARGETS_ORACLE_SOURCE")
            .expect("set the pinned archive src directory");
        let mut child = Command::new(python)
            .env_clear()
            .envs(env.vars())
            .current_dir(&cwd)
            .args([
                "-I",
                "-S",
                "-B",
                "-c",
                include_str!("impact_targets_oracle.py"),
            ])
            .args([source.as_os_str(), root.as_os_str()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(
                &serde_json::to_vec(
                    &json!({"cases": inputs, "primary": primary, "branch": branch}),
                )
                .unwrap(),
            )
            .unwrap();
        let oracle = child.wait_with_output().unwrap();
        assert!(
            oracle.status.success(),
            "{}",
            String::from_utf8_lossy(&oracle.stderr)
        );
        let baseline: Value = serde_json::from_slice(&oracle.stdout).unwrap();
        for (name, result) in &outputs {
            assert_eq!(*result, baseline[name], "{name}");
        }
        println!("{} target-selection cases matched v1.7.14", outputs.len());
    }
    assert_eq!(fs::read(&lease_file).unwrap(), lease_bytes);
    assert_eq!(
        fs::read(empty_store.join("leases.json")).unwrap(),
        empty_bytes
    );
    assert_eq!(
        fs::read(malformed_store.join("leases.json")).unwrap(),
        malformed_bytes
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
    assert!(!root.join(".git/oah").exists());
}

fn lease(task: &str, scope: &[&str], expires: &str) -> Value {
    json!({"id": task, "task": task, "agent": "codex", "scope": scope, "note": "",
        "worktree": "/fixture", "created_at": "1999-01-01T00:00:00Z", "expires_at": expires})
}

#[test]
fn gathers_targets_without_publishing_state() {
    fixture(false);
}

#[test]
#[ignore = "requires the pinned v1.7.14 archive and Python 3.14"]
fn pinned_python_target_selection() {
    fixture(true);
}
