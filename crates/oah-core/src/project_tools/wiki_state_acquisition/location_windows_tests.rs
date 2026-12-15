use std::io::{Read, Seek};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetKernelObjectSecurity,
    OWNER_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, READ_CONTROL,
};

use super::*;

#[test]
fn access_denied_legacy_record_rebuilds_without_changing_legacy_state() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    let legacy = fixture.seed_legacy(&session);
    let current = legacy.join("current.json");
    let mut observer = File::open(&current).unwrap();
    icacls(&current, &["/deny", "*S-1-1-0:(RD)"]);
    assert_eq!(
        File::open(&current).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );

    let ancestors = descriptors(&fixture.state, &legacy);
    let current_security = security(&observer);
    assert_rebuilt(&fixture, &session, &id, Error::AccessDenied);

    observer.rewind().unwrap();
    let mut bytes = Vec::new();
    observer.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, CURRENT);
    assert_eq!(security(&observer), current_security);
    assert_eq!(descriptors(&fixture.state, &legacy), ancestors);
    assert_eq!(fs::read(legacy.join("pending.json")).unwrap(), PENDING);
    assert_eq!(
        fs::read(legacy.join("generations/g-ready/manifest.json")).unwrap(),
        MANIFEST
    );
}

#[test]
#[ignore = "requires a Windows token allowed to assign BUILTIN\\Administrators ownership"]
fn readable_administrators_owned_legacy_record_rebuilds_without_changing_owner() {
    for (name, bytes) in [("pending.json", PENDING), ("build.lock", b"lock")] {
        let fixture = Fixture::new();
        let (session, id) = fixture.open();
        let legacy = fixture.seed_legacy(&session);
        let entry = legacy.join(name);
        if name == "build.lock" {
            write(&entry, bytes);
        }
        icacls(&entry, &["/setowner", "*S-1-5-32-544"]);
        let before = security(&File::open(&entry).unwrap());

        assert_rebuilt(&fixture, &session, &id, Error::OwnedByAdministrators);

        assert_eq!(security(&File::open(&entry).unwrap()), before);
        assert_eq!(fs::read(&entry).unwrap(), bytes);
    }
}

#[test]
fn a_readable_legacy_lock_without_write_access_selects_a_private_lock() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    let legacy = fixture.seed_legacy(&session);
    let legacy_lock = legacy.join("build.lock");
    write(&legacy_lock, b"legacy lock");
    icacls(&legacy_lock, &["/deny", "*S-1-1-0:(WD)"]);
    let before = security(&File::open(&legacy_lock).unwrap());

    assert_rebuilt(&fixture, &session, &id, Error::AccessDenied);

    assert_eq!(security(&File::open(&legacy_lock).unwrap()), before);
    assert_eq!(fs::read(&legacy_lock).unwrap(), b"legacy lock");
}

#[test]
fn denied_legacy_directories_recover_even_without_a_decodable_current() {
    for (entry, current) in [
        ("wiki-index", Some(CURRENT)),
        ("index", Some(CURRENT)),
        ("generations", None),
        ("generations", Some(b"{".as_slice())),
    ] {
        let fixture = Fixture::new();
        let (session, id) = fixture.open();
        let legacy = fixture.legacy_directory(&session);
        private_dir(&legacy.join("generations"));
        if let Some(bytes) = current {
            write(&legacy.join("current.json"), bytes);
        }
        let denied = match entry {
            "wiki-index" => legacy.parent().unwrap().to_owned(),
            "index" => legacy.clone(),
            _ => legacy.join(entry),
        };
        icacls(&denied, &["/deny", "*S-1-1-0:(RD)"]);
        let before = security(&descriptor_handle(&denied));

        assert_rebuilt(&fixture, &session, &id, Error::AccessDenied);

        assert_eq!(security(&descriptor_handle(&denied)), before);
        icacls(&denied, &["/remove:d", "*S-1-1-0"]);
        assert_eq!(
            fs::read(legacy.join("current.json")).ok().as_deref(),
            current
        );
        fs::rename(&legacy, fixture.scratch.join("retired-legacy")).unwrap();
        let reopened = Location::for_read(&session, &id).unwrap();
        assert_eq!(reopened.state_path(), fixture.state.join(REBUILD_ROOT));
    }
}

#[test]
fn a_refused_shared_private_root_does_not_block_a_missing_released_index() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    private_dir(fixture.state.parent().unwrap());
    private_dir(&fixture.state);
    let private = fixture.state.join(REBUILD_ROOT);
    private_dir(&private);
    icacls(&private, &["/deny", "*S-1-1-0:(RD)"]);
    let before = security(&descriptor_handle(&private));

    assert_eq!(
        wiki_state::read_for_status(&session, &id).err(),
        Some(Error::Missing)
    );
    let location = Location::for_build(&session, &id).unwrap();
    assert_eq!(location.state_path(), fixture.state);
    assert_eq!(security(&descriptor_handle(&private)), before);
}

