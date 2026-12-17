#![cfg(any(target_os = "macos", target_os = "linux", windows))]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use oah_core::app::{Session, project_open};
use oah_core::paths::{Env, canonical_folder};
use oah_core::project_tools::impact_map_manifest::{Decision, Error, Generator, capture, compare};
use oah_core::project_tools::impact_map_store;
use oah_core::tasks::{CancelToken, NoProgress};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[path = "impact_map_manifest/build_data.rs"]
mod build_data;
#[path = "impact_map_manifest/compatibility.rs"]
mod compatibility;
#[path = "impact_map_manifest/default_branch.rs"]
mod default_branch;
#[path = "impact_map_manifest/live_query.rs"]
mod live_query;
#[path = "impact_map_manifest/revision.rs"]
mod revision;

const LEGACY: Generator = Generator::Oah1_7_14;
const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const NULL: &str = if cfg!(windows) { "nul" } else { "/dev/null" };

struct Repo {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    env: Env,
}

impl Repo {
    fn new(format: &str) -> Option<Self> {
        let scratch = tempfile::tempdir().unwrap();
        let base = canonical_folder(scratch.path()).unwrap();
        let root = base.join("manifest fixture é");
        let home = base.join("home");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&home).unwrap();
        let mut env = Env::new(&base)
            .unwrap()
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("GIT_CONFIG_GLOBAL", NULL)
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .with("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z");
        for key in ["PATH", "TMP", "TEMP", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        let repo = Self {
            _scratch: scratch,
            root,
            env,
        };
        let init = repo.run_git([
            "init",
            "-q",
            "-b",
            "main",
            &format!("--object-format={format}"),
        ]);
        if format == "sha256" && !init.status.success() {
            eprintln!(
                "SHA-256 fixture unavailable: {}",
                String::from_utf8_lossy(&init.stderr)
            );
            return None;
        }
        success(init);
        put(&repo.root, "tracked.txt", b"tracked\n");
        put(&repo.root, "remove.txt", b"remove\n");
        put(&repo.root, ".gitignore", b".oah/tasks/\nignored.txt\n");
        repo.git(["add", "."]);
        repo.git(["commit", "-qm", "fixture"]);
        Some(repo)
    }

