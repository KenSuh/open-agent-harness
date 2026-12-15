use super::*;
use crate::project_tools::jev_device_keys::tests as device_tests;
use windows_sys::Win32::Security::Credentials::CRED_PERSIST_SESSION;

#[test]
fn system_target_and_win32_statuses_match_the_existing_generic_slot() {
    let system = WindowsCredentials::system();
    assert_eq!(system.target(), wide("oah:TYPESAFE_API_KEY"));
    assert_eq!(system.service, "oah");
    assert_eq!(system.persist, CRED_PERSIST_LOCAL_MACHINE);
    for (code, state) in [
        (ERROR_NOT_FOUND, SlotError::Device(JevDeviceKey::Missing)),
        (
            ERROR_NO_SUCH_LOGON_SESSION,
            SlotError::Device(JevDeviceKey::Locked),
        ),
        (ERROR_ACCESS_DENIED, SlotError::Device(JevDeviceKey::Denied)),
        (87, SlotError::Device(JevDeviceKey::Error)),
    ] {
        assert_eq!(error_state(code), state);
    }
}

#[test]
fn legacy_utf16le_blobs_accept_only_valid_text_and_drop_terminal_nuls() {
    let text = "fixture-\u{d0a4}-\u{1f511}";
    let units = wide(&format!("{text}\0"));
    let bytes: Vec<_> = units.into_iter().flat_map(u16::to_le_bytes).collect();
    assert!(decode_blob(&bytes).is_ok_and(|saved| saved.matches(text)));
    for malformed in [&[1][..], &[0, 0], &[0, 216], &[]] {
        assert!(matches!(
            decode_blob(malformed),
            Err(SlotError::Device(JevDeviceKey::Error))
        ));
    }
}

#[test]
#[ignore = "uses a unique disposable generic credential with session-only persistence"]
fn native_disposable_session_round_trip() {
    let (_id, service) = device_tests::isolated_service();
    let store = WindowsCredentials {
        service: &service,
        persist: CRED_PERSIST_SESSION,
    };
    if matches!(store.read(), Err(SlotError::Device(JevDeviceKey::Locked))) {
        assert!(matches!(
            store.write("fixture"),
            Err(SlotError::Device(JevDeviceKey::Locked))
        ));
        assert!(matches!(
            store.remove(),
            Err(SlotError::Device(JevDeviceKey::Locked))
        ));
        eprintln!("Credential Manager has no credential set in this Windows logon session.");
        return;
    }
    device_tests::isolated_round_trip(&store, &"x".repeat(super::super::VALUE_LIMIT));
}
