use super::*;
use crate::app::Session;
use crate::dto::JevResult;
use crate::project_tools::runner::{RunnerError, SIDECAR_NAME};
use crate::tasks::NoProgress;
use serde_json::{json, to_value};
use std::fs;

#[test]
fn device_keys_use_the_native_reply_without_a_project_or_sidecar() {
    let folder = tempfile::tempdir().unwrap();
    let env = Env::new(folder.path())
        .unwrap()
        .with("TYPESAFE_API_KEY", "fixture-env-key");
    let session = Session::new(env);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);

    let cases = [
        (JevInput::KeyState, "key-state", "ok", Some("missing")),
        (JevInput::KeyState, "key-state", "ok", Some("locked")),
        (
            JevInput::StoreKey {
                key: "fixture-device-key".into(),
            },
            "store-key",
            "added",
            None,
        ),
        (JevInput::DeleteKey, "delete-key", "removed", None),
    ];
    for (input, action, status, device) in cases {
        let mut native = json!({ "ok": true, "status": status });
        let mut expected = json!({ "action": action, "ok": true, "status": status });
        if let Some(device) = device {
            native["key_state"] = json!({ "environment": true, "device": device });
            expected["key_state"] = json!({ "environment": false, "device": device });
        }
        let reply = device_jev_action_with(&ctx, &input, unexpected_runner, |_, _, input| {
            Ok(JevDeviceReply {
                action: input.action(),
                result: serde_json::from_value::<JevResult>(native).unwrap(),
            })
        })
        .unwrap();
        assert_eq!(to_value(reply).unwrap(), expected, "{action}");
    }
}

fn unexpected_key_store(_: &Env, _: &CancelToken, _: &JevInput) -> Result<JevDeviceReply, Error> {
    panic!("reached the key store outside an authorized device key action");
}

fn unexpected_runner() -> PathBuf {
    panic!("resolved the absent runner");
}

fn device_without_runner_or_keys(ctx: &Ctx<'_>, input: &JevInput) -> Result<JevDeviceReply, Error> {
    device_jev_action_with(ctx, input, unexpected_runner, unexpected_key_store)
}

