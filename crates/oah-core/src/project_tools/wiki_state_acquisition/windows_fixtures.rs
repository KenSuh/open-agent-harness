use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::FromRawHandle;
use std::path::Path;
use std::ptr::null_mut;

use winapi_util::file::information;
use windows_sys::Win32::Foundation::{ERROR_SHARING_VIOLATION, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateDirectoryW, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_TRAVERSE,
};

use super::{CURRENT, Error, Fixture, GENERATION, MANIFEST, PENDING, acquire};
use crate::windows_context::ProcessContext;

fn user_sddl(dacl: &str) -> String {
    // OWNER RIGHTS grants access to the owner but does not select one. The token's
    // default owner can be Administrators even when the process runs as a user.
    let user = ProcessContext::read().unwrap().user_sid;
    format!("O:{user}{dacl}")
}

pub(super) fn private(path: &Path) {
    create_directory(path, &user_sddl("D:P(A;OICI;FA;;;OW)"));
}

fn create_with_owner<T>(
    path: &Path,
    sddl: &str,
    create: impl FnOnce(*const u16, &SECURITY_ATTRIBUTES) -> io::Result<T>,
) -> T {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let descriptor: Vec<_> = sddl.encode_utf16().chain([0]).collect();
    let mut raw = null_mut();
    // SAFETY: the terminated SDDL and output pointer live through the conversion.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            descriptor.as_ptr(),
            SDDL_REVISION_1,
            &mut raw,
            null_mut(),
        )
    };
    assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: raw,
        bInheritHandle: 0,
    };
    let result = create(wide.as_ptr(), &attributes);
    // SAFETY: the synchronous creation call has finished with the descriptor.
    unsafe { LocalFree(raw) };
    result.unwrap_or_else(|error| panic!("{path:?}: {error}"))
}

