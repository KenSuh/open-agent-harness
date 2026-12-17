use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use oah_core::Coded;
use oah_core::lease_document::{
    LeaseStart, lease_changed_files, lease_path_existed_at_start, start_lease,
};
use oah_core::paths::{Env, canonical_folder};
use serde_json::{Value, json};

const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const SOURCE_TREE: &str = "0e531d129f81cfdb063115d017f23a641cbbd966";
const UNKNOWN: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const SCOPE: &str = "in-scope";
type Baseline = [(String, String)];

struct Fixture {
    _temp: tempfile::TempDir,
    sandbox: PathBuf,
    repo: PathBuf,
    env: Env,
    python: Option<OsString>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let sandbox = canonical_folder(temp.path()).unwrap();
        let repo = sandbox.join("main");
        let home = sandbox.join("home");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&repo).unwrap();
        let mut env = Env::new(&repo).unwrap();
        for key in ["PATH", "SYSTEMROOT", "WINDIR", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        for key in ["HOME", "USERPROFILE"] {
            env.set(key, &home);
        }
        env.set("GIT_CONFIG_NOSYSTEM", "1");
        env.set("GIT_CONFIG_GLOBAL", home.join("absent-git-config"));
        env.set("GIT_CEILING_DIRECTORIES", &sandbox);
        env.set("GIT_AUTHOR_NAME", "Fixture");
        env.set("GIT_AUTHOR_EMAIL", "fixture@example.test");
        env.set("GIT_AUTHOR_DATE", "2025-01-01T00:00:00Z");
        env.set("GIT_COMMITTER_NAME", "Fixture");
        env.set("GIT_COMMITTER_EMAIL", "fixture@example.test");
        env.set("GIT_COMMITTER_DATE", "2025-01-01T00:00:00Z");
        let fixture = Self {
            _temp: temp,
            sandbox,
            repo,
            env,
            python: std::env::var_os("OAH_LEASE_FINISH_ORACLE_PYTHON"),
        };
        fixture.git(&fixture.repo, &["init", "-q", "-b", "main", "--template="]);
        if fixture.python.is_some() {
            fixture.extract_reference();
        }
        fixture
    }

    fn command(&self, program: impl AsRef<OsStr>, cwd: &Path) -> Command {
        let mut command = Command::new(program);
        command.current_dir(cwd).env_clear().envs(self.env.vars());
        command
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = self
            .command("git", cwd)
            .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {:?}", output);
        String::from_utf8(output.stdout).unwrap()
    }

    fn head(&self, cwd: &Path) -> String {
        self.git(cwd, &["rev-parse", "HEAD"]).trim().into()
    }

    fn linked(&self) -> PathBuf {
        self.git(
            &self.repo,
            &["worktree", "add", "-qb", "linked", "../linked"],
        );
        self.sandbox.join("linked")
    }

    fn record_start(&self, worktree: &Path) -> Value {
        let mut env = Env::new(worktree).unwrap();
        for (key, value) in self.env.vars() {
            env.set(key, value);
        }
        start_lease(
            &env,
            LeaseStart {
                task: "finish",
                agent: "fixture",
                note: "disposable fixture",
                ttl_hours: 1.0,
                scope: &["repo".into()],
                gates: &[],
                packet: None,
                draft_revision: None,
                draft_digest: None,
                draft_reason: None,
                json: false,
            },
        )
        .unwrap();
        let state: Value =
            serde_json::from_slice(&fs::read(self.repo.join(".git/oah/leases.json")).unwrap())
                .unwrap();
        state["leases"][0].clone()
    }

    fn extract_reference(&self) {
        let sources = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        assert_eq!(
            self.git(sources, &["rev-parse", &format!("{PIN}:src/oah")])
                .trim(),
            SOURCE_TREE
        );
        let archive = self
            .command("git", sources)
            .args(["archive", "--format=tar", PIN, "src/oah"])
            .output()
            .unwrap();
        assert!(archive.status.success(), "{archive:?}");
        self.reference("extract", &archive.stdout);
    }

    fn reference(&self, mode: &str, input: &[u8]) -> Vec<u8> {
        let mut child = self
            .command(self.python.as_ref().unwrap(), &self.sandbox)
            .args([
                "-B",
                "-I",
                "-S",
                "-X",
                "utf8",
                "-c",
                include_str!("lease_finish_changes_oracle.py"),
                mode,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        output.stdout
    }

    fn observe(
        &self,
        worktree: &Path,
        head: Option<&str>,
        baseline: Option<&Baseline>,
        check_existed: &[&str],
    ) -> Value {
        let before = bytes_under(&self.sandbox);
        let result = match lease_changed_files(
            &self.env,
            &self.repo.join(".git"),
            worktree,
            head,
            baseline,
            &[SCOPE.into()],
        ) {
            Ok(changed) => {
                let existed: Vec<_> = check_existed
                    .iter()
                    .map(|path| {
                        lease_path_existed_at_start(&self.env, worktree, head, path).unwrap()
                    })
                    .collect();
                json!({"changed": changed, "existed": existed})
            }
            Err(error) => json!({"code": error.code(), "message": error.message()}),
        };
        let assert_unchanged = || {
            let after = bytes_under(&self.sandbox);
            let changed: Vec<_> = before
                .keys()
                .chain(after.keys())
                .filter(|path| before.get(*path) != after.get(*path))
                .collect();
            assert!(
                changed.is_empty(),
                "read-only accounting changed {changed:?}"
            );
        };
        assert_unchanged();
        if self.python.is_some() {
            let input = json!({
                "worktree": worktree, "head": head, "baseline": baseline, "scope": [SCOPE],
                "check_existed": check_existed,
            });
            let expected: Value = serde_json::from_slice(
                &self.reference("observe", &serde_json::to_vec(&input).unwrap()),
            )
            .unwrap();
            assert_eq!(expected, result, "v1.7.14 parity for {input}");
            assert_unchanged();
        }
        result
    }
}

fn bytes_under(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn visit(path: &Path, tree: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        let kind = path.symlink_metadata().unwrap().file_type();
        if kind.is_dir() {
            tree.insert(path.to_owned(), None);
            for entry in path.read_dir().unwrap() {
                visit(&entry.unwrap().path(), tree);
            }
        } else if kind.is_symlink() {
            tree.insert(
                path.to_owned(),
                Some(
                    fs::read_link(path)
                        .unwrap()
                        .into_os_string()
                        .into_encoded_bytes(),
                ),
            );
        } else {
            tree.insert(path.to_owned(), Some(fs::read(path).unwrap()));
        }
    }
    let mut tree = BTreeMap::new();
    visit(root, &mut tree);
    tree
}

#[test]
fn accounts_for_linked_worktree_changes_in_git_and_baseline_order() {
    let fixture = Fixture::new();
    for name in [
        "a-commit-delete",
        "z-commit-edit",
        "z-rename-old",
        "staged-once",
        "b-unstaged",
        "m-dirty-delete",
        "old-kept-界",
        "old-revert-z",
        "old-revert-a",
        "clean-unknown",
    ] {
        fs::write(fixture.repo.join(name), b"base\n").unwrap();
    }
    fs::write(fixture.repo.join(".gitignore"), b"ignored\n").unwrap();
    fixture.git(&fixture.repo, &["add", "."]);
    fixture.git(&fixture.repo, &["commit", "-qm", "start"]);
    let linked = fixture.linked();
    let start = fixture.head(&linked);
    fixture.git(
        &linked,
        &["rm", "-q", "old-kept-界", "old-revert-z", "old-revert-a"],
    );

    let lease = fixture.record_start(&linked);
    let deleted = "ff84a28118028762f0f0472b0f1e56fb09d0219241382af2b8ab4bfd004e4443";
    assert_eq!(lease["head_at_start"], start);
    assert_eq!(
        lease["dirty_at_start"],
        json!({
            "old-revert-z": deleted, "old-kept-界": deleted, "old-revert-a": deleted,
        })
    );
    let baseline = [
        ("old-revert-z".into(), deleted.into()),
        ("old-kept-界".into(), deleted.into()),
        ("clean-unknown".into(), UNKNOWN.into()),
        ("old-revert-a".into(), deleted.into()),
    ];
    fs::remove_file(linked.join("a-commit-delete")).unwrap();
    fs::write(linked.join("z-commit-edit"), b"committed edit\n").unwrap();
    fixture.git(
        &linked,
        &[
            "commit",
            "-qm",
            "during lease",
            "--",
            "a-commit-delete",
            "z-commit-edit",
        ],
    );
    fixture.git(
        &linked,
        &[
            "restore",
            "--staged",
            "--worktree",
            "old-revert-z",
            "old-revert-a",
        ],
    );
    fixture.git(&linked, &["mv", "z-rename-old", "a-rename-new"]);
    fs::write(linked.join("staged-once"), b"staged edit\n").unwrap();
    fixture.git(&linked, &["add", "staged-once"]);
    fs::write(linked.join("staged-once"), b"further unstaged edit\n").unwrap();
    fs::write(linked.join("b-unstaged"), b"unstaged edit\n").unwrap();
    fs::remove_file(linked.join("m-dirty-delete")).unwrap();
    fs::write(linked.join("untracked-界.txt"), b"new\n").unwrap();
    fs::write(linked.join("ignored"), b"ignored\n").unwrap();
    fs::write(fixture.repo.join("caller-only"), b"other worktree\n").unwrap();

    let paths = [
        "a-commit-delete",
        "z-rename-old",
        "a-rename-new",
        "untracked-界.txt",
    ];
    let observed = fixture.observe(&linked, Some(&start), Some(&baseline), &paths);
    assert_eq!(
        observed,
        json!({
            "changed": ["a-commit-delete", "z-commit-edit", "a-rename-new", "staged-once", "z-rename-old",
                "b-unstaged", "m-dirty-delete", "untracked-界.txt", "old-revert-z", "clean-unknown", "old-revert-a"],
            "existed": [true, true, false, false],
        })
    );
    assert_eq!(
        fixture.observe(&linked, Some(&start), None, &[]),
        json!({
            "changed": ["a-commit-delete", "z-commit-edit", "a-rename-new", "old-kept-界", "staged-once",
                "z-rename-old", "b-unstaged", "m-dirty-delete", "untracked-界.txt"], "existed": [],
        })
    );
}

#[test]
fn handles_unborn_head_first_commit_and_unavailable_history() {
    let fixture = Fixture::new();
    let root = &fixture.repo;
    fs::write(root.join("z-first"), b"staged\n").unwrap();
    fixture.git(root, &["add", "z-first"]);
    fs::write(root.join("a-untracked"), b"new\n").unwrap();
    assert_eq!(
        fixture.observe(root, None, Some(&[]), &["z-first"]),
        json!({
            "changed": ["z-first", "a-untracked"], "existed": [false],
        })
    );
    fixture.git(root, &["commit", "-qm", "first commit"]);
    assert_eq!(
        fixture.observe(root, None, None, &["z-first"]),
        json!({
            "changed": ["z-first", "a-untracked"], "existed": [false],
        })
    );
    let gone = fixture.observe(root, Some(&"1".repeat(40)), None, &[]);
    assert_eq!(gone["code"], "OAH_GIT_MISSING");
    assert!(
        gone["message"]
            .as_str()
            .unwrap()
            .contains("git failed while listing changes")
    );

    let start = fixture.head(root);
    fixture.git(root, &["symbolic-ref", "HEAD", "refs/heads/unborn"]);
    let gone = fixture.observe(root, Some(&start), None, &[]);
    assert_eq!(gone["code"], "OAH_LEASE_WORKTREE_INVALID");
    assert!(
        gone["message"]
            .as_str()
            .unwrap()
            .contains("HEAD disappeared since lease start")
    );
}

#[test]
fn a_baseline_includes_clean_gitlinks_in_the_inventory() {
    let fixture = Fixture::new();
    let root = &fixture.repo;
    fixture.git(root, &["commit", "-qm", "start", "--allow-empty"]);
    let target = format!("160000,{},gitlink", fixture.head(root));
    fixture.git(root, &["update-index", "--add", "--cacheinfo", &target]);
    fixture.git(root, &["commit", "-qm", "add gitlink"]);
    fs::create_dir(root.join("gitlink")).unwrap();
    let start = fixture.head(root);
    assert_eq!(
        fixture.observe(root, Some(&start), None, &[]),
        json!({
            "changed": [], "existed": [],
        })
    );
    assert_eq!(
        fixture.observe(root, Some(&start), Some(&[]), &[]),
        json!({
            "changed": ["gitlink"], "existed": [],
        })
    );
}

#[test]
fn rejects_paths_that_do_not_name_a_registered_worktree_in_the_repository() {
    let fixture = Fixture::new();
    fixture.git(&fixture.repo, &["commit", "-qm", "start", "--allow-empty"]);
    let linked = fixture.linked();
    let start = fixture.head(&linked);
    let nested = linked.join("nested");
    fs::create_dir(&nested).unwrap();
    let foreign = fixture.sandbox.join("foreign");
    fs::create_dir(&foreign).unwrap();
    fixture.git(&foreign, &["init", "-q", "--template="]);

    let displaced = fixture.sandbox.join("displaced");
    fs::rename(&linked, &displaced).unwrap();
    assert_eq!(fixture.head(&displaced), start);
    for path in [
        &linked,
        &nested,
        &foreign,
        &displaced,
        &displaced.join("nested"),
    ] {
        let invalid = fixture.observe(path, Some(&start), None, &[]);
        assert_eq!(invalid["code"], "OAH_LEASE_WORKTREE_INVALID", "{path:?}");
        assert!(
            invalid["message"]
                .as_str()
                .unwrap()
                .contains("restore that worktree before finishing")
        );
    }
}
