use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::app::project_open;
use crate::paths::{Env, canonical_folder, find_git};
use crate::project_tools::wiki_state_acquisition::{MANIFEST_LIMIT, RECORD_LIMIT};
use crate::project_tools::{wiki_build_lock, wiki_state};
use crate::tasks::{CancelToken, NoProgress};

use super::*;

#[cfg(windows)]
#[path = "location_windows_tests.rs"]
mod windows;

const CURRENT: &[u8] = br#"{"schema":1,"generation":"g-ready","model":{},"manifest_digest":"d"}"#;
const PENDING: &[u8] = br#"{"schema":1,"generation":"g-pending","fingerprint":"f"}"#;
const MANIFEST: &[u8] = b"generation fixture";

struct Fixture {
    _temp: tempfile::TempDir,
    scratch: PathBuf,
    project: PathBuf,
    state: PathBuf,
    env: Env,
}

impl Fixture {
    fn new() -> Self {
        #[cfg(windows)]
        let temp = tempfile::Builder::new()
            .prefix("oah-wiki-location-")
            .tempdir_in(std::env::var_os("LOCALAPPDATA").unwrap())
            .unwrap();
        #[cfg(target_os = "macos")]
        let temp = tempfile::tempdir().unwrap();
        let scratch = canonical_folder(temp.path()).unwrap();
        let home = scratch.join("profile");
        private_dir(&home);
        let project = scratch.join("worktree");
        fs::create_dir(&project).unwrap();
        let mut env = Env::new(&scratch)
            .unwrap()
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with("OAH_STATE_DIR", scratch.join("project-state"));
        for key in ["PATH", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "PATHEXT"] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        let output = Command::new(find_git(&env).unwrap())
            .env_clear()
            .envs(env.vars())
            .current_dir(&project)
            .args(["init", "-q"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        Self {
            _temp: temp,
            scratch,
            project,
            state: home.join(".oah/state"),
            env,
        }
    }

    fn open(&self) -> (Session, String) {
        let session = Session::new(self.env.clone());
        let id = project_open(
            &session.ctx(&CancelToken::new(), &NoProgress),
            &self.project,
        )
        .unwrap()
        .id;
        (session, id)
    }

    fn profile(&self) -> &Path {
        self.state.parent().unwrap().parent().unwrap()
    }

    fn legacy_directory(&self, session: &Session) -> PathBuf {
        let held = session.project_pin().unwrap();
        let canonical = canonical_folder(&self.project).unwrap();
        #[cfg(target_os = "macos")]
        let id = crate::paths::folder_id(&canonical);
        #[cfg(windows)]
        let id = crate::project_tools::wiki_state_acquisition::released_id(&held.root, &canonical);
        assert_eq!(canonical_folder(&held.root).unwrap(), canonical);
        let namespace = self.state.join(INDEX_FOLDER);
        let index = namespace.join(id);
        for path in [
            self.state.parent().unwrap(),
            &self.state,
            &namespace,
            &index,
        ] {
            private_dir(path);
        }
        index
    }

    fn seed_legacy(&self, session: &Session) -> PathBuf {
        let index = self.legacy_directory(session);
        seed_index(&index);
        index
    }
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

fn write(path: &Path, data: &[u8]) {
    #[cfg(target_os = "macos")]
    fs::write(path, data).unwrap();
    #[cfg(windows)]
    {
        use std::io::Write;
        crate::fsx::create_test_private_file(path)
            .unwrap()
            .write_all(data)
            .unwrap();
    }
}

fn seed_index(index: &Path) {
    let generations = index.join("generations");
    let generation = generations.join("g-ready");
    private_dir(&generations);
    private_dir(&generation);
    write(&generation.join("manifest.json"), MANIFEST);
    write(&index.join("current.json"), CURRENT);
    write(&index.join("pending.json"), PENDING);
}

#[test]
fn only_build_provisions_the_released_location_on_clean_start() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    #[cfg(target_os = "macos")]
    let home_acl = HomeAcl::deny_delete(fixture.profile());
    assert_eq!(
        Location::for_read(&session, &id).err(),
        Some(LocationError::Index(Error::Missing))
    );
    assert_eq!(
        Location::for_build(&session, "unselected").err(),
        Some(LocationError::Index(Error::Changed))
    );
    assert!(!fixture.state.parent().unwrap().exists());

    let location = Location::for_build(&session, &id).unwrap();
    let path = location.index_path();
    assert_eq!(
        path,
        fixture.state.join(INDEX_FOLDER).join(location.index_id())
    );
    location.check().unwrap();
    assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
    assert!(!fixture.scratch.join("project-state").exists());
    drop(location);

    let (new_session, new_id) = fixture.open();
    let reopened = Location::for_read(&new_session, &new_id).unwrap();
    assert_eq!(reopened.index_path(), path);
    let state = reopened.read(false).unwrap();
    assert!(state.current.is_none() && state.pending.is_none() && state.generation.is_none());
    #[cfg(target_os = "macos")]
    drop(home_acl);
}

#[cfg(target_os = "macos")]
struct HomeAcl<'a>(&'a Path);

#[cfg(target_os = "macos")]
impl<'a> HomeAcl<'a> {
    fn deny_delete(home: &'a Path) -> Self {
        let output = Command::new("/bin/chmod")
            .args(["+a", "group:everyone deny delete"])
            .arg(home)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        Self(home)
    }
}

#[cfg(target_os = "macos")]
impl Drop for HomeAcl<'_> {
    fn drop(&mut self) {
        let output = Command::new("/bin/chmod").arg("-N").arg(self.0).output();
        if let Ok(output) = output {
            if !output.status.success() {
                eprintln!("could not remove the disposable fixture ACL: {output:?}");
            }
        }
    }
}

