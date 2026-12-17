use std::fs::{self, File};
use std::io::Write;
use std::process::{Command, Stdio};

use super::*;
use crate::app::{Session, project_open};
use crate::paths::{Env, canonical_folder, find_git};
use crate::project_tools::wiki_ollama_metadata::ListedModel;
use crate::project_tools::{
    wiki_build_lock, wiki_generation_mirror, wiki_source_snapshot as source,
};
use crate::tasks::{CancelToken, NoProgress};

#[cfg(windows)]
#[path = "../windows_fixture_owner.rs"]
pub(super) mod fixture_owner;

const WIKI: &str = "docs/wiki";
const ESCAPES: &str = "위키/🦀\x7f\x1f\n\r\t\x08\x0c\"\\/ , : \u{2028}";

pub(super) fn model() -> CheckedModel<'static> {
    CheckedModel {
        version: "1".into(),
        model: ListedModel {
            name: "embed",
            resolved: "embed:latest".into(),
            digest: "sha256:abc".into(),
        },
        dimensions: 768,
    }
}

#[test]
fn released_fingerprint_vectors_cover_python_separators_and_utf16_escapes() {
    let mut model = model();
    assert_eq!(
        fingerprint(WIKI, &"1".repeat(64), &model),
        "25e8289f2cb5c02ce698dd52017dc4c567f7237afba5d32f6904adf7e6d7ac25"
    );
    model.dimensions = 1024;
    model.model.digest = "s☃".into();
    assert_eq!(
        fingerprint(ESCAPES, &"2".repeat(64), &model),
        "c5a743bedfcfcf1bdd4d1983463d3c556b3698c5f2c41de08b6228f48c6664e8"
    );
}

fn private_dir(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    }
    #[cfg(windows)]
    crate::fsx::create_test_private_directory(path).unwrap();
}

pub(super) fn write_private_fixture(path: &Path, bytes: &[u8]) {
    #[cfg(windows)]
    match crate::fsx::create_test_private_file(path) {
        Ok(mut file) => {
            file.write_all(bytes).unwrap();
            return;
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => panic!("cannot create private fixture {path:?}: {err}"),
    }
    fs::write(path, bytes).unwrap();
}

pub(super) struct Fixture {
    pub(super) session: Session,
    pub(super) state: File,
    root: PathBuf,
    pub(super) index: PathBuf,
    pub(super) id: String,
    _temp: tempfile::TempDir,
}

fn git(env: &Env, worktree: &Path, args: &[&str]) {
    let result = Command::new(find_git(env).unwrap())
        .env_clear()
        .envs(env.vars())
        .current_dir(worktree)
        .args([
            "-c",
            "user.name=Build",
            "-c",
            "user.email=build@invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

impl Fixture {
    pub(super) fn new() -> Self {
        #[cfg(target_os = "macos")]
        let temp = tempfile::Builder::new()
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir()
            .unwrap();
        #[cfg(windows)]
        let temp = tempfile::tempdir().unwrap();
        let base = canonical_folder(temp.path()).unwrap();
        let worktree = base.join("worktree");
        let home = base.join("home");
        let root = base.join("state");
        for path in [&worktree, &home, &root, &root.join("wiki-index")] {
            private_dir(path);
        }
        let mut env = Env::new(&base)
            .unwrap()
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "nul" } else { "/dev/null" },
            )
            .with("OAH_STATE_DIR", base.join("project-state"));
        for name in [
            "PATH",
            "SYSTEMROOT",
            "SYSTEMDRIVE",
            "WINDIR",
            "PATHEXT",
            "TMP",
            "TEMP",
        ] {
            if let Some(value) = std::env::var_os(name) {
                env.set(name, value);
            }
        }
        git(
            &env,
            &worktree,
            &["init", "-q", "--template=", "--object-format=sha1"],
        );
        let wiki = worktree.join(WIKI);
        fs::create_dir_all(&wiki).unwrap();
        fs::write(wiki.join("first.md"), b"one").unwrap();
        fs::write(wiki.join("second.md"), b"two").unwrap();
        git(&env, &worktree, &["add", "--", WIKI]);
        git(&env, &worktree, &["commit", "-qm", "notes"]);
        let session = Session::new(env);
        let id = project_open(&session.ctx(&CancelToken::new(), &NoProgress), &worktree)
            .unwrap()
            .id;
        let index = root.join("wiki-index").join(&id);
        private_dir(&index);
        Self {
            session,
            state: open_state(&root).unwrap(),
            root,
            index,
            id,
            _temp: temp,
        }
    }

    pub(super) fn snapshot(&self, exclude: &[String]) -> Snapshot {
        source::read(
            &self.session.ctx(&CancelToken::new(), &NoProgress),
            &self.id,
            &source::Selection::new(WIKI, exclude).unwrap(),
            None,
            RELEASED_LIMITS,
        )
        .unwrap()
    }

    pub(super) fn lock(&self) -> Guard<'_> {
        wiki_build_lock::acquire(&self.state, &self.id).unwrap()
    }

    pub(super) fn plan<'a>(
        &self,
        guard: &'a Guard<'_>,
        source: &'a Snapshot,
        rebuild: bool,
    ) -> Plan<'a> {
        prepare(guard, &self.root, source, &model(), rebuild).unwrap()
    }

    fn mirror(&self, plan: &Plan<'_>, source: &Snapshot) -> Value {
        assert_eq!(plan.decision, Decision::Fresh);
        let prepared = wiki_generation_mirror::prepare(
            &self.session.ctx(&CancelToken::new(), &NoProgress),
            source,
            plan.checked_path().unwrap(),
            123,
        )
        .unwrap();
        assert_eq!(
            prepared.directory().stamp().unwrap(),
            plan.folder.stamp().unwrap()
        );
        plan.checked_path().unwrap();
        prepared.manifest().clone()
    }

    fn write(&self, name: &str, value: &Value) {
        write_private_fixture(&self.index.join(name), &serde_json::to_vec(value).unwrap());
    }

    pub(super) fn make_current(&self, guard: &Guard<'_>, source: &Snapshot) -> Value {
        let plan = self.plan(guard, source, false);
        let manifest = self.mirror(&plan, source);
        let record = json!({
            "schema": 1, "rule": RULE, "generation": plan.path.file_name().unwrap().to_str().unwrap(),
            "fingerprint": plan.fingerprint, "worktree": source.worktree, "commit": source.commit,
            "wiki_dir": source.wiki_dir, "exclude": source.exclude, "manifest_digest": manifest["digest"],
            "files": source.entries.len(), "bytes": source.total_bytes,
            "model": {"name": "embed", "resolved": "embed:latest", "digest": "sha256:abc", "dimensions": 768},
        });
        self.write("current.json", &record);
        record
    }
}

