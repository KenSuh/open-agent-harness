use std::fs::{self, File};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::ptr::null_mut;

use winapi_util::file::information;
use windows_sys::Win32::Foundation::{ERROR_SHARING_VIOLATION, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};

use super::{CURRENT, Error, Fixture, GENERATION, MANIFEST, acquire};

pub(super) fn private(path: &Path) {
    create_directory(path, "D:P(A;OICI;FA;;;OW)");
}

fn create_directory(path: &Path, sddl: &str) {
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
    // SAFETY: create only a new fixture directory with the live descriptor, then release it once.
    let ok = unsafe { CreateDirectoryW(wide.as_ptr(), &attributes) };
    let error = io::Error::last_os_error();
    unsafe { LocalFree(raw) };
    assert_ne!(ok, 0, "{path:?}: {error}");
}

pub(super) fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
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
    let inherited = f.state.join("inherited");
    fs::create_dir(&inherited).unwrap();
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
    create_directory(&broad, "D:P(A;OICI;FA;;;OW)(A;OICI;FR;;;WD)");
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
        "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
    );
    write(&f.index.join(MANIFEST), b"from mkdtemp");
    assert_eq!(
        f.inspect().unwrap().generation.unwrap().manifest,
        b"from mkdtemp"
    );
}

#[test]
fn junctions_cannot_supply_directories_or_optional_records() {
    let f = Fixture::populated();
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
        fs::rename(&moved, &path).unwrap();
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