#[test]
fn a_non_writable_application_state_has_an_application_refusal() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    private_dir(fixture.state.parent().unwrap());
    private_dir(&fixture.state);
    icacls(&fixture.state, &["/deny", "*S-1-1-0:(AD)"]);

    assert_eq!(
        wiki_state::read_for_status(&session, &id).err(),
        Some(Error::Missing)
    );
    assert_eq!(
        Location::for_build(&session, &id).err(),
        Some(LocationError::ApplicationState(Error::Refused))
    );
    assert_eq!(fs::read_dir(&fixture.state).unwrap().count(), 0);
}

#[test]
#[ignore = "requires a Windows token allowed to assign SYSTEM ownership on a disposable profile"]
fn system_owned_profile_can_provision_current_user_state() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    icacls(fixture.profile(), &["/setowner", "*S-1-5-18"]);
    let before = security(&descriptor_handle(fixture.profile()));

    let location = Location::for_build(&session, &id).unwrap();
    let lock = wiki_build_lock::acquire(location.state(), location.index_id()).unwrap();
    lock.check().unwrap();
    assert_eq!(security(&descriptor_handle(fixture.profile())), before);
}

#[test]
fn a_legacy_reparse_point_does_not_provision_a_fallback() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    let legacy = fixture.seed_legacy(&session);
    let current = legacy.join("current.json");
    let saved = fixture.scratch.join("saved-current.json");
    fs::rename(&current, &saved).unwrap();
    let unrelated = fixture.scratch.join("unrelated-directory");
    private_dir(&unrelated);
    junction::create(&unrelated, &current).unwrap();

    assert_eq!(
        Location::for_build(&session, &id).err(),
        Some(LocationError::Index(Error::Refused))
    );
    assert!(!fixture.state.join(REBUILD_ROOT).exists());
    assert_eq!(fs::read(saved).unwrap(), CURRENT);
    junction::delete(&current).unwrap();
}

#[test]
fn a_legacy_sharing_violation_does_not_provision_a_fallback() {
    let fixture = Fixture::new();
    let (session, id) = fixture.open();
    let legacy = fixture.seed_legacy(&session);
    let writer = File::options()
        .write(true)
        .share_mode(0)
        .open(legacy.join("current.json"))
        .unwrap();
    assert!(matches!(
        Location::for_build(&session, &id),
        Err(LocationError::Index(Error::Io(_)))
    ));
    assert!(!fixture.state.join(REBUILD_ROOT).exists());
    drop(writer);
}

fn assert_rebuilt(fixture: &Fixture, session: &Session, id: &str, reason: Error) {
    assert_eq!(
        Location::for_read(session, id).err(),
        Some(LocationError::BlockedLegacy(reason))
    );
    let root = fixture.state.join(REBUILD_ROOT);
    assert!(!root.exists());
    let location = Location::for_build(session, id).unwrap();
    let index = root.join(INDEX_FOLDER).join(id);
    assert_eq!(location.index_path(), index);
    check_private_state(location.state()).unwrap();
    assert_eq!(fs::read_dir(&index).unwrap().count(), 0);
    let lock = wiki_build_lock::acquire(location.state(), location.index_id()).unwrap();
    seed_index(&index);
    lock.check().unwrap();
    drop(lock);
    drop(location);

    let (fresh, fresh_id) = fixture.open();
    let location = Location::for_read(&fresh, &fresh_id).unwrap();
    assert_eq!(location.index_path(), index);
    for describe in [false, true] {
        let saved = location.read(describe).unwrap();
        assert_eq!(saved.current.as_deref(), Some(CURRENT));
        assert_eq!(saved.generation.unwrap().manifest, MANIFEST);
    }
    let rebuilt = Location::for_build(&fresh, &fresh_id).unwrap();
    assert_eq!(rebuilt.index_path(), index);
    wiki_build_lock::acquire(rebuilt.state(), rebuilt.index_id())
        .unwrap()
        .check()
        .unwrap();
}

fn icacls(path: &Path, args: &[&str]) {
    let result = Command::new("icacls.exe")
        .arg(path)
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

fn descriptors(state: &Path, index: &Path) -> Vec<Vec<u32>> {
    [
        state.parent().unwrap(),
        state,
        index.parent().unwrap(),
        index,
    ]
    .into_iter()
    .map(|path| security(&descriptor_handle(path)))
    .collect()
}

fn descriptor_handle(path: &Path) -> File {
    File::options()
        .access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .unwrap()
}

fn security(file: &File) -> Vec<u32> {
    let mut descriptor = vec![0u32; 32_768];
    let mut len = 0;
    // SAFETY: the handle stays open and the aligned descriptor buffer is sized in bytes.
    let ok = unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle(),
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            descriptor.as_mut_ptr().cast(),
            u32::try_from(size_of_val(descriptor.as_slice())).unwrap(),
            &mut len,
        )
    };
    assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    descriptor.truncate((len as usize).div_ceil(4));
    descriptor
}