    fn run_git(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Output {
        Command::new("git")
            .env_clear()
            .envs(self.env.vars())
            .current_dir(&self.root)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .unwrap()
    }

    fn git(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) {
        success(self.run_git(args));
    }

    fn open(&self, root: &Path, state: Option<&Path>) -> (Session, String) {
        let mut env = self.env.clone();
        if let Some(state) = state {
            env.set("OAH_STATE_DIR", state);
        }
        let session = Session::new(env);
        project_open(&session.ctx(&CancelToken::new(), &NoProgress), root).unwrap();
        let id = session.project().unwrap().id;
        (session, id)
    }

    fn snapshot(&self, root: &Path, state: Option<&Path>) -> Value {
        let (session, id) = self.open(root, state);
        let current = capture(&session.ctx(&CancelToken::new(), &NoProgress), &id, LEGACY).unwrap();
        serde_json::to_value(current).unwrap()
    }
}

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn put(root: &Path, path: &str, bytes: &[u8]) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn key(bytes: &[u8]) -> String {
    let sha: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256:{sha}")
}

fn set_modified(path: &Path, time: std::time::SystemTime) {
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

#[test]
fn binds_selection_refuses_incomplete_inputs_and_ignores_helper_settings() {
    let repo = Repo::new("sha1").unwrap();
    let (session, id) = repo.open(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    assert!(matches!(
        capture(&ctx, "other-selection", LEGACY),
        Err(Error::Selection(impact_map_store::Error::ProjectChanged))
    ));

    put(
        &repo.root,
        ".oah/config.toml",
        b"[impact]\nledger_globs = ['../GATES.md']\n",
    );
    assert_eq!(capture(&ctx, &id, LEGACY).unwrap_err(), Error::Config);
    put(&repo.root, ".oah/config.toml", &vec![b' '; (1 << 20) + 1]);
    assert_eq!(capture(&ctx, &id, LEGACY).unwrap_err(), Error::Limit);
    put(
        &repo.root,
        ".oah/config.toml",
        b"[impact]\ngraph_file = '../outside.json'\n",
    );

    repo.git(["config", "filter.fixture.clean", "exit 42"]);
    repo.git(["config", "filter.fixture.required", "true"]);
    put(&repo.root, ".gitattributes", b"*.txt filter=fixture\n");
    put(&repo.root, "tracked.txt", b"updated\n");
    let first = capture(&ctx, &id, LEGACY).unwrap();
    assert_eq!(first.manifest.dirty["tracked.txt"], key(b"updated\n"));
    assert_eq!(
        compare(&ctx, &id, LEGACY).unwrap().decision,
        Decision::Missing
    );

    repo.git(["config", "include.path", "../outside.gitconfig"]);
    assert_eq!(
        capture(&ctx, &id, LEGACY).unwrap_err(),
        Error::UnsafeGitConfig
    );
    cancel.cancel();
    assert_eq!(capture(&ctx, &id, LEGACY).unwrap_err(), Error::Cancelled);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn excludes_links_and_refuses_to_follow_ledger_parents() {
    use std::os::unix::fs::symlink;

    let repo = Repo::new("sha1").unwrap();
    let outside = repo.env.cwd().join("outside");
    put(&outside, "GATES.md", b"outside");
    fs::remove_file(repo.root.join("tracked.txt")).unwrap();
    symlink(outside.join("GATES.md"), repo.root.join("tracked.txt")).unwrap();
    symlink(outside.join("missing"), repo.root.join("loose-link")).unwrap();
    symlink(&outside, repo.root.join("ledger-dir")).unwrap();
    put(&repo.root, ".oah/tasks/a/placeholder", b"x");
    symlink(
        outside.join("missing"),
        repo.root.join(".oah/tasks/a/GATES.md"),
    )
    .unwrap();
    let fifo = repo.root.join("remove.txt");
    fs::remove_file(&fifo).unwrap();
    success(Command::new("/usr/bin/mkfifo").arg(&fifo).output().unwrap());

    let current = repo.snapshot(&repo.root, None);
    assert_eq!(
        current["manifest"]["dirty"]["tracked.txt"],
        "excluded-symlink"
    );
    assert_eq!(current["manifest"]["dirty"]["remove.txt"], "deleted");
    assert_eq!(
        current["manifest"]["ledgers"][".oah/tasks/a/GATES.md"],
        "excluded-symlink"
    );
    assert_eq!(
        current["manifest"]["untracked"]["loose-link"],
        "excluded-symlink"
    );
    assert_eq!(
        current["manifest"]["excluded_paths"],
        json!([
            ".oah/tasks/a/GATES.md",
            "ledger-dir",
            "loose-link",
            "tracked.txt"
        ])
    );
    assert!(current["inputs"].get("tracked.txt").is_none());
    put(
        &repo.root,
        ".oah/config.toml",
        b"[impact]\nledger_globs = ['ledger-dir/GATES.md']\n",
    );
    let (session, id) = repo.open(&repo.root, None);
    assert_eq!(
        capture(&session.ctx(&CancelToken::new(), &NoProgress), &id, LEGACY).unwrap_err(),
        Error::UnsafePath
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn rejects_a_worktree_changed_between_observations() {
    use std::os::unix::fs::PermissionsExt;

    let mut repo = Repo::new("sha1").unwrap();
    let bin = repo.env.cwd().join("installed-bin");
    put(&bin, "git", r#"#!/bin/sh
for arg in "$@"; do
    if [ "$arg" = status ]; then
        /usr/bin/git "$@" || exit $?
        printf 'edited after status\n' > "$(/usr/bin/dirname "$0")/../manifest fixture é/tracked.txt"
        exit $?
    fi
done
exec /usr/bin/git "$@"
"#.as_bytes());
    fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths([bin, PathBuf::from("/usr/bin")]).unwrap();
    repo.env.set("PATH", path);
    let (session, id) = repo.open(&repo.root, None);
    let result = capture(&session.ctx(&CancelToken::new(), &NoProgress), &id, LEGACY);
    assert_eq!(result.unwrap_err(), Error::ChangedDuringCapture);
}

const ORACLE: &str = r#"
from hashlib import sha256
import json
import os
from pathlib import Path
import sys

assert sys.version_info[:2] == (3, 14)
src = Path(sys.argv[1]).resolve() / 'src'
for name, expected in [
    ('oah/impact/mapstore.py', 'fa185e534d27dbe387e85046bec473ed40c95d7bfa99001489f30a2d04a3277f'),
    ('oah/project_tools_impact.py', '98d38ece65ad0d368bb05d05d9a4b0c30500c1e1d59f7d28a8e5f36a2ace16dc'),
]:
    assert sha256((src / name).read_bytes()).hexdigest() == expected
sys.path.insert(0, str(src))
from oah import __version__, paths, project_tools_impact as impact
from oah.impact import mapstore

assert __version__ == '1.7.14'
root = impact._bind_root(sys.argv[2])
layout = impact._git_layout(root)
if sys.argv[3]:
    os.environ[paths.STATE_ENV] = sys.argv[3]
facts = impact._Facts('status', str(root))
with impact.selected_repository(root, layout, facts) as info:
    env = impact._store_env()
    state = paths.state_dir(info, env)
    path = mapstore.map_path(state, info.root)
    impact._verify_store(state, path, default=not env)
    manifest, inputs = mapstore.take_manifest(root, impact._bounded_settings(root), mapstore._state(path))
    if sys.argv[4] == 'write':
        mapstore._write(path, manifest, inputs, {'files': {}, 'excluded_paths': manifest['excluded_paths']})
    print(json.dumps(dict(manifest=manifest, inputs=inputs)))
"#;

fn oracle(repo: &Repo, checkout: &Path, root: &Path, state: Option<&Path>, write: bool) -> Value {
    let python = std::env::var_os("OAH_IMPACT_PYTHON").unwrap_or_else(|| "python3.14".into());
    let output = Command::new(python)
        .env_clear()
        .envs(repo.env.vars())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(repo.env.cwd())
        .args(["-c", ORACLE])
        .arg(checkout)
        .arg(root)
        .arg(state.map_or(OsStr::new(""), Path::as_os_str))
        .arg(if write { "write" } else { "read" })
        .output()
        .unwrap();
    serde_json::from_slice(&success(output)).unwrap()
}

#[test]
#[ignore = "requires CPython 3.14 and the pinned release checkout via OAH_IMPACT_ORACLE"]
fn matches_pinned_selected_worktree_and_validates_the_released_writer_record() {
    let checkout = PathBuf::from(std::env::var_os("OAH_IMPACT_ORACLE").unwrap());
    let head = success(
        Command::new("git")
            .arg("-C")
            .arg(&checkout)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap(),
    );
    assert_eq!(std::str::from_utf8(&head).unwrap().trim(), PIN);
    for format in ["sha1", "sha256"] {
        let Some(repo) = Repo::new(format) else {
            continue;
        };
        let check = |name, root: &Path, state: Option<&Path>, write| {
            let expected = oracle(&repo, &checkout, root, state, write);
            let actual = repo.snapshot(root, state);
            assert_eq!(actual, expected, "{format} {name}");
            eprintln!("matched {format} {name}");
        };
        check("clean", &repo.root, None, false);
        let linked = repo.env.cwd().join("linked fixture 한글");
        repo.git([
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--detach"),
            linked.as_os_str(),
        ]);
        check("linked clean", &linked, None, false);
        repo.git(["pack-refs", "--all"]);
        repo.git(["repack", "-adq"]);
        check("packed HEAD ref and commit object", &repo.root, None, false);

        repo.git(["config", "core.trustctime", "false"]);
        let tracked = repo.root.join("tracked.txt");
        let modified = fs::metadata(&tracked).unwrap().modified().unwrap();
        put(&repo.root, "tracked.txt", b"changed\n");
        set_modified(&tracked, modified);
        set_modified(&repo.root.join(".git/index"), modified);
        check("racy index timestamp", &repo.root, None, false);

        put(&repo.root, "tracked.txt", b"staged\n");
        repo.git(["add", "tracked.txt"]);
        check("staged only", &repo.root, None, false);
        put(&repo.root, "tracked.txt", b"staged and dirty\r\n");
        fs::remove_file(repo.root.join("remove.txt")).unwrap();
        put(&repo.root, "untracked 한글.txt", b"\0binary");
        put(&repo.root, "ignored.txt", b"excluded by git");
        put(&repo.root, ".git/info/exclude", b"local-ignore.txt\n");
        put(&repo.root, "local-ignore.txt", b"excluded by Git info");
        put(&repo.root, "intent.txt", b"intent to add");
        repo.git(["add", "-N", "intent.txt"]);
        check("dirty, deleted and untracked", &repo.root, None, false);

        let state = repo.root.join("runtime state");
        put(&state, "untracked-state.txt", b"excluded state");
        put(&state, "staged-state.txt", b"staged state");
        repo.git(["add", "runtime state/staged-state.txt"]);
        put(&state, "staged-state.txt", b"dirty state");
        put(
            &repo.root,
            "runtime state sibling/keep.txt",
            b"included sibling",
        );
        check(
            "state exclusions with raw index",
            &repo.root,
            Some(&state),
            false,
        );
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let alias = repo.env.cwd().join("state alias");
            std::os::unix::fs::symlink(&state, &alias).unwrap();
            check("trusted state alias", &repo.root, Some(&alias), false);
        }

        put(&repo.root, ".oah/config.toml", b"[impact]\nmin_needle = 5\nkinds = [['doc', ['**/*.md']]]\nsql_dialect = 'sqlite'\nledger_globs = ['.oah/tasks/**/G[Aa]TES.md']\n");
        put(&repo.root, ".oah/tasks/a/b/GATES.md", b"first\n");
        put(&repo.root, ".oah/tasks/a/GaTES.md", b"second\n");
        check(
            "custom config, ignored recursive ledgers and released map",
            &repo.root,
            Some(&state),
            true,
        );
        let (session, id) = repo.open(&repo.root, Some(&state));
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);
        assert_eq!(
            compare(&ctx, &id, LEGACY).unwrap().decision,
            Decision::Fresh
        );
        assert_eq!(
            compare(
                &ctx,
                &id,
                Generator::Rust {
                    revision: "fixture-v1"
                }
            )
            .unwrap()
            .decision,
            Decision::ToolChanged
        );
        put(&repo.root, ".oah/tasks/a/b/GATES.md", b"changed\n");
        check("ledger edit", &repo.root, Some(&state), false);
        assert_eq!(
            compare(&ctx, &id, LEGACY).unwrap().decision,
            Decision::Changed("ledgers changed".into())
        );
        let saved = compare(&ctx, &id, LEGACY).unwrap().saved.path;
        let mut obsolete: Value = serde_json::from_slice(&fs::read(&saved).unwrap()).unwrap();
        obsolete["schema"] = json!(1);
        fs::write(saved, serde_json::to_vec(&obsolete).unwrap()).unwrap();
        assert_eq!(
            compare(&ctx, &id, LEGACY).unwrap().decision,
            Decision::OlderFormat
        );

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use std::os::unix::fs::symlink;

            fs::remove_file(&tracked).unwrap();
            symlink(repo.env.cwd().join("unavailable target"), &tracked).unwrap();
            symlink(&tracked, repo.root.join("untracked-link")).unwrap();
            fs::create_dir_all(repo.root.join(".oah/tasks/c")).unwrap();
            symlink(&tracked, repo.root.join(".oah/tasks/c/GATES.md")).unwrap();
            success(
                Command::new("/usr/bin/mkfifo")
                    .arg(repo.root.join("remove.txt"))
                    .output()
                    .unwrap(),
            );
            check(
                "tracked and untracked links, ledger link and FIFO",
                &repo.root,
                Some(&state),
                false,
            );
        }
    }
}
