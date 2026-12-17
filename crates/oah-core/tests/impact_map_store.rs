#![cfg(any(target_os = "macos", target_os = "linux", windows))]

#[allow(dead_code)]
#[path = "../src/review/json.rs"]
mod canonical_json;
#[allow(dead_code)]
#[path = "../src/project_tools/impact_map_validate.rs"]
mod impact_map_validate;
#[path = "../src/project_tools/wiki_state_decode.rs"]
mod wiki_state_decode;

use impact_map_validate::{Decision, ExpectedManifest, ManifestKind, MapRead, validate};
use oah_core::Coded;
use oah_core::app::{Session, project_open};
use oah_core::paths::{Env, canonical_folder};
use oah_core::project_tools::impact_map_store::{
    Acquired, Error, MAP_LIMIT, Observation, StoreSource, read,
};
use oah_core::tasks::{CancelToken, NoProgress};
use serde_json::{Map, Value, json};
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[path = "impact_map_store/publication.rs"]
mod publication;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";

struct Repo {
    _scratch: tempfile::TempDir,
    env: Env,
    root: PathBuf,
    linked: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let base = canonical_folder(scratch.path()).unwrap();
        let root = base.join("ordinary repo é");
        let linked = base.join("linked repo 한글");
        let home = base.join("profile");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&home).unwrap();
        let mut env = Env::new(&base)
            .unwrap()
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "nul" } else { "/dev/null" },
            );
        for name in ["PATH", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "TMP", "TEMP"] {
            if let Some(value) = std::env::var_os(name) {
                env.set(name, value);
            }
        }
        let repo = Self {
            _scratch: scratch,
            env,
            root,
            linked,
        };
        repo.git(["init", "-q", "-b", "main"]);
        repo.git(["commit", "-q", "--allow-empty", "-m", "fixture"]);
        repo.add_linked(&repo.linked);
        repo
    }

    fn add_linked(&self, path: &Path) {
        self.git([
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--detach"),
            path.as_os_str(),
        ]);
    }

    fn git(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) {
        let output = Command::new("git")
            .env_clear()
            .envs(self.env.vars())
            .current_dir(&self.root)
            .args([
                "-c",
                "user.name=Impact Test",
                "-c",
                "user.email=fixture@invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn select(&self, root: &Path, state: Option<&Path>) -> (Session, String) {
        let mut env = self.env.clone();
        if let Some(state) = state {
            env.set("OAH_STATE_DIR", state);
        }
        let session = Session::new(env);
        let id = select(&session, root);
        (session, id)
    }

    fn acquire(&self, root: &Path, state: Option<&Path>) -> Result<Acquired, Error> {
        let (session, id) = self.select(root, state);
        read(&session, &id)
    }
}

fn select(session: &Session, root: &Path) -> String {
    let cancel = CancelToken::new();
    project_open(&session.ctx(&cancel, &NoProgress), root)
        .unwrap()
        .id
}

fn digest(value: &Value) -> String {
    canonical_json::sha256_hex(canonical_json::canonical(value).as_bytes())
}

fn map_record(worktree: &str) -> (Vec<u8>, Map<String, Value>) {
    let manifest = json!({
        "head": HEAD, "worktree": worktree, "tool": "tool-a", "index": "index-a",
        "ledgers": [], "config": null, "dirty": {}, "untracked": [], "excluded_paths": [],
    });
    let data = json!({ "files": { "test.rs": "blob:one" }, "excluded_paths": [], "db": null });
    let stored = json!({
        "schema": 2, "commit": HEAD, "tool": "tool-a", "manifest": manifest, "inputs": {},
        "manifest_digest": digest(&manifest), "result": digest(&data), "data": data,
        "updated_at": "2026-12-15T04:00:00+00:00",
    });
    (
        serde_json::to_vec(&stored).unwrap(),
        manifest.as_object().unwrap().clone(),
    )
}

fn judge(acquired: &Acquired, manifest: &Map<String, Value>) -> impact_map_validate::Judgment {
    let read = match &acquired.observation {
        Observation::Missing => MapRead::Missing,
        Observation::Unreadable => MapRead::Unreadable,
        Observation::Bytes(bytes) => MapRead::Bytes(bytes),
    };
    validate(
        read,
        ExpectedManifest::new(manifest, ManifestKind::Worktree).unwrap(),
        MAP_LIMIT,
    )
}

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn macos_linked_worktrees(repo: &Repo) -> Vec<PathBuf> {
    [
        "aux",
        "con",
        "nul",
        "com1",
        "lpt1.d",
        "a|b",
        "x<y",
        "q\"r",
        "zw\u{200d}j",
        "Aux.backup",
        "plain-name",
    ]
    .into_iter()
    .map(|name| {
        let path = repo.env.cwd().join(name);
        repo.add_linked(&path);
        assert!(repo.root.join(".git/worktrees").join(name).is_dir());
        path
    })
    .collect()
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn macos_linked_worktrees_read_saved_maps() {
    let repo = Repo::new();
    for root in macos_linked_worktrees(&repo) {
        let missing = repo
            .acquire(&root, None)
            .unwrap_or_else(|error| panic!("{root:?}: {error:?}"));
        assert_eq!(missing.observation, Observation::Missing, "{root:?}");
        let (bytes, manifest) = map_record(&missing.worktree_digest);
        put(&missing.path, &bytes);
        let saved = repo.acquire(&root, None).unwrap();
        assert_eq!(saved.observation, Observation::Bytes(bytes), "{root:?}");
        assert_eq!(judge(&saved, &manifest).decision(), &Decision::Fresh);
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn macos_linked_worktree_admin_symlinks_are_refused() {
    use std::os::unix::fs::symlink;

    let repo = Repo::new();
    let root = repo.env.cwd().join("a|b");
    repo.add_linked(&root);
    let (session, id) = repo.select(&root, None);
    assert!(read(&session, &id).is_ok());

    let admin = repo.root.join(".git/worktrees/a|b");
    let moved = repo.env.cwd().join("moved admin");
    fs::rename(&admin, &moved).unwrap();
    symlink(&moved, &admin).unwrap();
    assert_eq!(read(&session, &id).unwrap_err(), Error::GitLayout);
}

#[test]
fn native_paths_and_selection() {
    let repo = Repo::new();
    let (session, ordinary_id) = repo.select(&repo.root, None);
    assert_eq!(
        read(&session, "not-selected").unwrap_err(),
        Error::ProjectChanged
    );
    let ordinary = read(&session, &ordinary_id).unwrap();
    let linked_id = select(&session, &repo.linked);
    assert_eq!(
        read(&session, &ordinary_id).unwrap_err(),
        Error::ProjectChanged
    );
    let linked = read(&session, &linked_id).unwrap();
    let base = repo.root.join(".git/oah");
    assert_eq!(ordinary.source, StoreSource::GitCommonDir);
    assert_eq!(ordinary.path.parent().unwrap(), base.join("impact/maps"));
    assert_eq!(ordinary.path.parent(), linked.path.parent());
    assert_ne!(ordinary.worktree_digest, linked.worktree_digest);
    assert_ne!(ordinary.path, linked.path);
    assert_eq!(ordinary.observation, Observation::Missing);
    assert_eq!(linked.observation, Observation::Missing);
    assert!(!base.exists());
    let override_path = repo.env.cwd().join("approved outside state");
    let moved = repo.acquire(&repo.linked, Some(&override_path)).unwrap();
    assert_eq!(moved.source, StoreSource::Environment);
    assert_eq!(
        moved.path.parent().unwrap(),
        override_path.join("impact/maps")
    );
    assert_eq!(moved.path.file_name(), linked.path.file_name());
    assert_eq!(moved.observation, Observation::Missing);
    assert!(!override_path.exists());
    assert_eq!(
        repo.acquire(&repo.root, Some(Path::new("relative")))
            .unwrap_err()
            .code(),
        "OAH_PROJECT_TOOLS_UNSAFE_STORE",
    );
    assert_eq!(
        repo.acquire(&repo.root, Some(Path::new(""))).unwrap().path,
        ordinary.path,
    );
}

#[test]
fn acquired_bytes_survive_replacement_and_generate_the_summary() {
    let repo = Repo::new();
    let locate = repo.acquire(&repo.root, None).unwrap();
    let (bytes, manifest) = map_record(&locate.worktree_digest);
    put(&locate.path, &bytes);
    let acquired = repo.acquire(&repo.root, None).unwrap();
    fs::remove_file(&locate.path).unwrap();
    put(&locate.path, b"replacement");
    let judgment = judge(&acquired, &manifest);
    assert_eq!(judgment.decision(), &Decision::Fresh);
    let summary = serde_json::to_value(judgment.status_summary().unwrap()).unwrap();
    assert_eq!(summary["commit"], HEAD);
    assert_eq!(summary["files"], 1);
    assert_eq!(summary["includes_uncommitted"], false);
    assert_eq!(summary["updated_at"], "2026-12-15T04:00:00+00:00");
    let replacement = repo.acquire(&repo.root, None).unwrap();
    assert_eq!(
        judge(&replacement, &manifest).decision(),
        &Decision::Unreadable
    );
    let oversized = fs::File::create(&locate.path).unwrap();
    oversized.set_len((MAP_LIMIT + 1) as u64).unwrap();
    drop(oversized);
    let oversized = repo.acquire(&repo.root, None).unwrap();
    assert_eq!(oversized.observation, Observation::Unreadable);
}

#[test]
fn a_checkout_pointer_cannot_change_the_selected_common_dir() {
    let repo = Repo::new();
    let (session, id) = repo.select(&repo.linked, None);
    assert!(read(&session, &id).is_ok());
    let other = repo.env.cwd().join("other/.git/worktrees/linked");
    fs::create_dir_all(&other).unwrap();
    put(
        &repo.linked.join(".git"),
        format!("gitdir: {}\n", other.display()).as_bytes(),
    );
    assert_eq!(read(&session, &id).unwrap_err(), Error::RootMismatch);
}

#[test]
fn rejects_wrong_entry_types_including_lock_when_maps_are_missing() {
    let repo = Repo::new();
    let location = repo.acquire(&repo.root, None).unwrap();
    let state = repo.root.join(".git/oah");
    let impact = state.join("impact");
    let maps = impact.join("maps");
    let lock = impact.join(".lock");
    for path in [&state, &impact, &maps] {
        put(path, b"file where a folder belongs");
        assert_eq!(
            repo.acquire(&repo.root, None).unwrap_err(),
            Error::UnsafeStore
        );
        fs::remove_file(path).unwrap();
    }
    fs::create_dir(&lock).unwrap();
    assert_eq!(
        repo.acquire(&repo.root, None).unwrap_err(),
        Error::UnsafeStore
    );
    fs::remove_dir(&lock).unwrap();
    fs::create_dir_all(&location.path).unwrap();
    assert_eq!(
        repo.acquire(&repo.root, None).unwrap_err(),
        Error::UnsafeStore
    );
    fs::remove_dir(&location.path).unwrap();
    put(&lock, b"writer held or left this file");
    assert_eq!(
        repo.acquire(&repo.root, None).unwrap().observation,
        Observation::Missing
    );
    assert_eq!(fs::read(&lock).unwrap(), b"writer held or left this file");
}

#[cfg(unix)]
#[test]
fn child_links_are_refused_and_trusted_override_alias_is_resolved() {
    use std::os::unix::fs::symlink;
    let repo = Repo::new();
    let location = repo.acquire(&repo.root, None).unwrap();
    let target = repo.env.cwd().join("target");
    fs::create_dir(&target).unwrap();
    let state = repo.root.join(".git/oah");
    let impact = state.join("impact");
    let maps = impact.join("maps");
    for path in [
        &state,
        &impact,
        &maps,
        &location.path,
        &impact.join(".lock"),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(&target, path).unwrap();
        assert_eq!(
            repo.acquire(&repo.root, None).unwrap_err(),
            Error::UnsafeStore,
            "{path:?}"
        );
        fs::remove_file(path).unwrap();
    }
    let alias = repo.env.cwd().join("trusted alias");
    symlink(&target, &alias).unwrap();
    let acquired = repo.acquire(&repo.root, Some(&alias)).unwrap();
    assert_eq!(acquired.path.parent().unwrap(), target.join("impact/maps"));
}

#[cfg(windows)]
#[test]
fn windows_dos_and_verbatim_paths_and_junctions() {
    let repo = Repo::new();
    let base = repo.env.cwd().join("approved state");
    fs::create_dir(&base).unwrap();
    let dos = repo.acquire(&repo.linked, Some(&base)).unwrap();
    let alternate = PathBuf::from(format!(r"\\?\{}", base.display()));
    let verbatim = repo.acquire(&repo.linked, Some(&alternate)).unwrap();
    assert_eq!(verbatim.source.as_str(), "OAH_STATE_DIR");
    assert_eq!(
        verbatim.path,
        alternate
            .join("impact")
            .join("maps")
            .join(dos.path.file_name().unwrap())
    );
    let (bytes, manifest) = map_record(&dos.worktree_digest);
    put(&dos.path, &bytes);
    let seen = repo.acquire(&repo.linked, Some(&alternate)).unwrap();
    let summary = serde_json::to_value(judge(&seen, &manifest).status_summary().unwrap()).unwrap();
    assert_eq!(summary["files"].as_u64(), Some(1));
    assert_eq!(summary["includes_uncommitted"].as_bool(), Some(false));
    for path in [r"C:state", r"\state"] {
        assert_eq!(
            repo.acquire(&repo.root, Some(Path::new(path))).unwrap_err(),
            Error::UnsafeStore
        );
    }
    let alias = repo.env.cwd().join("state alias");
    junction::create(&base, &alias).unwrap();
    assert_eq!(
        repo.acquire(&repo.linked, Some(&alias)).unwrap().path,
        dos.path
    );
    let lock = base.join("impact").join(".lock");
    junction::create(&base, &lock).unwrap();
    assert_eq!(
        repo.acquire(&repo.linked, Some(&alias)).unwrap_err(),
        Error::UnsafeStore
    );
    junction::delete(&lock).unwrap();
    junction::delete(&alias).unwrap();
}

const ORACLE: &str = r#"
from hashlib import sha256
import json
import os
from pathlib import Path
import sys

assert sys.version_info[:2] == (3, 14)
sys.stdin.reconfigure(encoding='utf-8')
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

def observe(root, state, current):
    os.environ.pop(paths.STATE_ENV, None)
    if state is not None:
        os.environ[paths.STATE_ENV] = state
    root = impact._bind_root(root)
    layout = impact._git_layout(root)
    try:
        facts = impact._Facts('status', str(root))
        with impact.selected_repository(root, layout, facts) as info:
            env = impact._store_env()
            base = paths.state_dir(info, env)
            path = mapstore.map_path(base, info.root)
            impact._verify_store(base, path, default=not env)
            key = sha256(str(info.root.resolve()).encode('utf-8')).hexdigest()
            stored, reason, _ = mapstore._judge(path, current)
            summary = None
            if stored is not None:
                summary = impact._map_summary(mapstore._info(stored, path, 'fresh'), stored)
            return dict(path=str(path), source=paths.STATE_ENV if env else 'git-common-dir',
                        worktree_digest=key, reason=reason, summary=summary)
    except impact.ProjectToolsError as e:
        return dict(code=e.code)

print(json.dumps([observe(*case) for case in json.load(sys.stdin)]))
"#;

#[test]
#[ignore = "requires CPython 3.14 and the pinned release checkout via OAH_IMPACT_ORACLE"]
fn path_state_and_summary_match_the_pinned_release() {
    let checkout = std::env::var_os("OAH_IMPACT_ORACLE").unwrap();
    let head = Command::new("git")
        .arg("-C")
        .arg(&checkout)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(head.status.success());
    assert_eq!(std::str::from_utf8(&head.stdout).unwrap().trim(), PIN);
    let repo = Repo::new();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let linked = macos_linked_worktrees(&repo);
    #[cfg(windows)]
    let linked: [PathBuf; 0] = [];
    let outside = repo.env.cwd().join("approved state");
    let bad = repo.env.cwd().join("bad-lock-state");
    let malformed = repo.env.cwd().join("invalid-json-state");
    fs::create_dir_all(bad.join("impact/.lock")).unwrap();
    for (root, state, valid) in [
        (&repo.root, None, true),
        (&repo.linked, Some(outside.as_path()), true),
        (&repo.linked, Some(malformed.as_path()), false),
    ]
    .into_iter()
    .chain(linked.iter().map(|root| (root, None, true)))
    {
        let location = repo.acquire(root, state).unwrap();
        let (bytes, _) = map_record(&location.worktree_digest);
        put(&location.path, if valid { &bytes } else { b"invalid JSON" });
    }
    let mut inputs = Vec::new();
    let mut expected = Vec::new();
    for (root, state) in [
        (&repo.root, None),
        (&repo.linked, None),
        (&repo.linked, Some(outside.as_path())),
        (&repo.linked, Some(malformed.as_path())),
        (&repo.root, Some(bad.as_path())),
        (&repo.root, Some(Path::new("relative"))),
    ]
    .into_iter()
    .chain(linked.iter().map(|root| (root, None)))
    {
        let acquired = repo.acquire(root, state);
        let identity = acquired
            .as_ref()
            .ok()
            .map(|map| map.worktree_digest.as_str())
            .unwrap_or("");
        let (_, manifest) = map_record(identity);
        inputs.push(json!([root, state, manifest]));
        expected.push(match acquired {
            Ok(acquired) => {
                let judged = judge(&acquired, &manifest);
                json!({
                    "path": acquired.path, "source": acquired.source.as_str(),
                    "worktree_digest": acquired.worktree_digest, "reason": judged.decision().reason(),
                    "summary": judged.status_summary(),
                })
            }
            Err(error) => json!({ "code": error.code() }),
        });
    }
    let mut python = Command::new("python3.14")
        .env_clear()
        .envs(repo.env.vars())
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(checkout)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    python
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&inputs).unwrap())
        .unwrap();
    let output = python.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&output.stdout).unwrap(),
        expected
    );
}
