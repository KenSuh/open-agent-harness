use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::FromRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use winapi_util::file::information;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateDirectoryW, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
    FILE_TRAVERSE,
};

use super::root_fixtures::Desktop;
use super::state_fixtures::populate_index;
use super::{CURRENT, Error, Fixture, GENERATION, MANIFEST, PENDING, acquire};
use crate::windows_context::ProcessContext;

const OWNER_PROBE_INDEX_ID: &str = "0123456789abcdef";
const LEGACY_CASES: [(&str, &str); 4] = [
    ("current", "current.json"),
    ("pending", "pending.json"),
    ("generation", GENERATION),
    ("manifest", MANIFEST),
];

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
    with_security_attributes(sddl, |attributes| create(wide.as_ptr(), attributes))
        .unwrap_or_else(|error| panic!("{path:?}: {error}"))
}

fn with_security_attributes<T>(sddl: &str, apply: impl FnOnce(&SECURITY_ATTRIBUTES) -> T) -> T {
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
    let result = apply(&attributes);
    // SAFETY: the synchronous creation call has finished with the descriptor.
    unsafe { LocalFree(raw) };
    result
}

pub(crate) fn open_or_create_private_lock_at(parent: &File, name: &OsStr) -> io::Result<File> {
    use crate::fsx::windows_handle::{self, ChildOpenError};

    with_security_attributes(&user_sddl("D:P(A;;FA;;;OW)"), |attributes| {
        // SAFETY: with_security_attributes retains the live descriptor through the call.
        unsafe {
            windows_handle::open_or_create_file(parent, name, attributes.lpSecurityDescriptor)
        }
        .map_err(ChildOpenError::into_io)
    })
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

pub(super) fn security(path: &Path) -> Vec<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, OWNER_SECURITY_INFORMATION,
    };

    let file = directory(path);
    let mut descriptor = vec![0u32; 32_768];
    let mut len = 0;
    // SAFETY: the opened fixture and aligned output storage outlive this read.
    let ok = unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle(),
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            descriptor.as_mut_ptr().cast(),
            size_of_val(descriptor.as_slice()) as u32,
            &mut len,
        )
    };
    assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    descriptor.truncate((len as usize).div_ceil(4));
    descriptor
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
fn relative_private_directory_creation_reuses_no_existing_entry() {
    use crate::fsx::windows_handle::{self, ChildOpenError};

    let fixture = Fixture::empty();
    let path = fixture.state.join("relative");
    let create = || {
        create_with_owner(&path, &user_sddl("D:P(A;OICI;FA;;;OW)"), |_, attrs| {
            // SAFETY: create_with_owner retains the security descriptor for the synchronous call.
            Ok(unsafe {
                windows_handle::create_directory(
                    &fixture.root,
                    std::ffi::OsStr::new("relative"),
                    attrs.lpSecurityDescriptor,
                )
            }
            .map_err(ChildOpenError::into_io))
        })
    };
    let created = create().unwrap();
    assert_directory(&created, &path);
    assert_eq!(create().unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_directory(&created, &path);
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
fn long_drive_paths_keep_the_released_utf16_identity() {
    use super::state_fixtures::reference_id;
    use crate::wiki_state_acquisition::released_id;

    let ordinary = PathBuf::from(format!(r"C:\tree\{}", "한글-🗂".repeat(66)));
    let extended = PathBuf::from(format!(r"\\?\{}", ordinary.display()));
    let selected = reference_id(&extended);
    assert_ne!(reference_id(&ordinary), selected);
    assert_eq!(released_id(&ordinary, &extended), reference_id(&ordinary));
    assert_eq!(released_id(&extended, &extended), selected);
    let short = Path::new(r"\\?\C:\tree");
    assert_eq!(
        released_id(short, Path::new(r"C:\tree")),
        reference_id(short)
    );
}

#[test]
#[ignore = "requires a Windows token allowed to assign BUILTIN\\Administrators ownership"]
fn administrators_owned_trusted_root_is_refused_generically() {
    let user = ProcessContext::read().unwrap().user_sid;
    root_owner_pair(&user, &format!("D:P(A;OICI;FA;;;{user})"));
    root_owner_pair(&user, "D:P(A;OICI;FA;;;OW)");
}

fn root_owner_pair(user: &str, dacl: &str) {
    use oah_core::project_tools::wiki_state::Error as ReadError;
    for owner in [user, "BA"] {
        let f = Desktop::new(None);
        private(&f.home);
        create_directory(&f.state, &format!("O:{owner}{dacl}"));
        populate_index(&f.index);
        let root = directory(&f.state);
        let walked = crate::wiki_state_acquisition::open_state(&f.state);
        let result = acquire(&root, &f.id);
        if owner == "BA" {
            assert_eq!(walked.err(), Some(Error::Refused));
            assert_eq!(result.err(), Some(Error::Refused));
            f.unchanged(|| {
                assert_eq!(f.read().err(), Some(ReadError::Refused));
                let status = f.index_status();
                assert_eq!(status["state"], "unavailable");
                assert_eq!(status["code"], "OAH_WIKI_INDEX_STATE");
            });
        } else {
            assert_directory(&walked.unwrap(), &f.state);
            assert_eq!(
                result.unwrap().handoff().unwrap().current.as_deref(),
                Some(CURRENT)
            );
            f.unchanged(|| assert_eq!(f.read().unwrap().current.as_deref(), Some(CURRENT)));
        }
    }
}

#[test]
fn inherited_user_state_observes_absence_and_reads_a_private_legacy_cache() {
    use oah_core::project_tools::wiki_state::Error as ReadError;
    let f = Desktop::new(Some("absolute"));
    let user = ProcessContext::read().unwrap().user_sid;
    create_directory(
        &f.home,
        &format!("O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"),
    );
    create_directory(&f.state, &user_sddl(""));
    f.unchanged(|| assert_eq!(f.read().err(), Some(ReadError::Missing)));

    populate_index(&f.index);
    let root = directory(&f.state);
    f.unchanged(|| {
        assert_eq!(acquire(&root, &f.id).err(), Some(Error::Refused));
        let saved = f.read().unwrap();
        assert_eq!(saved.current.as_deref(), Some(CURRENT));
        assert_eq!(saved.pending.as_deref(), Some(PENDING));
        let held = saved.generation.unwrap();
        assert_eq!(held.manifest, b"manifest bytes");
        assert_directory(&held.directory, &f.index.join(GENERATION));
    });
    f.unchanged(|| {
        let held = crate::wiki_state_acquisition::acquire_from_owned_state(&root, &f.id).unwrap();
        assert!(fs::rename(f.index.parent().unwrap(), f.scratch.join("moved")).is_err());
        assert_eq!(held.handoff().unwrap().current.as_deref(), Some(CURRENT));
    });

    let head = f.commit_wiki();
    let current = serde_json::json!({
        "schema": 1, "rule": 1, "generation": "g-A_1", "wiki_dir": "docs/wiki",
        "manifest_digest": "df2d8397808bbc20a8894430ae2bcfa9ffec246c346115c77fa6a234dc75709e",
        "model": {"name": "bge-m3", "resolved": "bge-m3:latest", "dimensions": 1024}
    });
    write(
        &f.index.join("current.json"),
        current.to_string().as_bytes(),
    );
    f.unchanged(|| {
        let found = f.index_status();
        assert_eq!(found, serde_json::json!({
            "ok": true, "project_id": f.id, "action": "status", "state": "ready",
            "source": {"commit": head, "notes": 1}, "model": {"name": "bge-m3", "dimensions": 1024}
        }));
    });
}

#[test]
fn desktop_refuses_foreign_writes_to_home_or_state_without_changing_acls() {
    use oah_core::project_tools::wiki_state::Error as ReadError;
    let private_dacl = "D:P(A;OICI;FA;;;OW)";
    let writable_dacl = "D:P(A;OICI;FA;;;OW)(A;;FW;;;WD)";
    for (home_dacl, state_dacl) in [(writable_dacl, private_dacl), (private_dacl, writable_dacl)] {
        let f = Desktop::new(Some("absolute"));
        create_directory(&f.home, &user_sddl(home_dacl));
        create_directory(&f.state, &user_sddl(state_dacl));
        populate_index(&f.index);
        f.unchanged(|| {
            if state_dacl == private_dacl {
                let root = directory(&f.state);
                assert!(acquire(&root, &f.id).unwrap().handoff().is_ok());
            }
            assert_eq!(f.read().err(), Some(ReadError::Refused));
        });
    }
}

fn create_legacy_entry(index: &Path, name: &str) {
    let path = index.join(name);
    match name {
        GENERATION => {
            create_directory(&path, "O:BAD:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)");
            write(&index.join(MANIFEST), b"manifest bytes");
        }
        "current.json" => write_with_owner(&path, CURRENT, "O:BA"),
        "pending.json" => write_with_owner(&path, PENDING, "O:BAD:P(A;;FA;;;BA)(A;;FR;;;WD)"),
        MANIFEST => write_with_owner(&path, b"manifest bytes", "O:BAD:P(A;;FA;;;BA)"),
        _ => unreachable!(),
    }
}

#[test]
#[ignore = "requires a Windows token allowed to assign BUILTIN\\Administrators ownership"]
fn administrators_owned_legacy_state_is_refused_at_acquisition() {
    use oah_core::project_tools::wiki_state::Error as ReadError;
    for (_, name) in LEGACY_CASES {
        let f = Desktop::new(None);
        f.populate();
        assert_eq!(f.read().unwrap().current.as_deref(), Some(CURRENT));
        let path = f.index.join(name);
        fs::rename(&path, f.scratch.join("saved")).unwrap();
        create_legacy_entry(&f.index, name);
        let root = directory(&f.state);
        f.unchanged(|| assert_eq!(f.read().err(), Some(ReadError::OwnedByAdministrators)));
        assert_eq!(
            acquire(&root, &f.id).err(),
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
                acquire(&root, &f.id).err(),
                Some(Error::OwnedByAdministrators)
            );
        }
    }
}

#[test]
#[ignore = "opt-in elevated setup for the separate medium-integrity probe"]
fn prepare_medium_integrity_legacy_owner_probe() {
    assert_eq!(std::env::var("OAH_WIKI_OWNER_PREPARE").as_deref(), Ok("1"));
    let context = ProcessContext::read().unwrap();
    assert_eq!(context.elevated, 1);
    println!(
        "setup integrity={} elevated={}",
        context.integrity, context.elevated
    );

    let scratch = tempfile::Builder::new()
        .prefix("oah-wiki-owner-")
        .tempdir()
        .unwrap();
    let index_path = Path::new("wiki-index").join(OWNER_PROBE_INDEX_ID);
    let control = scratch.path().join("control");
    private(&control);
    populate_index(&control.join(&index_path));
    for (case, name) in LEGACY_CASES {
        let state = scratch.path().join(case);
        private(&state);
        let index = state.join(&index_path);
        populate_index(&index);
        fs::rename(
            index.join(name),
            scratch.path().join(format!("saved-{case}")),
        )
        .unwrap();
        create_legacy_entry(&index, name);
        assert_eq!(
            acquire(&directory(&state), OWNER_PROBE_INDEX_ID).err(),
            Some(Error::OwnedByAdministrators),
            "{case}"
        );
    }
    println!("OAH_WIKI_OWNER_PROBE_DIR={}", scratch.keep().display());
}

#[test]
#[ignore = "requires the staged fixtures and a normal medium-integrity Windows process"]
fn medium_integrity_distinguishes_denied_open_from_proved_owner() {
    let context = ProcessContext::read().unwrap();
    context.require_medium(context.redirection_guard).unwrap();
    println!(
        "reader integrity={} elevated={}",
        context.integrity, context.elevated
    );

    let scratch = PathBuf::from(
        std::env::var_os("OAH_WIKI_OWNER_PROBE_DIR")
            .expect("set the path printed by elevated setup"),
    );
    let root = crate::wiki_state_acquisition::open_state(&scratch.join("control")).unwrap();
    assert_eq!(
        acquire(&root, OWNER_PROBE_INDEX_ID)
            .unwrap()
            .handoff()
            .unwrap()
            .current
            .as_deref(),
        Some(CURRENT)
    );
    let index_path = Path::new("wiki-index").join(OWNER_PROBE_INDEX_ID);
    for (case, name) in LEGACY_CASES {
        let state = scratch.join(case);
        let access = if name == GENERATION {
            FILE_GENERIC_READ | FILE_TRAVERSE
        } else {
            FILE_GENERIC_READ
        };
        let opened = File::options()
            .access_mode(access)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(state.join(&index_path).join(name));
        let (open_status, expected) = if name == "pending.json" {
            drop(opened.unwrap());
            ("readable", Error::OwnedByAdministrators)
        } else {
            assert_eq!(
                opened.unwrap_err().raw_os_error(),
                Some(ERROR_ACCESS_DENIED as i32),
                "{case}"
            );
            ("access denied", Error::Refused)
        };
        let verified = crate::wiki_state_acquisition::open_state(&state).unwrap();
        let outcome = acquire(&verified, OWNER_PROBE_INDEX_ID)
            .err()
            .expect("fixture unexpectedly acquired");
        assert_eq!(outcome, expected, "{case}");
        println!("{case} open={open_status}, outcome={outcome:?}");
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