fn pending(source: &Snapshot, name: &str) -> Value {
    json!({
        "schema": 1, "generation": name, "fingerprint": fingerprint(WIKI, &source.digest, &model()),
        "commit": source.commit, "wiki_dir": WIKI, "exclude": [], "files": source.entries.len(),
        "manifest_digest": source.digest, "attempts": 3, "done": [], "phase": "mirror",
    })
}

#[test]
fn commit_only_changes_keep_the_key_and_selection_or_model_changes_do_not() {
    let f = Fixture::new();
    let original = f.snapshot(&[]);
    let key = fingerprint(WIKI, &original.digest, &model());
    git(
        f.session.env(),
        &original.worktree,
        &["commit", "--allow-empty", "-qm", "same notes"],
    );
    let same = f.snapshot(&[]);
    assert_ne!(original.commit, same.commit);
    assert_eq!(key, fingerprint(WIKI, &same.digest, &model()));
    let fewer = f.snapshot(&["second.md".into()]);
    assert_eq!(fewer.entries.len(), 1);
    assert_ne!(key, fingerprint(WIKI, &fewer.digest, &model()));
    assert_ne!(key, fingerprint("other", &same.digest, &model()));
    let mut other = model();
    other.model.name = "alias";
    other.version = "another".into();
    assert_eq!(key, fingerprint(WIKI, &same.digest, &other));
    other.model.resolved = "another:latest".into();
    assert_ne!(key, fingerprint(WIKI, &same.digest, &other));
    let mut other = model();
    other.model.digest.push('1');
    assert_ne!(key, fingerprint(WIKI, &same.digest, &other));
    let mut other = model();
    other.dimensions += 1;
    assert_ne!(key, fingerprint(WIKI, &same.digest, &other));
}

