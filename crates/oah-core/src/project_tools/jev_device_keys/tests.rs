use super::*;
use serde_json::{Value, json};
use std::cell::RefCell;

const FIXTURE_KEY: &str = "fixture(synthetic)";
const ADDED: Written = Written { replaced: false };
const UPDATED: Written = Written { replaced: true };

struct FakeStore {
    calls: RefCell<Vec<&'static str>>,
    readback: Result<&'static str, SlotError>,
    save: Result<Written, SlotError>,
    delete: Result<(), SlotError>,
}

impl Default for FakeStore {
    fn default() -> Self {
        Self {
            calls: RefCell::default(),
            readback: Ok(FIXTURE_KEY),
            save: Ok(ADDED),
            delete: Ok(()),
        }
    }
}

impl DeviceStore for FakeStore {
    fn read(&self) -> Result<Secret, SlotError> {
        self.calls.borrow_mut().push("read");
        self.readback
            .map(|key| Secret(Zeroizing::new(key.to_owned())))
    }

    fn write(&self, key: &str) -> Result<Written, SlotError> {
        assert!(key == FIXTURE_KEY || key.len() == VALUE_LIMIT);
        self.calls.borrow_mut().push("write");
        self.save
    }

    fn remove(&self) -> Result<(), SlotError> {
        self.calls.borrow_mut().push("remove");
        self.delete
    }
}

fn env() -> Env {
    Env::new(std::env::temp_dir()).unwrap()
}

fn wire(input: &JevInput, env: &Env, store: &impl DeviceStore) -> Value {
    serde_json::to_value(key_action(input, env, store).unwrap()).unwrap()
}

fn store_input(key: &str) -> JevInput {
    JevInput::StoreKey { key: key.into() }
}

#[test]
fn key_state_serializes_only_environment_presence_and_each_device_state() {
    for (readback, label) in [
        (Ok(FIXTURE_KEY), "present"),
        (Err(SlotError::Device(JevDeviceKey::Missing)), "missing"),
        (Err(SlotError::Device(JevDeviceKey::Locked)), "locked"),
        (Err(SlotError::Device(JevDeviceKey::Denied)), "denied"),
        (
            Err(SlotError::Device(JevDeviceKey::Unsupported)),
            "unsupported",
        ),
        (Err(SlotError::Device(JevDeviceKey::Error)), "error"),
    ] {
        for (environment, present) in [(None, false), (Some(""), false), (Some(FIXTURE_KEY), true)]
        {
            let mut env = env();
            if let Some(value) = environment {
                env.set(KEY_NAME, value);
            }
            let store = FakeStore {
                readback,
                ..FakeStore::default()
            };
            assert_eq!(
                wire(&JevInput::KeyState, &env, &store),
                json!({"action": "key-state", "ok": true, "status": "ok",
                       "key_state": {"environment": present, "device": label}})
            );
            assert_eq!(*store.calls.borrow(), ["read"]);
        }
    }
}

#[test]
fn store_acknowledges_only_after_matching_readback() {
    let env = env();
    let request = store_input(FIXTURE_KEY);
    for (save, readback, ok, label) in [
        (Ok(ADDED), Ok(FIXTURE_KEY), true, "added"),
        (Ok(UPDATED), Ok(FIXTURE_KEY), true, "updated"),
        (Ok(ADDED), Ok("different"), false, "unconfirmed"),
        (
            Ok(UPDATED),
            Err(SlotError::Device(JevDeviceKey::Missing)),
            false,
            "unconfirmed",
        ),
        (
            Ok(UPDATED),
            Err(SlotError::Device(JevDeviceKey::Locked)),
            false,
            "locked",
        ),
        (
            Ok(ADDED),
            Err(SlotError::Device(JevDeviceKey::Denied)),
            false,
            "denied",
        ),
        (
            Ok(ADDED),
            Err(SlotError::Device(JevDeviceKey::Unsupported)),
            false,
            "unsupported",
        ),
        (
            Ok(ADDED),
            Err(SlotError::Device(JevDeviceKey::Error)),
            false,
            "error",
        ),
        (
            Err(SlotError::Device(JevDeviceKey::Denied)),
            Ok(FIXTURE_KEY),
            false,
            "denied",
        ),
        (Err(SlotError::Invalid), Ok(FIXTURE_KEY), false, "invalid"),
        (
            Err(SlotError::Device(JevDeviceKey::Missing)),
            Ok(FIXTURE_KEY),
            false,
            "error",
        ),
    ] {
        let store = FakeStore {
            readback,
            save,
            ..FakeStore::default()
        };
        assert_eq!(
            wire(&request, &env, &store),
            json!({"action": "store-key", "ok": ok, "status": label})
        );
        let calls = store.calls.borrow();
        if save.is_ok() {
            assert_eq!(*calls, ["write", "read"]);
        } else {
            assert_eq!(*calls, ["write"]);
        }
    }
}

