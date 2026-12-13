use super::tests::PrivateKey;
use super::*;
use crate::app::{Session, app_info, cli_path::notify, lock};
use crate::dto::Empty;
use crate::paths::{self, Env};
use crate::tasks::{CancelToken, NoProgress};
use std::fs;
use std::path::PathBuf;
use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

struct Fixture {
    key: PrivateKey,
    root: PathBuf,
    path: PathBuf,
    bundle: PathBuf,
    env: Env,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = paths::canonical_folder(tmp.path()).unwrap();
        let key = PrivateKey::create(&root);
        let env = Env::new(&root)
            .unwrap()
            .with("USERPROFILE", root.join("Long User Name"))
            .with("PATHEXT", ".COM;.EXE;.BAT;.CMD;.CMD_X");
        let path = paths::cli_bin(&env).unwrap();
        let bundle = root.join("bundle.exe");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"verified").unwrap();
        fs::copy(&path, &bundle).unwrap();
        Self {
            key,
            root,
            path,
            bundle,
            env,
            _temp: tmp,
        }
    }

    fn with_cli<T>(&self, run: impl FnOnce(&Cli<'_>) -> T) -> T {
        let session = Session::new(self.env.clone());
        let token = CancelToken::new();
        let ctx = session.ctx(&token, &NoProgress);
        run(&Cli {
            ctx: &ctx,
            path: &self.path,
            bundled: &self.bundle,
            checked: b"verified",
        })
    }
}