#[test]
#[ignore = "requires CPython 3.14.4 and the published 1.7.14 commit in local Git"]
fn compare_with_the_actual_pinned_python_fingerprint() {
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let key = &source.digest;
    let mut cases = Vec::new();
    let mut native = Vec::new();
    let mut push = |dir: &str, digest: &str, commit: &str, model: &CheckedModel<'_>| {
        cases.push(json!([
            dir,
            digest,
            commit,
            model.model.resolved,
            model.model.digest,
            model.dimensions
        ]));
        native.push(fingerprint(dir, digest, model));
    };
    push(WIKI, key, &source.commit, &model());
    git(
        f.session.env(),
        &source.worktree,
        &["commit", "--allow-empty", "-qm", "same notes"],
    );
    let same = f.snapshot(&[]);
    assert_ne!(same.commit, source.commit);
    push(WIKI, &same.digest, &same.commit, &model());
    let fewer = f.snapshot(&["second.md".into()]);
    push(WIKI, &fewer.digest, &fewer.commit, &model());
    let mut other = model();
    other.model.resolved = "different:tag".into();
    push(WIKI, key, &same.commit, &other);
    other = model();
    other.model.digest = "s☃".into();
    push(WIKI, key, &same.commit, &other);
    other = model();
    other.dimensions = 1024;
    push(WIKI, key, &same.commit, &other);
    push(ESCAPES, key, &same.commit, &other);
    push("한글/🦀", key, &same.commit, &model());

    let mut child = Command::new("python3.14")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(f.root.with_file_name("release.zip"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&cases).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let released: Vec<String> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(native, released);
    assert_eq!(released[0], released[1]);
    assert!(released[2..].iter().all(|digest| digest != &released[0]));
    eprintln!(
        "1.7.14 _fingerprint matched all {} inputs: {released:?}",
        released.len()
    );
}

const ORACLE: &str = r#"
import sys, json, hashlib, pathlib, subprocess, zipfile
archive = pathlib.Path(sys.argv[1])
source = "src/oah/project_tools_wiki_index.py"
release = "a02ace8a61a86562eced2d32a093739584f47150"
assert sys.implementation.name == "cpython" and sys.version_info[:3] == (3, 14, 4)
git = ["git", "--no-replace-objects", "--no-optional-locks", "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
blob = subprocess.check_output([*git, "cat-file", "blob", f"{release}:{source}"])
assert hashlib.sha256(blob).hexdigest() == "e2f50ba99a6e4e35ccaa4bd18f9e743d4e0c7500c8c11b6d9561e4cc469f7b1f"
subprocess.run([*git, "archive", "--format=zip", "-o", archive, release, "src/oah"], check=True)
with zipfile.ZipFile(archive) as z:
    assert z.comment.decode() == release
    data = z.read(source)
assert data == blob
sys.path.insert(0, str(archive / "src"))
from oah import project_tools_wiki_index as wiki
assert pathlib.Path(wiki.__file__) == archive / source
digests = []
for directory, digest, commit, resolved, tag, dimensions in json.load(sys.stdin.buffer):
    snapshot = wiki._Snapshot(commit, directory, "sha1", (), digest, 0, {}, ())
    model = wiki._Model("embed", resolved, tag, dimensions)
    digests.append(wiki._fingerprint(snapshot, model))
print(json.dumps(digests))
"#;

#[test]
fn reserve_once_then_hand_the_same_private_directory_to_the_mirror() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    use crate::project_tools::wiki_active_generation::valid_generation_name;
    let f = Fixture::new();
    let snapshot = f.snapshot(&[]);
    let lock = f.lock();
    let plan = f.plan(&lock, &snapshot, false);
    assert_eq!(plan.decision, Decision::Fresh);
    assert_eq!(plan.pending, PendingAction::Write);
    assert!(plan.discard.is_none());
    let path = plan.checked_path().unwrap();
    assert!(valid_generation_name(
        path.file_name().unwrap().to_str().unwrap()
    ));
    assert_eq!(path.parent().unwrap(), f.index.join("generations"));
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(path).unwrap().count(), 0);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), rustix::process::geteuid().as_raw());
    }
    let manifest = f.mirror(&plan, &snapshot);
    let note = manifest["entries"][0]["id"].as_str().unwrap();
    assert_eq!(
        fs::read(path.join("mirror").join(format!("{note}.md"))).unwrap(),
        b"one"
    );
    assert_eq!(manifest["digest"], snapshot.digest);
    assert!(!f.index.join("pending.json").exists());
    assert!(!f.index.join("current.json").exists());
    assert!(matches!(
        wiki_build_lock::acquire(&f.state, &f.id),
        Err(wiki_build_lock::Error::Busy)
    ));
}

