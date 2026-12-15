use super::*;
use crate::dto::JevInput;
use crate::project_tools::jev_device_keys::{VALUE_LIMIT, key_action, tests as device_tests};
use std::fs;
use std::os::unix::fs::PermissionsExt;

fn fake_tool(directory: &Path, script: &str) -> std::path::PathBuf {
    let path = directory.join("security");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[test]
fn tool_path_receives_only_the_slot_in_argv_and_the_value_on_a_pipe() {
    let temp = tempfile::tempdir().unwrap();
    let program = fake_tool(
        temp.path(),
        r#"
[ "${TYPESAFE_API_KEY+x}" = "" ] || exit 91
case "$*" in
  'default-keychain') exit 0 ;;
  'find-generic-password -s oah -a TYPESAFE_API_KEY') exit 44 ;;
  '-i')
    IFS= read -r line || exit 92
    [ "$line" = 'add-generic-password -U -s oah -a TYPESAFE_API_KEY -w fixture(synthetic)' ] || exit 93
    printf '%s\n' 'private fake tool stderr' >&2
    exit 0 ;;
  'find-generic-password -s oah -a TYPESAFE_API_KEY -w')
    printf '%s\r\n' 'fixture(synthetic)'
    exit 0 ;;
  'delete-generic-password -s oah -a TYPESAFE_API_KEY')
    exit 44 ;;
  *) exit 94 ;;
esac
"#,
    );
    let env = Env::new(temp.path())
        .unwrap()
        .with(KEY_NAME, "synthetic-env");
    let cancel = CancelToken::new();
    let store = MacKeychain {
        program: &program,
        ..MacKeychain::system(&env, &cancel)
    };
    let input = JevInput::StoreKey {
        key: "fixture(synthetic)".into(),
    };
    let saved = key_action(&input, &env, &store).unwrap();
    assert_eq!(
        serde_json::to_value(saved).unwrap(),
        serde_json::json!({
            "action": "store-key", "ok": true, "status": "added"
        })
    );
    assert!(matches!(
        store.remove(),
        Err(SlotError::Device(JevDeviceKey::Missing))
    ));
}

#[test]
fn tool_exit_and_timeout_are_classified_without_its_output() {
    let temp = tempfile::tempdir().unwrap();
    let env = Env::new(temp.path()).unwrap();
    let cancel = CancelToken::new();
    let program = temp.path().join("security");
    let mut store = MacKeychain {
        program: &program,
        ..MacKeychain::system(&env, &cancel)
    };
    assert!(matches!(
        store.read(),
        Err(SlotError::Device(JevDeviceKey::Unsupported))
    ));
    for (exit, state) in [
        (44, SlotError::Device(JevDeviceKey::Missing)),
        (36, SlotError::Device(JevDeviceKey::Locked)),
        (29, SlotError::Device(JevDeviceKey::Locked)),
        (51, SlotError::Device(JevDeviceKey::Denied)),
        (128, SlotError::Device(JevDeviceKey::Denied)),
        (1, SlotError::Device(JevDeviceKey::Error)),
    ] {
        fake_tool(
            temp.path(),
            &format!("printf 'private output' >&2\nexit {exit}"),
        );
        assert!(store.read().is_err_and(|error| error == state));
    }
    assert!(matches!(
        store.write("fixture"),
        Err(SlotError::Device(JevDeviceKey::Unsupported))
    ));
    for key in [
        "",
        "x'y",
        "x\"y",
        "x\\y",
        "x\ny",
        &"x".repeat(VALUE_LIMIT + 1),
    ] {
        assert!(matches!(store.write(key), Err(SlotError::Invalid)));
    }
    fake_tool(temp.path(), "/bin/sleep 5");
    store.deadline = Duration::from_millis(100);
    assert!(matches!(
        store.read(),
        Err(SlotError::Device(JevDeviceKey::Locked))
    ));
}

#[test]
fn interactive_ack_without_value_does_not_confirm_the_save() {
    let temp = tempfile::tempdir().unwrap();
    let program = fake_tool(
        temp.path(),
        r#"
case "$1" in
  default-keychain) exit 0 ;;
  find-generic-password) exit 44 ;;
  -i) IFS= read -r line; exit 0 ;;
  *) exit 1 ;;
esac
"#,
    );
    let env = Env::new(temp.path()).unwrap();
    let cancel = CancelToken::new();
    let store = MacKeychain {
        program: &program,
        ..MacKeychain::system(&env, &cancel)
    };
    let reply = key_action(
        &JevInput::StoreKey {
            key: "fixture".into(),
        },
        &env,
        &store,
    )
    .unwrap();
    assert!(!reply.result.ok);
    assert_eq!(reply.result.status, "error");
}

#[test]
#[ignore = "uses a unique disposable service in the login keychain"]
fn native_disposable_service_round_trip() {
    let (_id, service) = device_tests::isolated_service();
    let mut env = Env::new(std::env::temp_dir()).unwrap();
    if let Some(home) = std::env::var_os("HOME") {
        env.set("HOME", home);
    }
    let cancel = CancelToken::new();
    let store = MacKeychain {
        service: &service,
        ..MacKeychain::system(&env, &cancel)
    };
    let punctuation = "-!#$%&()*+,-./:;<=>?@[]^_`{|}~";
    let key = format!(
        "{punctuation}{}",
        "x".repeat(VALUE_LIMIT - punctuation.len())
    );
    device_tests::isolated_round_trip(&store, &key);
}
