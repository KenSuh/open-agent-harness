use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{Value, json};

#[cfg(windows)]
use super::super::tests::fixture_owner;
use super::super::tests::{Fixture, model, write_private_fixture};
use super::records::Unindexed;
use super::*;
use crate::project_tools::{
    wiki_generation_mirror::{self, Prepared},
    wiki_ollama_metadata::CheckedModel,
    wiki_source_snapshot::Snapshot,
    wiki_state::State,
    wiki_state_acquisition::acquire_from_owned_state,
};
use crate::tasks::{CancelToken, NoProgress};

fn when(n: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(n)
}

fn state(f: &Fixture) -> State {
    acquire_from_owned_state(&f.state, &f.id)
        .unwrap()
        .handoff()
        .unwrap()
}

fn mirror(f: &Fixture, writer: &Writer<'_>, source: &Snapshot) -> Prepared {
    let cancel = CancelToken::new();
    wiki_generation_mirror::prepare(
        &f.session.ctx(&cancel, &NoProgress),
        source,
        writer.checked_path().unwrap(),
        456,
    )
    .unwrap()
}

fn note_to_verify(writer: &mut Writer<'_>) {
    for phase in [Phase::Brain, Phase::Sync, Phase::Embed, Phase::Verify] {
        writer.note(phase, when(4)).unwrap();
    }
}

fn command(source: &Snapshot) -> [String; 1] {
    [source
        .worktree
        .with_file_name("gbrain-fixture")
        .into_os_string()
        .into_string()
        .unwrap()]
}

fn completion<'a>(
    prepared: &'a Prepared,
    model: &'a CheckedModel<'a>,
    command: &'a [String],
) -> Completion<'a> {
    Completion {
        model,
        command,
        mirror_commit: prepared.manifest()["mirror_commit"].as_str().unwrap(),
        pages: 1,
        chunks: 3,
        embedded: 3,
        unindexed: None,
        endpoint: "127.0.0.1:11434".parse().unwrap(),
        tool_version: "gbrain 0.12",
        now: when(8),
    }
}

fn files(root: &Path) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            for (name, saved) in files(&path) {
                all.insert(
                    path.file_name().map(PathBuf::from).unwrap().join(name),
                    saved,
                );
            }
        } else {
            all.insert(
                path.file_name().map(PathBuf::from).unwrap(),
                (
                    fs::metadata(&path).unwrap().modified().unwrap(),
                    fs::read(path).unwrap(),
                ),
            );
        }
    }
    all
}