#[test]
fn reuse_precedes_resume_but_rebuild_resumes_a_verified_earlier_commit() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let active = f.make_current(&lock, &source);
    let original = f
        .index
        .join("generations")
        .join(active["generation"].as_str().unwrap());
    let old_bytes = fs::read(original.join("manifest.json")).unwrap();
    let clean = f.plan(&lock, &source, false);
    assert_eq!(clean.decision, Decision::Reuse);
    assert_eq!(clean.pending, PendingAction::Keep);
    assert!(clean.discard.is_none());
    assert!(!f.index.join("pending.json").exists());
    let rebuild = f.plan(&lock, &source, true);
    assert_ne!(rebuild.path, original);
    f.mirror(&rebuild, &source);
    let name = rebuild.path.file_name().unwrap().to_str().unwrap();
    let mut record = pending(&source, name);
    record["done"] = json!(["mirror", "brain", "sync"]);
    record["phase"] = json!("embed");
    f.write("pending.json", &record);
    git(
        f.session.env(),
        &source.worktree,
        &["commit", "--allow-empty", "-qm", "unrelated"],
    );
    let same = f.snapshot(&["absent/**".into()]);
    assert_ne!(source.commit, same.commit);
    assert_eq!(source.digest, same.digest);

    let reuse = f.plan(&lock, &same, false);
    assert_eq!(reuse.decision, Decision::Reuse);
    assert_eq!(reuse.checked_path().unwrap(), original);
    assert_eq!(reuse.discard.as_deref(), Some(name));
    assert_eq!(reuse.pending, PendingAction::Remove);
    let resume = f.plan(&lock, &same, true);
    assert_eq!(
        resume.decision,
        Decision::Resume {
            record: record.clone()
        }
    );
    assert_eq!(resume.checked_path().unwrap(), rebuild.path);
    assert_eq!(resume.pending, PendingAction::Write);
    assert!(resume.discard.is_none());
    assert_eq!(
        fs::read_dir(f.index.join("generations")).unwrap().count(),
        2
    );
    assert_eq!(fs::read(original.join("manifest.json")).unwrap(), old_bytes);
    assert_eq!(
        fs::read(f.index.join("current.json")).unwrap(),
        serde_json::to_vec(&active).unwrap()
    );
    assert_eq!(
        fs::read(f.index.join("pending.json")).unwrap(),
        serde_json::to_vec(&record).unwrap()
    );
}

#[test]
fn changed_selection_replaces_pending_only_by_intent_and_preserves_both_generations() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let active = f.make_current(&lock, &source);
    let generations = f.index.join("generations");
    let stopped = generations.join("g-stopped");
    private_dir(&stopped);
    fs::write(stopped.join("keep"), b"partial work").unwrap();
    let record = pending(&source, "g-stopped");
    f.write("pending.json", &record);
    let changed = f.snapshot(&["second.md".into()]);
    let fresh = f.plan(&lock, &changed, false);
    assert_eq!(fresh.decision, Decision::Fresh);
    assert_eq!(fresh.discard.as_deref(), Some("g-stopped"));
    assert_eq!(fresh.pending, PendingAction::Write);
    assert_eq!(
        fs::read_dir(fresh.checked_path().unwrap()).unwrap().count(),
        0
    );
    assert_eq!(fs::read_dir(&generations).unwrap().count(), 3);
    assert_eq!(fs::read(stopped.join("keep")).unwrap(), b"partial work");
    assert_eq!(
        fs::read(f.index.join("pending.json")).unwrap(),
        serde_json::to_vec(&record).unwrap()
    );
    assert_eq!(
        fs::read(f.index.join("current.json")).unwrap(),
        serde_json::to_vec(&active).unwrap()
    );
    assert!(
        generations
            .join(active["generation"].as_str().unwrap())
            .join("manifest.json")
            .is_file()
    );
}

