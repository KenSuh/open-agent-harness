use super::*;
use crate::app::cli_path::state;
use crate::app::{Session, cli_copy};
use crate::dto::CliState;
use crate::paths::{self, Env};
use crate::tasks::{CancelToken, NoProgress};
use std::fs;
use windows_sys::Win32::System::Registry::{
    KEY_SET_VALUE, REG_CREATED_NEW_KEY, RegCreateKeyExW, RegDeleteKeyW,
};

pub(super) struct PrivateKey(pub(super) String);

impl PrivateKey {
    pub(super) fn create(root: &Path) -> Self {
        let name = format!(
            r"Software\oah-path-test-{}",
            root.file_name().unwrap().to_string_lossy()
        );
        let mut handle = null_mut();
        let mut disposition = 0;
        // SAFETY: the generated subkey is NUL-terminated, both outputs are live, and only a new key is owned.
        check(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(&name).as_ptr(),
                0,
                null(),
                0,
                KEY_SET_VALUE,
                null(),
                &mut handle,
                &mut disposition,
            )
        })
        .unwrap();
        drop(Key(handle));
        assert_eq!(disposition, REG_CREATED_NEW_KEY);
        Self(name)
    }

    pub(super) fn value(&self) -> Option<Value> {
        read(HKEY_CURRENT_USER, &self.0).unwrap()
    }
}

impl Drop for PrivateKey {
    fn drop(&mut self) {
        // SAFETY: the terminated private key name is live until the deletion returns.
        let code = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, wide(&self.0).as_ptr()) };
        assert_eq!(code, ERROR_SUCCESS);
    }
}

#[test]
fn private_missing_key_can_be_created_without_overwriting_a_value() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = PrivateKey::create(tmp.path());
    let name = format!(r"{}\Environment", parent.0);
    let value = Value::default().append(r"C:\owned").unwrap();
    replace(&name, None, &value).unwrap();
    let key = PrivateKey(name);
    assert_eq!(key.value(), Some(value));
}

#[test]
fn private_registry_round_trip_preserves_type_and_refuses_stale_updates() {
    for expand in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let key = PrivateKey::create(tmp.path());
        assert_eq!(key.value(), None);
        let original = Value {
            raw: r#""C:\one two";;C:\기존;"#.into(),
            expand,
        };
        replace(&key.0, None, &original).unwrap();
        let next = original.append(r"C:\bin").unwrap();
        assert!(replace(&key.0, None, &next).is_err());
        let malformed = Value {
            raw: "C:\\one\0C:\\two".into(),
            expand,
        };
        assert!(replace(&key.0, Some(&original), &malformed).is_err());
        assert_eq!(key.value(), Some(original.clone()));
        replace(&key.0, Some(&original), &next).unwrap();
        assert_eq!(key.value(), Some(next));
    }
}

#[test]
fn private_user_path_checks_machine_conflicts_and_registers_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = paths::canonical_folder(tmp.path()).unwrap();
    let key = PrivateKey::create(&root);
    let home = root.join("A B 한글");
    let tools = home.join("Tools");
    fs::create_dir_all(&tools).unwrap();
    let mut env = Env::new(&root)
        .unwrap()
        .with("USERPROFILE", &home)
        .with("OPEN_AGENT_HARNESS_PYTHON", "invalid")
        .with("PATHEXT", ".COM;.EXE;.CMD;.BAT");
    for name in ["SystemRoot", "windir", "TEMP", "TMP", "ComSpec"] {
        if let Some(value) = std::env::var_os(name) {
            env.set(name, value);
        }
    }
    let path = paths::cli_bin(&env).unwrap();
    let session = Session::new(env);
    let token = CancelToken::new();
    let ctx = session.ctx(&token, &NoProgress);
    let native = std::env::var_os("OAH_TEST_NATIVE_CLI");
    if let Some(exe) = &native {
        assert_eq!(cli_copy(&ctx, Path::new(exe)).state, CliState::Copied);
    } else {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"fixture").unwrap();
    }
    let bundle = if let Some(native) = &native {
        std::path::PathBuf::from(native)
    } else {
        let bundle = root.join("bundle.exe");
        fs::copy(&path, &bundle).unwrap();
        bundle
    };
    let checked = fs::read(&path).unwrap();
    let cli = Cli {
        ctx: &ctx,
        path: &path,
        bundled: &bundle,
        checked: &checked,
    };
    let run = |apply, machine| register_at(&cli, apply, &key.0, machine).unwrap();
    let original = Value {
        raw: r"%USERPROFILE%\Tools".into(),
        expand: true,
    };
    fs::write(tools.join("oah.cmd"), b"python").unwrap();
    assert_eq!(run(true, Some(original.clone())).0.state, State::Conflict);
    assert_eq!(key.value(), None);
    replace(&key.0, None, &original).unwrap();
    assert_eq!(run(true, None).0.state, State::Conflict);
    assert_eq!(key.value(), Some(original.clone()));
    fs::remove_file(tools.join("oah.cmd")).unwrap();
    fs::create_dir(tools.join("oah")).unwrap();
    assert_eq!(run(false, None), (state(State::NotInstalled), false));
    assert_eq!(key.value(), Some(original.clone()));
    let installed = at(&ctx, State::Installed, &path);
    assert_eq!(run(true, None), (installed.clone(), true));
    assert_eq!(run(true, None), (installed.clone(), false));
    assert_eq!(run(false, None), (installed, false));
    let saved = key.value().unwrap();
    assert_eq!(
        saved,
        original
            .append(path.parent().unwrap().to_str().unwrap())
            .unwrap()
    );
    if native.is_some() {
        let output = std::process::Command::new(ctx.env.var("ComSpec").unwrap())
            .current_dir(&home)
            .env_clear()
            .envs(ctx.env.vars())
            .env_remove("OPEN_AGENT_HARNESS_PYTHON")
            .env("PATH", saved.expanded(ctx.env).unwrap())
            .args(["/d", "/c", "oah --version"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            format!("oah {}", crate::VERSION)
        );
    }
}