fn interrupted_build(mut read_back: impl FnMut(&Fixture, &Snapshot)) {
    let f = Fixture::new();
    let original = f.snapshot(&[]);
    let source = f.snapshot(&["second.md".into()]);
    let lock = f.lock();
    let active = f.make_current(&lock, &original);
    let old_path = f
        .index
        .join("generations")
        .join(active["generation"].as_str().unwrap());
    let old_generation = files(&old_path);
    let wiki = files(&source.worktree.join(&source.wiki_dir));
    let old_pointer = fs::read(f.index.join(CURRENT)).unwrap();
    let mut build = Writer::open(f.plan(&lock, &source, false), when(1)).unwrap();
    build.note(Phase::Mirror, when(1)).unwrap();
    let prepared = mirror(&f, &build, &source);
    let generation = build
        .checked_path()
        .unwrap()
        .file_name()
        .unwrap()
        .to_owned();
    for phase in [Phase::Brain, Phase::Sync, Phase::Embed] {
        build.note(phase, when(2)).unwrap();
    }
    build
        .fail(
            Failure {
                code: "OAH_WIKI_INDEX_INCOMPLETE",
                message: "Retry embedding.",
            },
            when(3),
        )
        .unwrap();
    drop(lock);

    let stored = state(&f);
    assert_eq!(stored.current.as_deref(), Some(old_pointer.as_slice()));
    let (_, pending) = stored.record_views().unwrap();
    let pending = pending.unwrap();
    assert_eq!(pending["phase"], "embed");
    assert_eq!(pending["done"], json!(["mirror", "brain", "sync"]));
    assert_eq!(pending["started_at"], "1970-01-01T00:00:01Z");
    assert_eq!(pending["updated_at"], "1970-01-01T00:00:03Z");
    assert_eq!(pending["attempts"], 1);
    assert_eq!(
        pending["error"],
        json!({"code":"OAH_WIKI_INDEX_INCOMPLETE","message":"Retry embedding."})
    );
    read_back(&f, &source);

    let lock = f.lock();
    let mut build = Writer::open(f.plan(&lock, &source, false), when(5)).unwrap();
    assert_eq!(build.resume_at(), Phase::Embed);
    assert_eq!(
        build.checked_path().unwrap().file_name().unwrap(),
        generation
    );
    let evidence = build.generation(&prepared).unwrap();
    build.note(Phase::Embed, when(6)).unwrap();
    build.note(Phase::Verify, when(7)).unwrap();
    let (_, updated) = state(&f).record_views().unwrap();
    let updated = updated.unwrap();
    assert_eq!(updated["attempts"], 2);
    assert_eq!(updated["started_at"], pending["started_at"]);
    assert_eq!(updated["updated_at"], "1970-01-01T00:00:07Z");
    assert!(updated["error"].is_null());
    read_back(&f, &source);

    let model = model();
    let command_line = command(&source);
    let mut finished = completion(&prepared, &model, &command_line);
    finished.unindexed = Some(Unindexed {
        count: 1,
        paths: &["docs/wiki/first.md"],
    });
    assert!(matches!(
        build.publish(&evidence, finished, || Ok(())),
        Ok(PendingCleanup::Removed)
    ));
    let stored = state(&f);
    let active = stored.record_views().unwrap().0.unwrap();
    assert_eq!(active["generation"], generation.to_str().unwrap());
    assert_eq!(active["exclude"], json!(["second.md"]));
    assert_eq!(active["manifest_digest"], source.digest);
    assert_eq!(active["files"], 1);
    assert_eq!(active["bytes"], 3);
    assert_eq!(
        active["model"],
        json!({"name":"embed","resolved":"embed:latest","digest":"sha256:abc","dimensions":768})
    );
    assert_eq!(
        active["tool"],
        json!({"command":command(&source),"version":"gbrain 0.12"})
    );
    assert_eq!(active["ollama_url"], "http://127.0.0.1:11434");
    assert_eq!(active["pages"], 1);
    assert_eq!(active["chunks"], 3);
    assert_eq!(
        active["unindexed"],
        json!({"count":1,"paths":["docs/wiki/first.md"]})
    );
    assert_eq!(active["built_at"], "1970-01-01T00:00:08Z");
    assert!(stored.pending.is_none());
    assert_eq!(files(&old_path), old_generation);
    assert_eq!(files(&source.worktree.join(&source.wiki_dir)), wiki);
    read_back(&f, &source);
}

#[test]
fn interrupted_progress_resumes_beside_current_and_then_publishes() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    interrupted_build(|_, _| {});
}

