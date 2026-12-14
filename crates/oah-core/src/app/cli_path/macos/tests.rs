use super::*;
use crate::app::Session;
use crate::paths::Env;
use crate::tasks::{CancelToken, NoProgress};

#[test]
fn registration_releases_the_home_lock_with_a_duplicate_descriptor_open() {
    let temp = tempfile::tempdir().unwrap();
    let home = fs::canonicalize(temp.path()).unwrap();
    let env = Env::new(&home).unwrap().with("HOME", &home);
    let session = Session::new(env);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let dest = home.join("checked-oah");
    fs::write(&dest, b"checked").unwrap();
    let cli = Cli {
        ctx: &ctx,
        path: &dest,
        bundled: &dest,
        checked: b"checked",
    };
    let link = home.join(".local/bin/oah");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    fs::write(&link, b"another command").unwrap();
    let folder = File::open(&home).unwrap();
    let inherited = folder.try_clone().unwrap();
    let mut target = Home {
        path: &home,
        folder,
        local: BoundFolder::open(&home, ".local").unwrap(),
    };

    let result = inspect(&cli, &mut target, true).unwrap();
    assert_eq!(result.state, State::Conflict);
    drop(target);
    let next_install = File::open(&home).unwrap();
    next_install.try_lock().unwrap();
    next_install.unlock().unwrap();
    drop(inherited);
}

#[test]
fn a_concurrent_edit_rolls_back_only_a_new_link() {
    for (exists, change_group) in [(false, false), (true, false), (false, true), (true, true)] {
        let temp = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(temp.path()).unwrap();
        let folder = File::open(&home).unwrap();
        let dest = home.join("checked");
        fs::write(&dest, b"checked").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o700)).unwrap();
        let env = Env::new(&home).unwrap().with("HOME", &home);
        let session = Session::new(env);
        let token = CancelToken::new();
        let ctx = session.ctx(&token, &NoProgress);
        let cli = Cli {
            ctx: &ctx,
            path: &dest,
            bundled: &dest,
            checked: b"checked",
        };
        let link = home.join(".local/bin/oah");
        let name = home.join(".zprofile");
        if exists {
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&dest, &link).unwrap();
        }
        if exists || change_group {
            fs::write(&name, "# old").unwrap();
        }
        let before = profile(&cli, &home, &folder).unwrap();
        let mut target = Home {
            path: &home,
            folder,
            local: BoundFolder::open(&home, ".local").unwrap(),
        };
        let original = if change_group {
            let old = target.folder.metadata().unwrap().gid();
            let other = rustix::process::getgroups()
                .unwrap()
                .into_iter()
                .find(|g| g.as_raw() != old)
                .unwrap();
            rustix::fs::fchown(&target.folder, None, Some(other)).unwrap();
            assert_ne!(fs::metadata(&name).unwrap().gid(), other.as_raw());
            "# old"
        } else {
            fs::write(&name, "concurrent edit").unwrap();
            "concurrent edit"
        };
        let setup = Setup {
            link_exists: exists,
            profile: before,
        };
        let inode = fs::metadata(&name).unwrap().ino();
        let Error::Fsx(error) = apply(&cli, &mut target, &setup).unwrap_err() else {
            panic!("expected a publication error")
        };
        assert_eq!(error.path(), name);
        target.local.discard().unwrap();
        assert_eq!(fs::metadata(&name).unwrap().ino(), inode);
        assert_eq!(fs::read_to_string(&name).unwrap(), original);
        if exists {
            assert_eq!(fs::read_link(link).unwrap(), dest);
        } else {
            assert!(!home.join(".local").exists());
        }
        assert!(fs::read_dir(&home).unwrap().all(|f| {
            !f.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".oah-path-")
        }));
    }
}

#[test]
fn changed_bundle_during_apply_keeps_the_verification_error_and_removes_its_link() {
    let temp = tempfile::tempdir().unwrap();
    let home = fs::canonicalize(temp.path()).unwrap();
    let env = Env::new(&home).unwrap().with("HOME", &home);
    let session = Session::new(env);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let copy = home.join("copy");
    let bundle = home.join("bundle");
    fs::write(&copy, b"checked").unwrap();
    fs::write(&bundle, b"changed").unwrap();
    let cli = Cli {
        ctx: &ctx,
        path: &copy,
        bundled: &bundle,
        checked: b"checked",
    };
    let mut target = Home {
        path: &home,
        folder: File::open(&home).unwrap(),
        local: BoundFolder::open(&home, ".local").unwrap(),
    };
    let setup = Setup {
        link_exists: false,
        profile: Profile::Write(".zprofile", None),
    };
    let Error::Fsx(err) = apply(&cli, &mut target, &setup).unwrap_err() else {
        panic!("expected verification failure")
    };
    assert_eq!(err.kind(), FsxErrorKind::Unverified);
    assert_eq!(err.path(), bundle);
    target.local.discard().unwrap();
    assert!(!home.join(".local").exists());
    assert!(!home.join(".zprofile").exists());
}
