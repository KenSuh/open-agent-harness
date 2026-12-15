use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use oah_core::app::{Session, project_open};
use oah_core::config::{ToolsBinding, plan_tools_save};
use oah_core::paths::{self, Env};
use oah_core::project_tools::wiki_state::{self, Error, State};
use oah_core::tasks::{CancelToken, NoProgress};
use tempfile::TempDir;

use super::state_fixtures::{populate_index, reference_id};
use super::{CURRENT, GENERATION, PENDING, inventory, platform, private, write};
#[cfg(windows)]
use platform::security;

#[cfg(target_os = "macos")]
fn security(path: &Path) -> (u32, u32, i64, i64) {
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;

    unsafe extern "C" {
        fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> c_int;
    }
    let file = fs::File::open(path).unwrap();
    // SAFETY: query ACL_TYPE_EXTENDED on a live fixture handle and free any list.
    unsafe {
        let acl = acl_get_fd_np(file.as_raw_fd(), 0x100);
        if !acl.is_null() {
            acl_free(acl);
            panic!("unexpected ACL on {path:?}");
        }
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ENOENT)
        );
    }
    let meta = file.metadata().unwrap();
    (meta.uid(), meta.gid(), meta.ctime(), meta.ctime_nsec())
}

pub(super) struct Desktop {
    pub(super) session: Session,
    pub(super) project: PathBuf,
    pub(super) home: PathBuf,
    pub(super) state: PathBuf,
    pub(super) index: PathBuf,
    pub(super) id: String,
    pub(super) scratch: PathBuf,
    _dir: TempDir,
}