#[test]
fn read_leaves_a_checked_application_directory_empty() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    private_dir(fixture.state.parent().unwrap());
    private_dir(&fixture.state);
    assert_eq!(
        Location::for_read(&session, &id).err(),
        Some(LocationError::Index(Error::Missing))
    );
    assert_eq!(fs::read_dir(&fixture.state).unwrap().count(), 0);
}

#[test]
fn build_reuses_the_checked_released_index_and_pins_its_records() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    let index = fixture.seed_legacy(&session);

    let location = Location::for_build(&session, &id).unwrap();
    let lock = wiki_build_lock::acquire(location.state(), location.index_id()).unwrap();
    assert_eq!(location.index_path(), index);
    assert_eq!(fs::read_dir(&fixture.state).unwrap().count(), 1);
    let saved = wiki_state::read_for_status(&session, &id).unwrap();
    assert_eq!(saved.current.as_deref(), Some(CURRENT));
    assert_eq!(saved.pending.as_deref(), Some(PENDING));
    assert_eq!(saved.generation.unwrap().manifest, MANIFEST);
    lock.check().unwrap();
}

#[test]
fn a_private_index_supersedes_unreadable_legacy_content_without_changing_it() {
    for (record, bytes) in [
        ("current.json", vec![b' '; RECORD_LIMIT + 1]),
        ("pending.json", b"{".to_vec()),
        (
            "generations/g-ready/manifest.json",
            vec![b' '; MANIFEST_LIMIT + 1],
        ),
    ] {
        let fixture = Fixture::new();
        let (session, id) = fixture.open();
        let legacy = fixture.legacy_directory(&session);
        seed_index(&legacy);
        let unreadable = legacy.join(record);
        fs::write(&unreadable, &bytes).unwrap();

        let location = Location::for_build(&session, &id).unwrap();
        let private = fixture
            .state
            .join(REBUILD_ROOT)
            .join(INDEX_FOLDER)
            .join(&id);
        assert_eq!(location.index_path(), private, "{record}");
        let lock = wiki_build_lock::acquire(location.state(), location.index_id()).unwrap();
        write(&private.join("pending.json"), PENDING);
        lock.check().unwrap();
        assert_eq!(fs::read(&unreadable).unwrap(), bytes);

        drop(lock);
        drop(location);
        let (restarted, id) = fixture.open();
        let saved = wiki_state::read_for_status(&restarted, &id).unwrap();
        assert!(saved.current.is_none() && saved.generation.is_none());
        assert_eq!(saved.pending.as_deref(), Some(PENDING));

        let restored = match record {
            "current.json" => CURRENT,
            "pending.json" => PENDING,
            _ => MANIFEST,
        };
        fs::write(&unreadable, restored).unwrap();
        let location = Location::for_build(&restarted, &id).unwrap();
        assert_eq!(location.index_path(), private);
        let saved = wiki_state::with_selected_state(&restarted, &id, |root, state, id| {
            assert_eq!(root, fixture.state.join(REBUILD_ROOT));
            acquire_from_owned_state(state, id)?.handoff()
        })
        .unwrap();
        assert!(saved.current.is_none());
        assert_eq!(saved.pending.as_deref(), Some(PENDING));
        assert_eq!(fs::read(unreadable).unwrap(), restored);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn disappearance_of_a_held_location_is_reported_as_changed() {
    for remove_private in [false, true] {
        let fixture = Fixture::new();
        let (session, id) = fixture.open();
        let legacy = fixture.legacy_directory(&session);
        write(&legacy.join("current.json"), b"{");
        let location = Location::for_build(&session, &id).unwrap();
        let (path, expected) = if remove_private {
            (location.state_path(), LocationError::Index(Error::Changed))
        } else {
            (
                fixture.state.clone(),
                LocationError::ApplicationState(Error::Changed),
            )
        };
        fs::rename(path, fixture.scratch.join("renamed")).unwrap();
        assert_eq!(location.read(true).err(), Some(expected));
    }
}

#[test]
fn refuses_a_redirected_application_state_directory() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    private_dir(fixture.state.parent().unwrap());
    let target = fixture.scratch.join("unrelated-state");
    private_dir(&target);
    #[cfg(target_os = "macos")]
    std::os::unix::fs::symlink(&target, &fixture.state).unwrap();
    #[cfg(windows)]
    junction::create(&target, &fixture.state).unwrap();

    assert_eq!(
        Location::for_build(&session, &id).err(),
        Some(LocationError::ApplicationState(Error::Refused))
    );
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    #[cfg(windows)]
    junction::delete(&fixture.state).unwrap();
}