#[test]
fn private_search_preserves_foreign_entries_and_observes_machine_user_process_order() {
    let mut f = Fixture::new();
    let machine = f.root.join("machine;tools");
    let user = f.root.join("user");
    let process = f.root.join("process");
    let file = f.root.join("file");
    fs::write(&file, "not a directory").unwrap();
    for folder in [&machine, &user, &process] {
        fs::create_dir_all(folder.join("oah")).unwrap();
        fs::create_dir(folder.join("oah.exe")).unwrap();
        fs::write(folder.join("oah.cmd"), "@echo existing").unwrap();
    }
    let source = Value {
        raw: format!(r#"%OLD_SDK%\bin;"{}";."#, machine.display()),
        expand: true,
    };
    let original = Value {
        raw: format!(r#"{};;%MISSING%;{};한글;"#, file.display(), user.display()),
        expand: true,
    };
    replace(&f.key.0, None, &original).unwrap();
    f.env
        .set("PATH", format!(r#".;%UNSET%;"bad; {}"#, process.display()));
    f.with_cli(|cli| {
        let run = |apply| register_at(cli, apply, &f.key.0, Some(source.clone())).unwrap();
        for folder in [&machine, &user, &process] {
            let rival = folder.join("oah.cmd");
            assert_eq!(run(true), (at(cli.ctx, State::Conflict, &rival), false));
            assert_eq!(f.key.value().as_ref(), Some(&original));
            fs::remove_file(rival).unwrap();
        }
        assert_eq!(run(false).0.state, State::NotInstalled);
        assert_eq!(run(true).0.state, State::Installed);
        assert!(!run(true).1);
        let saved = f.key.value().unwrap();
        assert!(saved.expand);
        assert_eq!(
            saved.raw,
            format!("{}{}", original.raw, f.path.parent().unwrap().display())
        );
    });
}

#[test]
fn private_search_finds_launcher_without_write_access() {
    let mut f = Fixture::new();
    let folder = f.root.join("read-only");
    fs::create_dir(&folder).unwrap();
    let rival = folder.join("oah.cmd");
    fs::write(&rival, "@echo existing").unwrap();
    let tool = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32/icacls.exe");
    let acl = std::process::Command::new(tool)
        .arg(&folder)
        .args(["/deny", "*S-1-1-0:(WD,AD)"])
        .output()
        .unwrap();
    assert!(acl.status.success(), "{acl:?}");
    assert_eq!(
        fs::write(folder.join("new"), "").unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    f.env.set("PATH", &folder);
    f.with_cli(|cli| {
        assert_eq!(
            register_at(cli, true, &f.key.0, None).unwrap(),
            (at(cli.ctx, State::Conflict, &rival), false)
        );
        assert_eq!(f.key.value(), None);
    });
}

#[test]
fn private_short_name_alias_is_already_registered() {
    let f = Fixture::new();
    let folder = f.path.parent().unwrap().to_str().unwrap();
    let mut buf = vec![0u16; MAX_UNITS];
    // SAFETY: the name is terminated and the writable capacity is in UTF-16 units.
    let len = unsafe {
        GetShortPathNameW(
            wide(folder).as_ptr(),
            buf.as_mut_ptr(),
            u32::try_from(buf.len()).unwrap(),
        )
    } as usize;
    assert!(len > 0 && len < buf.len());
    let short = String::from_utf16(&buf[..len]).unwrap();
    eprintln!("DISTINCT_SHORT_NAME={}", short != folder);
    let original = Value {
        raw: short,
        expand: false,
    };
    replace(&f.key.0, None, &original).unwrap();
    f.with_cli(|cli| {
        for install in [false, true] {
            assert_eq!(
                register_at(cli, install, &f.key.0, None).unwrap(),
                (at(cli.ctx, State::Installed, &f.path), false)
            );
            assert_eq!(f.key.value().as_ref(), Some(&original));
        }
    });
}

fn assert_error(err: Error, kind: FsxErrorKind, path: &Path) {
    let Error::Fsx(error) = err else {
        panic!("{err:?}")
    };
    assert_eq!(error.kind(), kind);
    assert_eq!(error.path(), path);
}

#[test]
fn committed_path_or_identity_change_is_unverified_at_its_own_path() {
    let f = Fixture::new();
    f.with_cli(|cli| {
        assert!(register_at(cli, true, &f.key.0, None).unwrap().1);
        let saved = f.key.value().unwrap();
        for path in [&f.bundle, &f.path] {
            fs::write(path, b"replaced").unwrap();
            assert_error(
                confirm(&f.key.0, &saved, cli).unwrap_err(),
                FsxErrorKind::Unverified,
                path,
            );
            assert_eq!(f.key.value().as_ref(), Some(&saved));
            fs::write(path, b"verified").unwrap();
        }
        let other = saved.append(r"C:\different").unwrap();
        replace(&f.key.0, Some(&saved), &other).unwrap();
        assert_error(
            confirm(&f.key.0, &saved, cli).unwrap_err(),
            FsxErrorKind::Unverified,
            Path::new(&f.key.0),
        );
        assert_eq!(f.key.value(), Some(other));
    });
}

#[test]
fn invalid_input_is_attributed_before_writing() {
    let mut f = Fixture::new();
    use std::os::windows::ffi::OsStringExt;
    f.env.set("PATH", std::ffi::OsString::from_wide(&[0xd800]));
    f.with_cli(|cli| {
        assert_error(
            register_at(cli, true, &f.key.0, None).unwrap_err(),
            FsxErrorKind::Io,
            Path::new("PATH"),
        )
    });
    f.env.remove("PATH");
    let machine = Value {
        raw: "%TOO_LONG%".into(),
        expand: true,
    };
    f.env.set("TOO_LONG", "X".repeat(MAX_UNITS));
    f.with_cli(|cli| {
        assert_error(
            register_at(cli, true, &f.key.0, Some(machine)).unwrap_err(),
            FsxErrorKind::Io,
            Path::new(MACHINE),
        )
    });
    f.env.set("PATHEXT", ".EXE;../cmd");
    f.with_cli(|cli| {
        assert_error(
            register_at(cli, true, &f.key.0, None).unwrap_err(),
            FsxErrorKind::Io,
            Path::new("PATHEXT"),
        )
    });
    f.env.set("PATHEXT", ".COM");
    f.with_cli(|cli| {
        assert_eq!(
            register_at(cli, true, &f.key.0, None).unwrap().0.state,
            State::Unavailable
        )
    });
    f.path = f.root.join("bad%dir").join("oah.exe");
    f.with_cli(|cli| {
        assert_eq!(
            register_at(cli, true, &f.key.0, None).unwrap().0,
            at(cli.ctx, State::Conflict, f.path.parent().unwrap())
        )
    });
    assert_eq!(f.key.value(), None);
}

#[test]
fn delayed_notification_releases_cli_before_app_info() {
    let f = Fixture::new();
    f.with_cli(|cli| {
        assert!(register_at(cli, true, &f.key.0, None).unwrap().1);
        let ctx = *cli.ctx;
        std::thread::scope(|scope| {
            let held = lock(&ctx.session.cli);
            let result = notify(held, cli.path, || {
                let (tx, rx) = std::sync::mpsc::channel();
                scope.spawn(move || tx.send(app_info(&ctx, Empty {}).unwrap().version).unwrap());
                let version = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
                assert_eq!(version, crate::VERSION);
                false
            });
            assert_error(result.unwrap_err(), FsxErrorKind::Unverified, cli.path);
        });
        assert!(f.key.value().is_some());
    });
}