#[test]
fn private_location_is_shared_by_build_resume_publication_and_query() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    use crate::app::{Session, project_open};
    use crate::project_tools::{
        wiki_build_lock,
        wiki_state::{self, Location},
        wiki_state_acquisition::{INDEX_FOLDER, query::QueryLock},
    };

    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let legacy = Location::for_build(&f.session, &f.id).unwrap();
    let legacy_pointer = legacy
        .state_path()
        .join(INDEX_FOLDER)
        .join(legacy.index_id())
        .join(CURRENT);
    write_private_fixture(&legacy_pointer, b"{");
    drop(legacy);

    let model = model();
    let location = Location::for_build(&f.session, &f.id).unwrap();
    let lock = wiki_build_lock::acquire(location.state(), location.index_id()).unwrap();
    let plan = super::super::prepare(&lock, &location.state_path(), &source, &model, true).unwrap();
    let mut writer = Writer::open(plan, when(1)).unwrap();
    writer.note(Phase::Mirror, when(1)).unwrap();
    let prepared = mirror(&f, &writer, &source);
    writer.note(Phase::Brain, when(2)).unwrap();
    let generation_path = writer.checked_path().unwrap().to_owned();
    drop(writer);
    drop(lock);
    drop(location);

    let session = Session::new(f.session.env().clone());
    let cancel = CancelToken::new();
    let id = project_open(&session.ctx(&cancel, &NoProgress), &source.worktree)
        .unwrap()
        .id;
    let saved = wiki_state::read_for_status(&session, &id).unwrap();
    assert!(saved.current.is_none());
    assert_eq!(saved.record_views().unwrap().1.unwrap()["phase"], "brain");
    let location = Location::for_build(&session, &id).unwrap();
    let lock = wiki_build_lock::acquire(location.state(), location.index_id()).unwrap();
    let plan = super::super::prepare(&lock, &location.state_path(), &source, &model, true).unwrap();
    let mut writer = Writer::open(plan, when(3)).unwrap();
    assert_eq!(writer.resume_at(), Phase::Brain);
    assert_eq!(writer.checked_path().unwrap(), generation_path);
    note_to_verify(&mut writer);
    let evidence = writer.generation(&prepared).unwrap();
    assert!(matches!(
        writer.publish(
            &evidence,
            completion(&prepared, &model, &command(&source)),
            || {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                location.check().map_err(|_| Error::SelectionChanged)
            }
        ),
        Ok(PendingCleanup::Removed)
    ));
    location.check().unwrap();
    drop(lock);

    let saved = wiki_state::with_selected_state(&session, &id, |root, state, index_id| {
        assert_eq!(root, location.state_path());
        QueryLock::acquire(state, index_id, &cancel)
            .map_err(|_| StateError::Refused)?
            .read()
    })
    .unwrap();
    let (current, pending) = saved.record_views().unwrap();
    assert_eq!(
        current.unwrap()["generation"],
        generation_path.file_name().unwrap().to_str().unwrap()
    );
    assert!(pending.is_none());
    assert_eq!(fs::read(&legacy_pointer).unwrap(), b"{");
}

#[test]
fn explicit_rebuild_publishes_beside_incomplete_generations_then_reuses() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let current = f.make_current(&lock, &source);
    let previous = f
        .index
        .join("generations")
        .join(current["generation"].as_str().unwrap());
    let mut interrupted = Writer::open(f.plan(&lock, &source, true), when(1)).unwrap();
    interrupted.note(Phase::Mirror, when(1)).unwrap();
    let prepared = mirror(&f, &interrupted, &source);
    interrupted.note(Phase::Brain, when(2)).unwrap();
    let stopped = interrupted.checked_path().unwrap().to_owned();
    drop(prepared);
    drop(interrupted);
    for directory in [&previous, &stopped] {
        fs::rename(
            directory.join("manifest.json"),
            directory.join("saved-manifest.json"),
        )
        .unwrap();
    }
    let old_current = fs::read(f.index.join(CURRENT)).unwrap();
    let old_previous_files = files(&previous);
    let old_stopped_files = files(&stopped);

    let plan = f.plan(&lock, &source, true);
    assert_eq!(plan.decision, Decision::Fresh);
    let rebuilt = plan.checked_path().unwrap().to_owned();
    assert_ne!(rebuilt, previous);
    assert_ne!(rebuilt, stopped);
    let mut build = Writer::open(plan, when(3)).unwrap();
    assert_eq!(build.resume_at(), Phase::Mirror);
    build.note(Phase::Mirror, when(3)).unwrap();
    let pending: Value = serde_json::from_slice(&fs::read(f.index.join(PENDING)).unwrap()).unwrap();
    assert_eq!(
        pending["generation"],
        rebuilt.file_name().unwrap().to_str().unwrap()
    );
    assert_eq!(pending["attempts"], 1);
    assert_eq!(pending["done"], json!([]));
    assert_eq!(fs::read(f.index.join(CURRENT)).unwrap(), old_current);

    let prepared = mirror(&f, &build, &source);
    let evidence = build.generation(&prepared).unwrap();
    note_to_verify(&mut build);
    assert!(matches!(
        build.publish(
            &evidence,
            completion(&prepared, &model(), &command(&source)),
            || Ok(()),
        ),
        Ok(PendingCleanup::Removed)
    ));
    let reused = f.plan(&lock, &source, false);
    assert_eq!(reused.decision, Decision::Reuse);
    assert_eq!(reused.checked_path().unwrap(), rebuilt);
    assert!(!f.index.join(PENDING).exists());
    assert_eq!(files(&previous), old_previous_files);
    assert_eq!(files(&stopped), old_stopped_files);
}