#[test]
fn rejects_invalid_or_unrelated_requests_without_using_the_store() {
    let env = env();
    let store = FakeStore::default();
    for key in [
        "",
        " two",
        "x\n",
        "\0",
        "\u{7f}",
        "é",
        &"x".repeat(VALUE_LIMIT + 1),
    ] {
        assert!(matches!(
            key_action(&store_input(key), &env, &store),
            Err(RunnerError::Request)
        ));
    }
    for request in [
        JevInput::PrepareTest,
        JevInput::Status,
        JevInput::AutoEnable,
    ] {
        assert!(matches!(
            key_action(&request, &env, &store),
            Err(RunnerError::Request)
        ));
    }
    assert!(store.calls.borrow().is_empty());

    let value = "x".repeat(VALUE_LIMIT);
    let store = FakeStore {
        readback: Err(SlotError::Device(JevDeviceKey::Missing)),
        ..FakeStore::default()
    };
    assert_eq!(
        wire(&store_input(&value), &env, &store)["status"],
        "unconfirmed"
    );
    assert_eq!(*store.calls.borrow(), ["write", "read"]);
}

#[test]
fn remove_uses_only_the_store_and_treats_absence_as_success() {
    let env = env().with(KEY_NAME, FIXTURE_KEY);
    for (delete, ok, label) in [
        (Ok(()), true, "removed"),
        (
            Err(SlotError::Device(JevDeviceKey::Missing)),
            true,
            "missing",
        ),
        (
            Err(SlotError::Device(JevDeviceKey::Locked)),
            false,
            "locked",
        ),
        (
            Err(SlotError::Device(JevDeviceKey::Denied)),
            false,
            "denied",
        ),
        (
            Err(SlotError::Device(JevDeviceKey::Unsupported)),
            false,
            "unsupported",
        ),
        (Err(SlotError::Device(JevDeviceKey::Error)), false, "error"),
    ] {
        let store = FakeStore {
            delete,
            ..FakeStore::default()
        };
        assert_eq!(
            wire(&JevInput::DeleteKey, &env, &store),
            json!({"action": "delete-key", "ok": ok, "status": label})
        );
        assert_eq!(*store.calls.borrow(), ["remove"]);
    }
}

#[test]
fn cancellation_before_the_action_and_during_save_readback() {
    let env = env();
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(device_key_action(&env, &cancel, &JevInput::KeyState).is_err_and(|e| e.is_cancelled()));
    let store = FakeStore {
        readback: Err(SlotError::Cancelled),
        ..FakeStore::default()
    };
    assert!(matches!(
        key_action(&store_input(FIXTURE_KEY), &env, &store),
        Err(RunnerError::Cancelled {
            may_have_changed: true
        })
    ));
}

#[cfg(not(any(target_os = "macos", windows)))]
#[test]
fn public_route_reports_unsupported_without_a_project() {
    let env = env().with(KEY_NAME, FIXTURE_KEY);
    let reply = device_key_action(&env, &CancelToken::new(), &JevInput::KeyState).unwrap();
    assert_eq!(
        serde_json::to_value(reply).unwrap(),
        json!({"action": "key-state", "ok": true, "status": "ok",
               "key_state": {"environment": true, "device": "unsupported"}})
    );
}

#[cfg(any(target_os = "macos", windows))]
pub(super) fn isolated_service() -> (tempfile::TempDir, String) {
    let id = tempfile::Builder::new()
        .prefix("oah-jev-test-")
        .tempdir()
        .unwrap();
    let service = id.path().file_name().unwrap().to_str().unwrap().to_owned();
    (id, service)
}

#[cfg(any(target_os = "macos", windows))]
pub(super) fn isolated_round_trip(store: &impl DeviceStore, second: &str) {
    let env = env();
    assert!(matches!(
        store.read(),
        Err(SlotError::Device(JevDeviceKey::Missing))
    ));
    struct Cleanup<'a, S: DeviceStore>(&'a S);
    impl<S: DeviceStore> Drop for Cleanup<'_, S> {
        fn drop(&mut self) {
            let _ = self.0.remove();
        }
    }
    let _cleanup = Cleanup(store);

    assert_eq!(
        wire(&JevInput::KeyState, &env, store)["key_state"]["device"],
        "missing"
    );
    assert_eq!(
        wire(&store_input(FIXTURE_KEY), &env, store)["status"],
        "added"
    );
    assert!(store.read().is_ok_and(|saved| saved.matches(FIXTURE_KEY)));
    assert_eq!(wire(&store_input(second), &env, store)["status"], "updated");
    assert!(store.read().is_ok_and(|saved| saved.matches(second)));
    assert_eq!(
        wire(&JevInput::KeyState, &env, store)["key_state"]["device"],
        "present"
    );
    assert_eq!(wire(&JevInput::DeleteKey, &env, store)["status"], "removed");
    assert_eq!(wire(&JevInput::DeleteKey, &env, store)["status"], "missing");
    assert!(matches!(
        store.read(),
        Err(SlotError::Device(JevDeviceKey::Missing))
    ));
}