#[test]
fn missing_pending_directory_starts_fresh_but_an_early_stop_can_resume() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let record = pending(&source, "g-early");
    f.write("pending.json", &record);
    let fresh = f.plan(&lock, &source, false);
    let early = f.index.join("generations/g-early");
    assert_eq!(fresh.decision, Decision::Fresh);
    assert!(fresh.discard.is_none());
    assert!(!early.exists());
    private_dir(&early);
    let resume = f.plan(&lock, &source, false);
    assert_eq!(
        resume.decision,
        Decision::Resume {
            record: record.clone()
        }
    );
    assert_eq!(resume.checked_path().unwrap(), early);
    assert_eq!(fs::read_dir(&early).unwrap().count(), 0);
    let mut invalid = record;
    invalid["done"] = json!(["mirror"]);
    f.write("pending.json", &invalid);
    assert!(matches!(
        prepare(&lock, &f.root, &source, &model(), false),
        Err(Error::State(StateError::Missing))
    ));
    write_private_fixture(&early.join("manifest.json"), b"{}");
    assert!(prepare(&lock, &f.root, &source, &model(), false).is_err());
    assert!(matches!(
        prepare(&lock, &f.root, &source, &model(), true),
        Err(Error::UnverifiedInputs)
    ));
    assert_eq!(
        fs::read_dir(f.index.join("generations")).unwrap().count(),
        2
    );
}

#[test]
fn explicit_rebuild_recovers_a_current_with_missing_generation_inputs() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    for missing in ["generations", "generation", "manifest"] {
        let f = Fixture::new();
        let source = f.snapshot(&[]);
        let lock = f.lock();
        let record = f.make_current(&lock, &source);
        let name = record["generation"].as_str().unwrap();
        let generations = f.index.join("generations");
        let current = generations.join(name);
        let path = match missing {
            "generations" => generations.clone(),
            "generation" => current.clone(),
            "manifest" => current.join("manifest.json"),
            _ => unreachable!(),
        };
        let saved = f.index.join("saved");
        fs::rename(&path, &saved).unwrap();
        let stopped = pending(&source, "g-unstarted");
        f.write("pending.json", &stopped);

        assert!(matches!(
            prepare(&lock, &f.root, &source, &model(), false),
            Err(Error::State(StateError::Missing))
        ));
        assert!(!path.exists());
        let records = lock.checked_index().unwrap().records().unwrap();
        let pointers = publication::Pointers::from_records(records.check().unwrap()).unwrap();
        let plan = f.plan(&lock, &source, true);
        assert_eq!(plan.decision, Decision::Fresh, "missing {missing}");
        assert_eq!(plan.pending, PendingAction::Write);
        assert!(plan.discard.is_none());
        let fresh = plan.checked_path().unwrap();
        assert_ne!(fresh, current);
        assert_ne!(fresh, generations.join("g-unstarted"));
        assert_eq!(fs::read_dir(fresh).unwrap().count(), 0);
        assert!(saved.exists());
        assert!(plan.pointers == pointers);
        assert_eq!(
            fs::read(f.index.join("current.json")).unwrap(),
            serde_json::to_vec(&record).unwrap()
        );
        assert_eq!(
            fs::read(f.index.join("pending.json")).unwrap(),
            serde_json::to_vec(&stopped).unwrap()
        );
    }
}

#[test]
fn explicit_rebuild_reserves_a_sibling_of_a_pending_build_missing_its_manifest() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let original = f.snapshot(&["second.md".into()]);
    let current = f.make_current(&lock, &original);
    let generations = f.index.join("generations");
    let stopped = generations.join("g-stopped");
    private_dir(&stopped);
    fs::write(stopped.join("keep"), b"partial work").unwrap();
    let mut record = pending(&source, "g-stopped");
    record["done"] = json!(["mirror"]);
    f.write("pending.json", &record);

    assert!(matches!(
        prepare(&lock, &f.root, &source, &model(), false),
        Err(Error::State(StateError::Missing))
    ));
    let plan = f.plan(&lock, &source, true);
    assert_eq!(plan.decision, Decision::Fresh);
    assert_eq!(plan.pending, PendingAction::Write);
    assert_eq!(plan.discard.as_deref(), Some("g-stopped"));
    let fresh = plan.checked_path().unwrap();
    assert_ne!(fresh, stopped);
    assert_ne!(
        fresh,
        generations.join(current["generation"].as_str().unwrap())
    );
    assert_eq!(fs::read_dir(fresh).unwrap().count(), 0);
    assert_eq!(fs::read(stopped.join("keep")).unwrap(), b"partial work");
    assert_eq!(
        fs::read(f.index.join("current.json")).unwrap(),
        serde_json::to_vec(&current).unwrap()
    );
    assert_eq!(
        fs::read(f.index.join("pending.json")).unwrap(),
        serde_json::to_vec(&record).unwrap()
    );
}