#[test]
fn first_progress_respects_observed_absence_of_either_pointer() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    for name in [CURRENT, PENDING] {
        let f = Fixture::new();
        let source = f.snapshot(&[]);
        let lock = f.lock();
        let mut build = Writer::open(f.plan(&lock, &source, false), when(1)).unwrap();
        let path = f.index.join(name);
        write_private_fixture(&path, b"new record");
        assert!(matches!(
            build.note(Phase::Mirror, when(1)),
            Err(Error::Changed | Error::Filesystem(PublishError::Changed))
        ));
        assert_eq!(fs::read(&path).unwrap(), b"new record");
        let other = if name == CURRENT { PENDING } else { CURRENT };
        assert!(!f.index.join(other).exists());
    }
}

fn exchange_for_same_bytes(path: &Path) -> Vec<u8> {
    let bytes = fs::read(path).unwrap();
    let sibling = path.with_file_name("same-bytes");
    write_private_fixture(&sibling, &bytes);
    fs::rename(sibling, path).unwrap();
    bytes
}

#[test]
fn equal_bytes_at_a_new_pending_identity_block_progress() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let mut build = Writer::open(f.plan(&lock, &source, false), when(1)).unwrap();
    build.note(Phase::Mirror, when(1)).unwrap();
    let bytes = exchange_for_same_bytes(&f.index.join(PENDING));
    assert!(matches!(
        build.note(Phase::Mirror, when(2)),
        Err(Error::Filesystem(PublishError::Changed))
    ));
    assert_eq!(fs::read(f.index.join(PENDING)).unwrap(), bytes);
    assert!(!f.index.join(CURRENT).exists());
}

#[test]
fn incomplete_cancelled_or_changed_generation_cannot_publish() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    f.make_current(&lock, &source);
    let current = fs::read(f.index.join(CURRENT)).unwrap();
    let mut build = Writer::open(f.plan(&lock, &source, true), when(1)).unwrap();
    build.note(Phase::Mirror, when(1)).unwrap();
    let prepared = mirror(&f, &build, &source);
    let evidence = build.generation(&prepared).unwrap();
    note_to_verify(&mut build);
    let pending = fs::read(f.index.join(PENDING)).unwrap();
    let model = model();
    let command = command(&source);
    let mut incomplete = completion(&prepared, &model, &command);
    incomplete.embedded -= 1;
    assert!(matches!(
        build.publish_current(&evidence, incomplete, || Ok(())),
        Err(Error::Incomplete)
    ));
    assert!(matches!(
        build.publish_current(&evidence, completion(&prepared, &model, &command), || Err(
            Error::Cancelled
        )),
        Err(Error::Cancelled)
    ));
    exchange_for_same_bytes(&build.checked_path().unwrap().join("manifest.json"));
    assert!(matches!(
        build.publish_current(
            &evidence,
            completion(&prepared, &model, &command),
            || Ok(())
        ),
        Err(Error::Changed)
    ));
    assert_eq!(fs::read(f.index.join(CURRENT)).unwrap(), current);
    assert_eq!(fs::read(f.index.join(PENDING)).unwrap(), pending);
}

