use std::fs::{self, File, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::Path;

use super::{CURRENT, Error, Fixture, GENERATION, MANIFEST, acquire};

pub(super) fn private(path: &Path) {
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
}

pub(super) fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, Permissions::from_mode(0o644)).unwrap();
}

pub(super) fn directory(path: &Path) -> File {
    File::open(path).unwrap()
}

pub(super) fn inventory_item(_path: &Path, meta: &fs::Metadata) -> (u64, u32) {
    (meta.ino(), meta.mode())
}

pub(super) fn link_directory(target: &Path, path: &Path) {
    symlink(target, path).unwrap();
}

pub(super) fn assert_directory(held: &File, path: &Path) {
    let held = held.metadata().unwrap();
    let named = fs::metadata(path).unwrap();
    assert_eq!((held.dev(), held.ino()), (named.dev(), named.ino()));
}

#[test]
fn rejects_incompatible_permissions_down_the_entire_chain_without_repair() {
    let f = Fixture::populated();
    for path in f.paths() {
        let original = fs::metadata(&path).unwrap().permissions();
        let mode = if path.is_dir() { 0o750 } else { 0o664 };
        fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
        assert_eq!(f.inspect().err(), Some(Error::Refused), "{path:?}");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, mode);
        fs::set_permissions(path, original).unwrap();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_a_directory_with_a_default_acl_and_private_mode() {
    use rustix::fs::{XattrFlags, fsetxattr};

    let f = Fixture::populated();
    assert!(f.inspect().is_ok());
    let directory = File::open(&f.index).unwrap();
    // Linux POSIX ACL xattr v2 with owner rwx, group none and other none.
    let acl = [
        2, 0, 0, 0, // version
        1, 0, 7, 0, 255, 255, 255, 255, // ACL_USER_OBJ
        4, 0, 0, 0, 255, 255, 255, 255, // ACL_GROUP_OBJ
        32, 0, 0, 0, 255, 255, 255, 255, // ACL_OTHER
    ];
    fsetxattr(
        &directory,
        "system.posix_acl_default",
        &acl,
        XattrFlags::CREATE,
    )
    .unwrap();
    assert_eq!(directory.metadata().unwrap().mode() & 0o7777, 0o700);
    assert_eq!(f.inspect().err(), Some(Error::Refused));
}

#[test]
fn all_named_components_refuse_links_even_to_an_otherwise_valid_target() {
    let f = Fixture::populated();
    let moved = f.dir.path().join("moved");
    for path in f.paths().into_iter().skip(1) {
        fs::rename(&path, &moved).unwrap();
        symlink(&moved, &path).unwrap();
        assert_eq!(f.inspect().err(), Some(Error::Refused), "{path:?}");
        fs::remove_file(&path).unwrap();
        fs::rename(&moved, &path).unwrap();
    }
}

#[test]
fn refuses_a_unix_socket_in_place_of_a_record() {
    let f = Fixture::populated();
    fs::remove_file(f.index.join("pending.json")).unwrap();
    let short = tempfile::tempdir_in("/tmp").unwrap();
    symlink(&f.index, short.path().join("i")).unwrap();
    let _socket = UnixListener::bind(short.path().join("i/pending.json")).unwrap();
    assert_eq!(f.inspect().err(), Some(Error::Refused));
}

#[test]
fn replacement_at_any_named_level_invalidates_handoff() {
    let f = Fixture::populated();
    let moved = f.dir.path().join("moved");
    for path in f.paths().into_iter().skip(1) {
        let held = acquire(&f.root, &f.index_id).unwrap();
        fs::rename(&path, &moved).unwrap();
        if moved.is_dir() {
            private(&path);
        } else {
            write(&path, &fs::read(&moved).unwrap());
        }
        assert_eq!(held.handoff().err(), Some(Error::Changed), "{path:?}");
        if path.is_dir() {
            fs::remove_dir(&path).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        fs::rename(&moved, &path).unwrap();
    }
}

#[test]
fn manifest_contents_and_directory_permissions_are_checked_at_handoff() {
    let f = Fixture::populated();
    let held = acquire(&f.root, &f.index_id).unwrap();
    write(&f.index.join(MANIFEST), b"updated manifest");
    assert_eq!(held.handoff().err(), Some(Error::Changed));
    let held = acquire(&f.root, &f.index_id).unwrap();
    fs::set_permissions(f.index.join(GENERATION), Permissions::from_mode(0o755)).unwrap();
    assert_eq!(held.handoff().err(), Some(Error::Changed));
}

#[test]
fn same_inode_update_removal_and_new_record_invalidate_handoff() {
    let f = Fixture::populated();
    let current = f.index.join("current.json");
    let held = acquire(&f.root, &f.index_id).unwrap();
    write(&current, b"{}");
    assert_eq!(held.handoff().err(), Some(Error::Changed));
    write(&current, CURRENT);
    let held = acquire(&f.root, &f.index_id).unwrap();
    fs::remove_file(&current).unwrap();
    assert_eq!(held.handoff().err(), Some(Error::Changed));
    let held = acquire(&f.root, &f.index_id).unwrap();
    write(&current, CURRENT);
    assert_eq!(held.handoff().err(), Some(Error::Changed));
}