#[test]
fn explicit_rebuild_refuses_pending_that_names_the_incomplete_current() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let record = f.make_current(&lock, &source);
    let name = record["generation"].as_str().unwrap();
    let generations = f.index.join("generations");
    let generation = generations.join(name);
    fs::rename(
        generation.join("manifest.json"),
        generation.join("saved-manifest.json"),
    )
    .unwrap();
    f.write("pending.json", &pending(&source, name));

    assert!(matches!(
        prepare(&lock, &f.root, &source, &model(), true),
        Err(Error::InvalidPending)
    ));
    assert_eq!(fs::read_dir(generations).unwrap().count(), 1);
}

#[test]
fn current_never_becomes_a_resume_or_discard_target() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let mut active = f.make_current(&lock, &source);
    let generations = f.index.join("generations");
    fs::rename(
        generations.join(active["generation"].as_str().unwrap()),
        generations.join("g-Active"),
    )
    .unwrap();
    active["generation"] = json!("g-Active");
    f.write("current.json", &active);
    f.write("pending.json", &pending(&source, "g-Active"));
    let reuse = f.plan(&lock, &source, false);
    assert_eq!(reuse.decision, Decision::Reuse);
    assert_eq!(reuse.pending, PendingAction::Keep);
    assert!(reuse.discard.is_none());
    let fresh = f.plan(&lock, &source, true);
    assert_eq!(fresh.decision, Decision::Fresh);
    assert!(fresh.discard.is_none());
    assert_ne!(fresh.path, reuse.path);
    f.write("pending.json", &pending(&source, "g-active"));
    assert!(matches!(
        prepare(&lock, &f.root, &source, &model(), true),
        Err(Error::InvalidPending)
    ));
    assert!(
        reuse
            .checked_path()
            .unwrap()
            .join("manifest.json")
            .is_file()
    );
}

#[test]
fn matching_fingerprint_cannot_override_conflicting_model_or_manifest_evidence() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let record = f.make_current(&lock, &source);
    let mut changed = record.clone();
    changed["model"]["digest"] = json!("different");
    f.write("current.json", &changed);
    assert!(matches!(
        prepare(&lock, &f.root, &source, &model(), false),
        Err(Error::UnverifiedInputs)
    ));
    f.write("current.json", &record);
    let gen_path = f
        .index
        .join("generations")
        .join(record["generation"].as_str().unwrap());
    let manifest = gen_path.join("manifest.json");
    let mut value: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    value["entries"][0]["oid"] = json!("f".repeat(40));
    fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(matches!(
        prepare(&lock, &f.root, &source, &model(), false),
        Err(Error::UnverifiedManifest)
    ));
    fs::remove_file(&manifest).unwrap();
    assert!(matches!(
        prepare(&lock, &f.root, &source, &model(), false),
        Err(Error::State(StateError::Missing))
    ));
    assert_eq!(
        fs::read_dir(f.index.join("generations")).unwrap().count(),
        1
    );
}

#[test]
fn handoff_detects_a_new_pointer_where_the_pinned_read_observed_absence() {
    let f = Fixture::new();
    let lock = f.lock();
    let records = lock.checked_index().unwrap().records().unwrap();
    assert!(records.pending().is_none());
    assert!(records.current(false).unwrap().is_none());
    write_private_fixture(&f.index.join("pending.json"), b"{}");
    assert!(matches!(records.check(), Err(StateError::Changed)));
}

#[test]
fn malformed_or_unsafe_records_are_never_absence() {
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    for name in ["current.json", "pending.json"] {
        let pointer = f.index.join(name);
        for bytes in [b"{".as_slice(), b"\xff", b"null", b"{}", br#"{"schema":1,"generation":"g-../outside","model":{},"manifest_digest":"m","fingerprint":"f"}"#] {
            write_private_fixture(&pointer, bytes);
            assert!(prepare(&lock, &f.root, &source, &model(), false).is_err());
            assert_eq!(fs::read(&pointer).unwrap(), bytes);
        }
        write_private_fixture(&pointer, &vec![b' '; RECORD_LIMIT + 1]);
        assert!(matches!(
            prepare(&lock, &f.root, &source, &model(), false),
            Err(Error::State(StateError::TooLarge))
        ));
        fs::remove_file(&pointer).unwrap();
        let other = f.index.join(format!("copy-{name}"));
        write_private_fixture(&other, b"keep");
        fs::hard_link(&other, &pointer).unwrap();
        assert!(matches!(
            prepare(&lock, &f.root, &source, &model(), false),
            Err(Error::State(StateError::Refused))
        ));
        fs::remove_file(&pointer).unwrap();
    }
    assert!(!f.index.join("generations").exists());
}