fn git(env: &Env, root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .arg("-C")
        .arg(root)
        .args(args)
        .env_clear()
        .envs(env.vars())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn released_id(root: &Path) -> String {
    reference_id(&paths::canonical_folder(root).unwrap())
}

fn select(session: &Session, path: &Path) -> String {
    project_open(&session.ctx(&CancelToken::new(), &NoProgress), path)
        .unwrap()
        .id
}

impl Desktop {
    pub(super) fn new(explicit: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let scratch = paths::canonical_folder(dir.path()).unwrap();
        let profile = scratch.join("profile");
        let project = scratch.join("tree-한글-🗂");
        for path in [&profile, &project] {
            fs::create_dir(path).unwrap();
        }
        let mut env = Env::new(&scratch)
            .unwrap()
            .with("HOME", &profile)
            .with("USERPROFILE", &profile)
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with("GIT_CEILING_DIRECTORIES", &scratch)
            .with("OAH_STATE_DIR", scratch.join("machine-only"));
        for key in [
            "PATH",
            "SystemRoot",
            "windir",
            "ComSpec",
            "PATHEXT",
            "TEMP",
            "TMP",
        ] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        let home = match explicit {
            Some(name) if !name.is_empty() => {
                let path = scratch.join(name);
                if name == "absolute" {
                    env.set("OAH_HOME", &path);
                } else {
                    env.set("OAH_HOME", name);
                }
                path
            }
            _ => {
                if explicit.is_some() {
                    env.set("OAH_HOME", "");
                }
                profile.join(".oah")
            }
        };
        git(&env, &project, &["init", "-q"]);
        git(
            &env,
            &project,
            &["commit", "-q", "--allow-empty", "-m", "initial"],
        );
        let session = Session::new(env);
        let id = select(&session, &project);
        let state = home.join("state");
        let index = state.join("wiki-index").join(released_id(&project));
        Self {
            session,
            project,
            home,
            state,
            index,
            id,
            scratch,
            _dir: dir,
        }
    }

    pub(super) fn populate(&self) {
        private(&self.home);
        private(&self.state);
        populate_index(&self.index);
    }

    pub(super) fn read(&self) -> Result<State, Error> {
        wiki_state::read(&self.session, &self.id)
    }

    #[cfg(windows)]
    pub(super) fn index_status(&self) -> serde_json::Value {
        use oah_core::app::project_wiki_index;
        use oah_core::dto::{WikiIndexInput, WorkflowProjectReq};

        let cancel = CancelToken::new();
        let ctx = self.session.ctx(&cancel, &NoProgress);
        let reply = project_wiki_index(
            &ctx,
            WorkflowProjectReq {
                project_id: self.id.clone(),
                input: WikiIndexInput::Status,
            },
            || panic!("status must not locate a runner"),
        )
        .unwrap();
        serde_json::to_value(reply).unwrap()
    }

    #[cfg(windows)]
    pub(super) fn commit_wiki(&self) -> String {
        let wiki = self.project.join("docs/wiki");
        fs::create_dir_all(&wiki).unwrap();
        fs::write(wiki.join("one.md"), "# One\n").unwrap();
        git(
            self.session.env(),
            &self.project,
            &["-c", "core.autocrlf=false", "add", "docs/wiki/one.md"],
        );
        git(self.session.env(), &self.project, &["commit", "-qm", "one"]);
        let out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&self.project)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    pub(super) fn unchanged(&self, read: impl FnOnce()) {
        let snapshot = || {
            let tree = inventory(&self.home);
            let permissions = std::iter::once(&self.home)
                .chain(tree.iter().map(|entry| &entry.0))
                .map(|path| security(path))
                .collect::<Vec<_>>();
            (tree, permissions)
        };
        let before = snapshot();
        read();
        assert_eq!(before, snapshot());
        assert!(!self.scratch.join("machine-only").exists());
    }
}

#[test]
fn a_replacement_git_directory_at_the_selected_path_is_not_the_selection() {
    let f = Desktop::new(None);
    f.populate();
    fs::rename(&f.project, f.scratch.join("original")).unwrap();
    fs::create_dir(&f.project).unwrap();
    git(f.session.env(), &f.project, &["init", "-q"]);
    f.unchanged(|| assert_eq!(f.read().err(), Some(Error::Changed)));
}

#[test]
fn explicit_home_with_a_parent_component_is_refused_even_if_an_ancestor_is_absent() {
    let f = Desktop::new(Some("absent/../override"));
    assert_eq!(f.read().err(), Some(Error::Refused));
    assert!(!f.scratch.join("absent").exists());
    assert!(!f.scratch.join("override").exists());
}

#[test]
fn selected_git_worktrees_keep_their_native_ids_and_held_generation() {
    let f = Desktop::new(None);
    f.populate();
    git(
        f.session.env(),
        &f.project,
        &["worktree", "add", "-q", "--detach", "../linked"],
    );
    let other = f.scratch.join("linked");
    let linked = f.state.join("wiki-index").join(released_id(&other));
    private(&linked);
    write(&linked.join("pending.json"), b"only in linked");
    f.unchanged(|| {
        let saved = f.read().unwrap();
        assert_eq!(saved.current.as_deref(), Some(CURRENT));
        assert_eq!(saved.pending.as_deref(), Some(PENDING));
        let (active, pending) = saved.record_views().unwrap();
        assert_eq!(active.unwrap()["generation"], "g-A_1");
        assert_eq!(pending.unwrap()["generation"], "g-B");
        let held = saved.generation.unwrap();
        platform::assert_directory(&held.directory, &f.index.join(GENERATION));
        assert_eq!(held.manifest, b"manifest bytes");
        let linked_id = select(&f.session, &other);
        assert_ne!(linked_id, f.id);
        assert_eq!(f.read().err(), Some(Error::Changed));
        let saved = wiki_state::read(&f.session, &linked_id).unwrap();
        assert_eq!(saved.pending.unwrap(), b"only in linked");
        assert!(saved.current.is_none() && saved.generation.is_none());
    });
}

#[test]
fn managed_configuration_and_explicit_homes_do_not_redirect_the_lookup() {
    for explicit in ["", "absolute", "relative-한글"] {
        let f = Desktop::new(Some(explicit));
        f.populate();
        let config = f.project.join(".oah/config.toml");
        fs::create_dir(config.parent().unwrap()).unwrap();
        let text = "[project_tools.wiki_index]\nmanaged = true\nexclude = [\"private/**\"]\nembedding_model = \"local-model\"\n";
        fs::write(&config, text).unwrap();
        let binding = ToolsBinding::new(f.id.clone(), f.project.clone());
        let plan = plan_tools_save(&binding, &[]).unwrap();
        let managed = &plan.tools().managed.wiki_index;
        assert!(managed.managed.value);
        assert_eq!(managed.exclude.value, ["private/**"]);
        assert_eq!(managed.embedding_model.value, "local-model");
        f.unchanged(|| assert_eq!(f.read().unwrap().current.as_deref(), Some(CURRENT)));
        assert_eq!(fs::read_to_string(config).unwrap(), text);
    }
}

#[test]
fn missing_home_state_and_index_are_observations_only() {
    let f = Desktop::new(Some("absolute"));
    for next in [&f.home, &f.state, &f.state.join("wiki-index"), &f.index] {
        assert_eq!(f.read().err(), Some(Error::Missing), "{next:?}");
        assert!(!next.exists());
        private(next);
    }
    f.unchanged(|| assert!(f.read().unwrap().current.is_none()));
}

#[test]
fn status_confirms_an_absent_manifest_again_before_returning_saved_state() {
    let f = Desktop::new(None);
    f.populate();
    let manifest = f.index.join(GENERATION).join("manifest.json");
    fs::remove_file(&manifest).unwrap();
    let root = platform::directory(&f.state);
    let observe = || crate::wiki_state_acquisition::acquire_for_status(&root, &f.id).unwrap();
    f.unchanged(|| {
        let state = observe().handoff().unwrap();
        assert!(state.generation.is_none());
        assert_eq!(state.current.as_deref(), Some(CURRENT));
        assert_eq!(state.pending.as_deref(), Some(PENDING));
    });
    let held = observe();
    write(&manifest, b"new manifest");
    assert_eq!(held.handoff().err(), Some(super::Error::Changed));
}

#[test]
fn a_plain_folder_with_a_matching_index_and_a_stale_git_selection_are_refused() {
    let f = Desktop::new(None);
    f.populate();
    fs::rename(f.project.join(".git"), f.scratch.join("detached")).unwrap();
    f.unchanged(|| {
        assert_eq!(f.read().err(), Some(Error::Changed));
        assert_eq!(select(&f.session, &f.project), f.id);
        assert_eq!(f.read().err(), Some(Error::Refused));
    });
}

#[test]
fn aliases_above_and_at_state_cannot_supply_an_existing_index() {
    let f = Desktop::new(Some("relative"));
    f.populate();
    let saved = f.scratch.join("saved");
    for path in [&f.home, &f.state] {
        fs::rename(path, &saved).unwrap();
        platform::link_directory(&saved, path);
        assert_eq!(f.read().err(), Some(Error::Refused), "{path:?}");
        #[cfg(windows)]
        {
            junction::delete(path).unwrap();
            fs::remove_dir(path).unwrap();
        }
        #[cfg(target_os = "macos")]
        fs::remove_file(path).unwrap();
        fs::rename(&saved, path).unwrap();
        assert_eq!(f.read().unwrap().pending.as_deref(), Some(PENDING));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn ordinary_state_can_read_a_private_legacy_cache_without_writing() {
    use std::os::unix::fs::PermissionsExt;

    let f = Desktop::new(None);
    f.populate();
    fs::set_permissions(&f.home, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&f.state, fs::Permissions::from_mode(0o755)).unwrap();
    let root = platform::directory(&f.state);
    f.unchanged(|| {
        assert_eq!(
            super::acquire(&root, &f.id).err(),
            Some(super::Error::Refused)
        );
        let saved = f.read().unwrap();
        assert_eq!(saved.current.as_deref(), Some(CURRENT));
        assert_eq!(saved.pending.as_deref(), Some(PENDING));
        let held = saved.generation.unwrap();
        assert_eq!(held.manifest, b"manifest bytes");
        platform::assert_directory(&held.directory, &f.index.join(GENERATION));
    });
}

#[cfg(target_os = "macos")]
#[test]
fn handoff_rechecks_permissions_on_owned_state() {
    use std::os::unix::fs::PermissionsExt;

    let f = Desktop::new(None);
    f.populate();
    fs::set_permissions(&f.state, fs::Permissions::from_mode(0o755)).unwrap();
    let root = platform::directory(&f.state);
    let held = crate::wiki_state_acquisition::acquire_from_owned_state(&root, &f.id).unwrap();
    fs::set_permissions(&f.state, fs::Permissions::from_mode(0o775)).unwrap();
    assert_eq!(held.handoff().err(), Some(super::Error::Refused));
}

#[cfg(target_os = "macos")]
#[test]
fn ordinary_state_and_writable_ancestors_stay_unmodified() {
    use std::os::unix::fs::PermissionsExt;

    let f = Desktop::new(None);
    fs::create_dir_all(&f.state).unwrap();
    populate_index(&f.index);
    for (home, state, refused) in [
        (0o755, 0o775, true),
        (0o755, 0o700, false),
        (0o775, 0o755, true),
    ] {
        fs::set_permissions(&f.home, fs::Permissions::from_mode(home)).unwrap();
        fs::set_permissions(&f.state, fs::Permissions::from_mode(state)).unwrap();
        f.unchanged(|| {
            if refused {
                assert_eq!(f.read().err(), Some(Error::Refused));
            } else {
                assert_eq!(f.read().unwrap().current.as_deref(), Some(CURRENT));
            }
        });
    }
    fs::set_permissions(&f.home, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(f.index.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
    f.unchanged(|| assert_eq!(f.read().err(), Some(Error::Refused)));
}