#[test]
fn device_auto_uses_native_preferences_without_a_sidecar_or_key_store() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().join("device");
    let project = folder.path().join("project");
    fs::create_dir(&project).unwrap();
    let config = project.join("config.toml");
    fs::write(&config, b"[rerank]\nenabled = false\n").unwrap();
    let session = Session::new(Env::new(&project).unwrap().with("OAH_HOME", &home));
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);

    let path = home.join("state/jev/auto.json");
    for (index, (input, enabled)) in [
        (JevInput::AutoStatus, false),
        (JevInput::AutoEnable, true),
        (JevInput::AutoStatus, true),
        (JevInput::AutoDisable, false),
        (JevInput::AutoStatus, false),
    ]
    .into_iter()
    .enumerate()
    {
        let action = input.action();
        let reply = device_without_runner_or_keys(&ctx, &input).unwrap();
        assert_eq!(
            to_value(reply).unwrap(),
            json!({"action": action, "ok": true, "status": "ok", "auto_enabled": enabled})
        );
        if index == 0 {
            assert!(!home.exists());
        } else {
            let record: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(record, json!({"schema": 1, "enabled": enabled}));
        }
    }
    assert_eq!(fs::read(&config).unwrap(), b"[rerank]\nenabled = false\n");
    assert_eq!(fs::read_dir(project).unwrap().count(), 1);
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn auto_preference_refuses_bad_device_state_and_respects_cancellation() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().join("home");
    let env = Env::new(folder.path())
        .unwrap()
        .with(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, &home);
    let session = Session::new(env.clone());
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let path = home.join(".oah/state/jev/auto.json");
    let refused =
        |input: &JevInput| json!({"action": input.action(), "ok": false, "status": "device-state"});

    for env in [
        Env::new(folder.path()).unwrap(),
        env.with("OAH_HOME", "relative"),
    ] {
        let session = Session::new(env);
        for input in [
            JevInput::AutoStatus,
            JevInput::AutoEnable,
            JevInput::AutoDisable,
        ] {
            let reply =
                device_without_runner_or_keys(&session.ctx(&cancel, &NoProgress), &input).unwrap();
            assert_eq!(to_value(reply).unwrap(), refused(&input));
        }
    }
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);

    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let utf16: Vec<_> =
        r#"{"schema":1,"enabled":true}"#.encode_utf16().flat_map(u16::to_le_bytes).collect();
    fs::write(&path, utf16).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert_eq!(
        device_without_runner_or_keys(&ctx, &JevInput::AutoStatus)
            .unwrap()
            .result
            .auto_enabled,
        Some(true)
    );
    let oversized = [br#"{"schema":1,"enabled":true}"#.as_slice(), &[b' '; 1024]].concat();
    for invalid in [
        b"[1,true]".as_slice(),
        br#"{"schema":true,"enabled":true}"#,
        br#"{"schema":1.0,"enabled":true}"#,
        br#"{"schema":1,"enabled":1}"#,
        br#"{"schema":1,"enabled":true,"enabled":false}"#,
        br#"{"schema":1,"enabled":true,"extra":0}"#,
        &oversized,
    ] {
        fs::write(&path, invalid).unwrap();
        let reply = device_without_runner_or_keys(&ctx, &JevInput::AutoStatus).unwrap();
        assert_eq!(to_value(reply).unwrap(), refused(&JevInput::AutoStatus));
        assert_eq!(fs::read(&path).unwrap(), invalid);
    }
    device_without_runner_or_keys(&ctx, &JevInput::AutoEnable).unwrap();
    let original = fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&original).unwrap(),
        json!({"schema": 1, "enabled": true})
    );

    cancel.cancel();
    for input in [
        JevInput::AutoStatus,
        JevInput::AutoEnable,
        JevInput::AutoDisable,
    ] {
        let reply = device_without_runner_or_keys(&ctx, &input);
        assert!(reply.is_err_and(|error| error.is_cancelled()));
    }
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn auto_preference_preserves_file_access_and_replaces_atomically() {
    use std::io::Read;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().join("device");
    let alias = folder.path().join("alias");
    symlink(&home, &alias).unwrap();
    let session = Session::new(Env::new(folder.path()).unwrap().with("OAH_HOME", &alias));
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let run = |input| device_without_runner_or_keys(&ctx, &input).unwrap().result;
    assert_eq!(run(JevInput::AutoStatus).auto_enabled, Some(false));
    assert!(!home.exists());
    assert_eq!(run(JevInput::AutoEnable).auto_enabled, Some(true));
    let path = home.join("state/jev/auto.json");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let first = fs::read(&path).unwrap();
    let mut previous = fs::File::open(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o622)).unwrap();
    assert_eq!(run(JevInput::AutoStatus).status, "device-state");
    assert_eq!(run(JevInput::AutoDisable).auto_enabled, Some(false));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut bytes = Vec::new();
    previous.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, first);
    assert_eq!(run(JevInput::AutoStatus).auto_enabled, Some(false));

    fs::remove_file(&path).unwrap();
    let target = folder.path().join("other.json");
    fs::write(&target, first.clone()).unwrap();
    symlink(&target, &path).unwrap();
    assert_eq!(run(JevInput::AutoStatus).status, "device-state");
    assert_eq!(run(JevInput::AutoDisable).auto_enabled, Some(false));
    assert_eq!(fs::read(&target).unwrap(), first);
    assert!(!fs::symlink_metadata(&path).unwrap().is_symlink());
}

#[test]
fn the_project_and_device_request_guards_keep_their_existing_boundaries() {
    let folder = tempfile::tempdir().unwrap();
    let missing_runner = folder.path().join(SIDECAR_NAME);
    let session = Session::new(Env::new(folder.path()).unwrap());
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);

    let device = device_without_runner_or_keys(&ctx, &JevInput::Status);
    assert!(matches!(
        device,
        Err(Error::ProjectTools(RunnerError::Request))
    ));

    let project = project_jev_action(
        &ctx,
        WorkflowProjectReq {
            project_id: "fixture-project".into(),
            input: JevInput::KeyState,
        },
        missing_runner,
    );
    assert!(matches!(
        project,
        Err(Error::ProjectTools(RunnerError::Request))
    ));

    cancel.cancel();
    let cancelled = device_without_runner_or_keys(&ctx, &JevInput::DeleteKey);
    assert!(cancelled.is_err_and(|error| error.is_cancelled()));
}
