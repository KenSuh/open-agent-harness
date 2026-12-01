use super::*;
use std::process::Command;

const ORIGINAL: &[u8] = br#"{"model":"fixture-old"}"#;
const UPDATED: &[u8] = br#"{"model":"fixture-new"}"#;

#[test]
fn protected_replace_refuses_a_file_level_acl() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, ORIGINAL).unwrap();
    restrict_access(&path);
    let (original, metadata) = open_regular(&path).ok().unwrap();
    let before = metadata.permissions();

    let result = write_atomic_preserving_access(&path, UPDATED, (ORIGINAL, original));

    assert_eq!(result.unwrap_err().kind(), FsxErrorKind::Io);
    assert_eq!(fs::read(&path).unwrap(), ORIGINAL);
    assert_eq!(fs::metadata(&path).unwrap().permissions(), before);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn protected_replace_refuses_an_acl_inherited_by_the_temporary_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, ORIGINAL).unwrap();
    assert!(
        Command::new("/bin/chmod")
            .args(["+a", "group:everyone allow read,file_inherit,only_inherit"])
            .arg(dir.path())
            .status()
            .unwrap()
            .success()
    );
    let (original, _) = open_regular(&path).ok().unwrap();

    let result = write_atomic_preserving_access(&path, UPDATED, (ORIGINAL, original));

    assert_eq!(
        result.unwrap_err().io_error().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(fs::read(&path).unwrap(), ORIGINAL);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn protected_replace_refuses_a_different_mandatory_integrity_label() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, ORIGINAL).unwrap();
    let result = Command::new("icacls.exe")
        .arg(&path)
        .args(["/setintegritylevel", "L"])
        .output()
        .unwrap();
    assert!(result.status.success(), "icacls: {:?}", result);
    let (original, _) = open_regular(&path).ok().unwrap();

    let result = write_atomic_preserving_access(&path, UPDATED, (ORIGINAL, original));

    assert_eq!(
        result.unwrap_err().io_error().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(fs::read(&path).unwrap(), ORIGINAL);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn protected_replace_updates_a_normally_protected_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, ORIGINAL).unwrap();
    let (original, metadata) = open_regular(&path).ok().unwrap();
    let before = metadata.permissions();

    write_atomic_preserving_access(&path, UPDATED, (ORIGINAL, original)).unwrap();

    assert_eq!(fs::read(&path).unwrap(), UPDATED);
    assert_eq!(fs::metadata(&path).unwrap().permissions(), before);
}

#[test]
fn protected_replace_leaves_an_in_place_edit_intact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, ORIGINAL).unwrap();
    let (original, _) = open_regular(&path).ok().unwrap();
    let external = br#"{"model":"manual-edit"}"#;
    fs::write(&path, external).unwrap();

    let result = write_atomic_preserving_access(&path, UPDATED, (ORIGINAL, original));

    assert_eq!(result.unwrap_err().kind(), FsxErrorKind::Io);
    assert_eq!(fs::read(&path).unwrap(), external);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(target_os = "macos")]
fn restrict_access(path: &Path) {
    assert!(
        Command::new("/bin/chmod")
            .args(["+a", "group:everyone deny write"])
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
}

#[cfg(windows)]
fn restrict_access(path: &Path) {
    let result = Command::new("icacls.exe")
        .arg(path)
        .args(["/deny", "*S-1-5-7:(R)"])
        .output()
        .unwrap();
    assert!(result.status.success(), "icacls: {:?}", result);
}