#[test]
fn retry_cleans_matching_pending_after_current_committed_without_removal() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    let f = Fixture::new();
    let source = f.snapshot(&[]);
    let lock = f.lock();
    let mut build = Writer::open(f.plan(&lock, &source, false), when(1)).unwrap();
    build.note(Phase::Mirror, when(1)).unwrap();
    let prepared = mirror(&f, &build, &source);
    let evidence = build.generation(&prepared).unwrap();
    note_to_verify(&mut build);
    build
        .publish_current(
            &evidence,
            completion(&prepared, &model(), &command(&source)),
            || Ok(()),
        )
        .unwrap();
    let current = fs::read(f.index.join(CURRENT)).unwrap();
    let replacement = exchange_for_same_bytes(&f.index.join(PENDING));
    assert!(matches!(
        cleanup(&build.plan, &evidence),
        PendingCleanup::Unconfirmed(Error::Filesystem(PublishError::Changed))
    ));
    let stored = state(&f);
    assert_eq!(stored.pending.as_deref(), Some(replacement.as_slice()));
    assert!(stored.record_views().unwrap().1.is_none());
    drop(build);
    drop(lock);

    let lock = f.lock();
    let reused = f.plan(&lock, &source, false);
    assert!(matches!(
        cleanup_reused(&reused),
        Ok(PendingCleanup::Removed)
    ));
    assert_eq!(fs::read(f.index.join(CURRENT)).unwrap(), current);
    assert!(!f.index.join(PENDING).exists());
}

#[test]
#[ignore = "requires CPython 3.14.4 and the published 1.7.14 commit in local Git"]
fn pinned_release_reads_native_pending_error_resume_and_ready() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    interrupted_build(|f, source| {
        let archive = source.worktree.with_file_name("release.zip");
        let output = Command::new("python3.14")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .args(["-I", "-S", "-B", "-c", ORACLE])
            .arg(archive)
            .arg(&source.worktree)
            .arg(f.index.parent().unwrap().parent().unwrap())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let summary: Value = serde_json::from_slice(&output.stdout).unwrap();
        let (active, pending) = state(f).record_views().unwrap();
        assert_eq!(summary["state"], "built");
        assert_eq!(summary["active"], json!(active));
        assert_eq!(summary["pending"], json!(pending));
    });
}

pub(in crate::project_tools) const ORACLE: &str = r#"
import sys, json, hashlib, pathlib, subprocess, zipfile
archive, worktree, state = sys.argv[1:]
archive = pathlib.Path(archive).resolve()
release = "a02ace8a61a86562eced2d32a093739584f47150"
source = "src/oah/project_tools_wiki_index.py"
assert sys.implementation.name == "cpython" and sys.version_info[:3] == (3, 14, 4)
git = ["git", "--no-replace-objects", "--no-optional-locks", "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
blob = subprocess.check_output([*git, "cat-file", "blob", f"{release}:{source}"])
assert hashlib.sha256(blob).hexdigest() == "e2f50ba99a6e4e35ccaa4bd18f9e743d4e0c7500c8c11b6d9561e4cc469f7b1f"
subprocess.run([*git, "archive", "--format=zip", "-o", archive, release, "src/oah"], check=True)
with zipfile.ZipFile(archive) as z:
    assert z.comment.decode() == release
    assert z.read(source) == blob
sys.path.insert(0, str(archive / "src"))
from oah import project_tools_wiki_index as wiki
assert pathlib.Path(wiki.__file__) == archive / source
print(json.dumps(wiki.summary(worktree, state_root=state)))
"#;