fn create_directory(path: &Path, sddl: &str) {
    create_with_owner(path, sddl, |wide, attributes| {
        // SAFETY: create_with_owner keeps the terminated path and descriptor alive.
        if unsafe { CreateDirectoryW(wide, attributes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    });
}

pub(super) fn write(path: &Path, bytes: &[u8]) {
    // Inherit the parent's grants, including the foreign and mkdtemp test cases.
    write_with_owner(path, bytes, &user_sddl(""));
}

fn write_with_owner(path: &Path, bytes: &[u8], sddl: &str) {
    let mut file = create_with_owner(path, sddl, |wide, attributes| {
        // SAFETY: both inputs live through this synchronous create or truncate.
        let handle = unsafe {
            CreateFileW(
                wide,
                FILE_GENERIC_WRITE,
                0,
                attributes,
                CREATE_ALWAYS,
                FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful CreateFileW transfers one synchronous file handle.
        Ok(unsafe { File::from_raw_handle(handle) })
    });
    file.write_all(bytes).unwrap();
}

pub(super) fn directory(path: &Path) -> File {
    File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .unwrap()
}

pub(super) fn inventory_item(path: &Path, meta: &fs::Metadata) -> (u64, u32) {
    (
        information(directory(path)).unwrap().file_index(),
        meta.file_attributes(),
    )
}

pub(super) fn link_directory(target: &Path, path: &Path) {
    junction::create(target, path).unwrap();
}

pub(super) fn assert_directory(held: &File, path: &Path) {
    let identity = |file: &File| {
        let info = information(file).unwrap();
        (info.volume_serial_number(), info.file_index())
    };
    assert_eq!(identity(held), identity(&directory(path)));
}

#[test]
fn root_requires_a_protected_dacl_and_cannot_be_a_junction() {
    let f = Fixture::empty();
    let inherited = f.state.join("wiki-index");
    create_directory(&inherited, &user_sddl(""));
    private(&f.index);
    write(&f.index.join("pending.json"), PENDING);
    // The same user-owned directory is valid as a child, but not as a root.
    assert_eq!(f.inspect().unwrap().pending.as_deref(), Some(PENDING));
    let junction = f.dir.path().join("link");
    link_directory(&f.state, &junction);
    for path in [inherited, junction] {
        let root = directory(&path);
        assert_eq!(acquire(&root, &f.index_id).err(), Some(Error::Refused));
    }
}

#[test]
fn refuses_foreign_read_grants_on_the_root_a_child_and_a_record() {
    let f = Fixture::populated();
    let broad = f.dir.path().join("broad");
    create_directory(&broad, &user_sddl("D:P(A;OICI;FA;;;OW)(A;OICI;FR;;;WD)"));
    assert_eq!(
        acquire(&directory(&broad), &f.index_id).err(),
        Some(Error::Refused)
    );
    let pending = f.index.join("pending.json");
    fs::remove_file(&pending).unwrap();
    write(&broad.join("foreign"), b"");
    fs::rename(broad.join("foreign"), &pending).unwrap();
    assert_eq!(f.inspect().err(), Some(Error::Refused));
    fs::remove_file(&pending).unwrap();
    fs::rename(f.index.join("generations"), f.dir.path().join("old")).unwrap();
    fs::rename(&broad, f.index.join("generations")).unwrap();
    assert_eq!(f.inspect().err(), Some(Error::Refused));
}

#[test]
fn generation_accepts_the_private_mkdtemp_system_grants() {
    let f = Fixture::populated();
    let generation = f.index.join(GENERATION);
    fs::rename(&generation, f.dir.path().join("old")).unwrap();
    create_directory(
        &generation,
        &user_sddl("D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"),
    );
    write(&f.index.join(MANIFEST), b"from mkdtemp");
    assert_eq!(
        f.inspect().unwrap().generation.unwrap().manifest,
        b"from mkdtemp"
    );
}

#[test]
fn a_user_owned_record_with_an_administrators_grant_is_an_acl_refusal() {
    let f = Fixture::populated();
    let path = f.index.join("pending.json");
    let user = ProcessContext::read().unwrap().user_sid;
    let private = format!("O:{user}D:P(A;;FA;;;{user})");
    fs::remove_file(&path).unwrap();
    write_with_owner(&path, PENDING, &private);
    assert_eq!(f.inspect().unwrap().pending.as_deref(), Some(PENDING));

    fs::remove_file(&path).unwrap();
    write_with_owner(&path, PENDING, &format!("{private}(A;;FR;;;BA)"));
    assert_eq!(acquire(&f.root, &f.index_id).err(), Some(Error::Refused));
}

#[test]
fn a_root_handle_without_read_control_cannot_prove_ownership() {
    let f = Fixture::populated();
    let root = File::options()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_TRAVERSE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&f.state)
        .unwrap();
    assert_eq!(acquire(&root, &f.index_id).err(), Some(Error::Refused));
}

#[test]
#[ignore = "requires a Windows token allowed to assign BUILTIN\\Administrators ownership"]
fn administrators_owned_legacy_state_is_refused_at_acquisition() {
    for name in ["current.json", "pending.json", GENERATION, MANIFEST] {
        let f = Fixture::populated();
        assert_eq!(f.inspect().unwrap().current.as_deref(), Some(CURRENT));
        let path = f.index.join(name);
        fs::rename(&path, f.dir.path().join("saved")).unwrap();
        match name {
            GENERATION => {
                create_directory(&path, "O:BAD:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)");
                write(&f.index.join(MANIFEST), b"manifest bytes");
            }
            "current.json" => write_with_owner(&path, CURRENT, "O:BA"),
            "pending.json" => write_with_owner(&path, PENDING, "O:BAD:P(A;;FA;;;BA)(A;;FR;;;WD)"),
            MANIFEST => write_with_owner(&path, b"manifest bytes", "O:BAD:P(A;;FA;;;BA)"),
            _ => unreachable!(),
        }
        assert_eq!(
            acquire(&f.root, &f.index_id).err(),
            Some(Error::OwnedByAdministrators),
            "{name}"
        );
        if name == "current.json" {
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(super::RECORD_LIMIT as u64 + 1)
                .unwrap();
            assert_eq!(
                acquire(&f.root, &f.index_id).err(),
                Some(Error::OwnedByAdministrators)
            );
        }
    }
}

#[test]
fn junctions_cannot_supply_directories_or_optional_records() {
    let f = Fixture::populated();
    assert_eq!(f.inspect().unwrap().current.as_deref(), Some(CURRENT));
    let moved = f.dir.path().join("moved");
    let empty = f.dir.path().join("empty");
    private(&empty);
    for path in f.paths().into_iter().skip(1) {
        fs::rename(&path, &moved).unwrap();
        let target = if moved.is_dir() {
            moved.as_path()
        } else {
            empty.as_path()
        };
        link_directory(target, &path);
        assert_eq!(f.inspect().err(), Some(Error::Refused), "{path:?}");
        junction::delete(&path).unwrap();
        // Deleting the reparse point leaves its empty directory at the old name.
        fs::remove_dir(&path).unwrap();
        fs::rename(&moved, &path).unwrap();
        assert_eq!(f.inspect().unwrap().current.as_deref(), Some(CURRENT));
    }
}

#[test]
fn held_names_deny_rename_and_record_writes_until_drop() {
    let f = Fixture::populated();
    let held = acquire(&f.root, &f.index_id).unwrap();
    for path in f.paths().into_iter().skip(1) {
        assert!(
            fs::rename(&path, f.dir.path().join("moved")).is_err(),
            "{path:?}"
        );
        if path.is_file() {
            assert!(File::options().write(true).open(&path).is_err(), "{path:?}");
        }
    }
    drop(held);
    let current = f.index.join("current.json");
    write(&current, CURRENT);
    fs::rename(&current, f.dir.path().join("moved")).unwrap();
}

#[test]
fn handoff_rejects_readonly_change_to_a_held_record() {
    let f = Fixture::populated();
    assert_eq!(f.inspect().unwrap().current.as_deref(), Some(CURRENT));
    let current = f.index.join("current.json");
    let original = fs::metadata(&current).unwrap().permissions();
    assert!(!original.readonly());
    let mut readonly = original.clone();
    readonly.set_readonly(true);

    let held = acquire(&f.root, &f.index_id).unwrap();
    fs::set_permissions(&current, readonly).expect("set the held record read-only");
    let handoff_error = held.handoff().err();
    fs::set_permissions(&current, original).expect("restore the fixture record permissions");

    assert_eq!(handoff_error, Some(Error::Changed));
}

#[test]
fn exclusive_optional_record_is_an_io_error_not_absence() {
    let f = Fixture::populated();
    let lock = File::options()
        .read(true)
        .share_mode(0)
        .open(f.index.join("pending.json"))
        .unwrap();
    let kind = io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION as i32).kind();
    assert_eq!(f.inspect().err(), Some(Error::Io(kind)));
    drop(lock);
    assert!(f.inspect().unwrap().pending.is_some());
}
