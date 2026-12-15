use super::*;
use crate::app::Session;
use crate::dto::JevResult;
use crate::project_tools::runner::{RunnerError, SIDECAR_NAME};
use crate::tasks::NoProgress;
use serde_json::{json, to_value};

#[test]
fn device_keys_use_the_native_reply_without_a_project_or_sidecar() {
    let folder = tempfile::tempdir().unwrap();
    let missing_runner = folder.path().join(SIDECAR_NAME);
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
        let reply = device_jev_action_with(
            &ctx,
            &input,
            || panic!("resolved the absent runner at {}", missing_runner.display()),
            |_, _, input| {
                Ok(JevDeviceReply {
                    action: input.action(),
                    result: serde_json::from_value::<JevResult>(native).unwrap(),
                })
            },
        )
        .unwrap();
        assert_eq!(to_value(reply).unwrap(), expected, "{action}");
    }
}

fn unexpected_key_store(_: &Env, _: &CancelToken, _: &JevInput) -> Result<JevDeviceReply, Error> {
    panic!("reached the key store outside an authorized device key action");
}

fn unexpected_runner() -> PathBuf {
    panic!("resolved the runner for a request that should have been rejected");
}

#[test]
fn the_sidecar_and_request_guards_keep_their_existing_boundaries() {
    let folder = tempfile::tempdir().unwrap();
    let missing_runner = folder.path().join(SIDECAR_NAME);
    let session = Session::new(Env::new(folder.path()).unwrap());
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);

    for input in [
        JevInput::AutoStatus,
        JevInput::AutoEnable,
        JevInput::AutoDisable,
        JevInput::PrepareTest,
        JevInput::Test {
            token: "fixture-test-token".into(),
        },
    ] {
        let action = input.action();
        let reply = device_jev_action_with(
            &ctx,
            &input,
            || missing_runner.clone(),
            unexpected_key_store,
        );
        assert!(
            matches!(reply, Err(Error::ProjectTools(RunnerError::Unavailable))),
            "{action}"
        );
    }

    let device = device_jev_action_with(
        &ctx,
        &JevInput::Status,
        unexpected_runner,
        unexpected_key_store,
    );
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
    let cancelled = device_jev_action_with(
        &ctx,
        &JevInput::DeleteKey,
        unexpected_runner,
        unexpected_key_store,
    );
    assert!(cancelled.is_err_and(|error| error.is_cancelled()));
}