#[test]
fn another_state_or_snapshot_cannot_borrow_the_lock() {
    let f = Fixture::new();
    let mut source = f.snapshot(&[]);
    let lock = f.lock();
    let other = f.root.with_file_name("other");
    let indexes = other.join("wiki-index");
    let index = indexes.join(&f.id);
    for path in [&other, &indexes, &index] {
        private_dir(path);
    }
    assert!(matches!(
        prepare(&lock, &other, &source, &model(), false),
        Err(Error::Filesystem(PublishError::Changed))
    ));
    source.worktree = other;
    assert!(matches!(
        prepare(&lock, &f.root, &source, &model(), false),
        Err(Error::WrongIndex)
    ));
    assert!(!index.join("generations").exists());
    assert!(!f.index.join("generations").exists());
}

#[test]
fn exclusive_reservation_skips_an_existing_directory_and_a_missing_referenced_name() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let lock = f.lock();
    let path = f.index.join("generations");
    private_dir(&path);
    let parent =
        Folder::open_bound(&path, lock.checked_index().unwrap().generations().unwrap()).unwrap();
    let occupied = path.join("g-0000000000000001");
    private_dir(&occupied);
    let mut names = [1, 2, 10, 3].into_iter();
    let referenced = [Some("g-000000000000000A"), Some("g-0000000000000002")];
    let (name, _) = reserve(&parent, referenced, || names.next().unwrap()).unwrap();
    assert_eq!(name, "g-0000000000000003");
    assert!(!path.join("g-0000000000000002").exists());
    assert_eq!(fs::read_dir(&occupied).unwrap().count(), 0);
    assert!(matches!(
        reserve(&parent, [None, None], || 1),
        Err(Error::Filesystem(PublishError::Occupied))
    ));
    assert_eq!(fs::read_dir(path).unwrap().count(), 2);
}

#[test]
fn redirects_cannot_supply_generations_or_pending_even_for_discard() {
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let outside = f.root.join("outside");
    private_dir(&outside);
    let generations = f.index.join("generations");
    let early = generations.join("g-early");
    for link in [&generations, &early] {
        #[cfg(target_os = "macos")]
        std::os::unix::fs::symlink(&outside, link).unwrap();
        #[cfg(windows)]
        junction::create(&outside, link).unwrap();
        for digest in [source.digest.as_str(), "stale"] {
            let mut record = pending(&source, "g-early");
            record["fingerprint"] = json!(digest);
            f.write("pending.json", &record);
            assert!(prepare(&lock, &f.root, &source, &model(), false).is_err());
        }
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        #[cfg(target_os = "macos")]
        fs::remove_file(link).unwrap();
        #[cfg(windows)]
        {
            junction::delete(link).unwrap();
            fs::remove_dir(link).unwrap();
        }
        if link == &generations {
            private_dir(&generations);
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn permissions_acl_or_replacement_invalidate_a_checked_generation_or_lock() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let guard = f.lock();
    let fresh = f.plan(&guard, &source, false);
    let path = fresh.path.clone();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(fresh.checked_path().is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    fresh.checked_path().unwrap();
    fs::rename(&path, path.with_file_name("moved")).unwrap();
    private_dir(&path);
    assert!(matches!(
        fresh.checked_path(),
        Err(Error::State(StateError::Changed))
    ));
    f.write(
        "pending.json",
        &pending(&source, path.file_name().unwrap().to_str().unwrap()),
    );
    assert!(
        Command::new("/bin/chmod")
            .args(["+a", "everyone allow list"])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    assert!(matches!(
        prepare(&guard, &f.root, &source, &model(), false),
        Err(Error::State(StateError::Refused))
    ));
    let lock = f.index.join("build.lock");
    fs::rename(&lock, f.index.join("moved-lock")).unwrap();
    fs::write(lock, b"new").unwrap();
    assert!(matches!(
        prepare(&guard, &f.root, &source, &model(), false),
        Err(Error::State(StateError::Changed))
    ));
}
