use super::*;

fn set_modified(path: &Path, time: std::time::SystemTime) {
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(time))
        .unwrap();
}

fn replacement(path: &Path, before: &FileState) {
    fs::rename(path, path.with_file_name("previous")).unwrap();
    fs::write(path, b"new").unwrap();
    let time = before.metadata.modified().unwrap();
    set_modified(path, time);
    assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), time);
}

#[test]
fn open_retries_a_disappearance_or_same_size_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("record");
    fs::write(&path, b"old").unwrap();
    let before = FileState::named(&path).unwrap();
    replacement(&path, &before);
    assert!(matches!(
        read_observed(&path, &before),
        Ok(ReadAttempt::Changed)
    ));
    fs::remove_file(&path).unwrap();
    assert!(matches!(
        read_observed(&path, &before),
        Ok(ReadAttempt::Changed)
    ));
    assert!(matches!(
        read_once(&path, RECORD_LIMIT),
        Ok(ReadAttempt::Complete(None))
    ));
}

#[test]
fn checking_the_name_again_catches_replacement_of_the_opened_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("record");
    fs::write(&path, b"old").unwrap();
    let before = FileState::named(&path).unwrap();
    let opened = open_no_follow(&path).unwrap();
    replacement(&path, &before);
    assert!(before.matches_regular(&FileState::opened(&opened).unwrap()));
    assert!(matches!(
        read_contents(&path, &before, opened),
        Ok(ReadAttempt::Changed)
    ));
    assert!(
        matches!(read_once(&path, RECORD_LIMIT), Ok(ReadAttempt::Complete(Some(bytes))) if bytes == b"new")
    );
}

#[test]
fn changing_the_open_file_discards_a_grown_or_short_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("record");
    for bytes in [b"x".as_slice(), b"longer"] {
        fs::write(&path, b"old").unwrap();
        let before = FileState::named(&path).unwrap();
        let opened = open_no_follow(&path).unwrap();
        fs::write(&path, bytes).unwrap();
        assert!(matches!(
            read_contents(&path, &before, opened),
            Ok(ReadAttempt::Changed)
        ));
    }
}

#[test]
fn a_same_size_edit_is_detected_by_the_modified_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("record");
    fs::write(&path, b"old").unwrap();
    let before = FileState::named(&path).unwrap();
    let opened = open_no_follow(&path).unwrap();
    fs::write(&path, b"new").unwrap();
    set_modified(
        &path,
        before.metadata.modified().unwrap() + Duration::from_secs(2),
    );
    assert!(matches!(
        read_contents(&path, &before, opened),
        Ok(ReadAttempt::Changed)
    ));
}

#[cfg(unix)]
#[test]
fn a_link_substituted_between_inspect_and_open_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("record");
    let target = dir.path().join("target");
    fs::write(&path, b"old").unwrap();
    fs::write(&target, b"new").unwrap();
    let before = FileState::named(&path).unwrap();
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let Err(error) = read_observed(&path, &before) else {
        panic!("link was accepted")
    };
    assert_eq!(error.code(), "OAH_DESIGN_PATH_INVALID");
    assert!(error.message().ends_with("became a link while it was read"));
}

#[cfg(any(unix, windows))]
#[test]
fn a_persistent_guard_link_after_acquisition_is_refused() {
    use crate::fsx::links::{NativeLinker, SystemLinker};

    for list in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let guard = root.join(REGISTRY);
        let rel = ".oah/designs/record";
        let path = root.join(rel);
        fs::create_dir_all(&guard).unwrap();
        fs::write(&path, b"old").unwrap();
        let before = FileState::named(&path).unwrap();
        let reader = WorktreeReader::new(root, None).unwrap();
        assert_eq!(reader.read(rel).unwrap().unwrap(), b"old");
        assert_eq!(reader.list_names(REGISTRY).unwrap().unwrap(), ["record"]);

        let query = if list { REGISTRY } else { rel };
        let error = reader
            .acquire(query, false, |target| {
                if list {
                    assert_eq!(reader.list_once(target)?.unwrap(), ["record"]);
                } else {
                    let bytes = retry_read(target, || read_once(target, RECORD_LIMIT))?;
                    assert_eq!(bytes.unwrap(), b"old");
                }

                let previous = guard.with_file_name("previous");
                fs::rename(&guard, &previous).unwrap();
                SystemLinker.link(&previous, &guard, &previous).unwrap();
                assert!(before.matches_regular(&FileState::named(&path).unwrap()));
                Ok(Some(()))
            })
            .unwrap_err();
        assert_eq!(
            (error.code(), error.exit_code()),
            ("OAH_DESIGN_PATH_INVALID", 69)
        );
        assert!(
            error
                .message()
                .starts_with(".oah/designs is a link or junction;")
        );
        assert!(is_link(&fs::symlink_metadata(&guard).unwrap()));
    }
}

#[cfg(windows)]
#[test]
fn windows_long_path_policy_preserves_enabled_reads_and_lists() {
    use std::os::windows::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let folder = format!("{REGISTRY}/{}/{}", "x".repeat(150), "y".repeat(150));
    let page = format!("{folder}/page.md");
    let short = format!("{REGISTRY}/short");
    let absent = format!("{REGISTRY}/absent");
    let prefix = dir.path().join(REGISTRY).join("d");
    let boundary_padding = 256usize
        .checked_sub(prefix.as_os_str().encode_wide().count())
        .expect("use a short ordinary Windows TEMP path");
    let boundary_folder = format!("{REGISTRY}/d{}", "x".repeat(boundary_padding));
    fs::create_dir_all(dir.path().join(&folder)).unwrap();
    fs::create_dir_all(dir.path().join(&boundary_folder)).unwrap();
    fs::write(dir.path().join(&page), b"long").unwrap();
    fs::write(dir.path().join(&short), b"short").unwrap();
    let mut reader = WorktreeReader::new(dir.path(), Some(".oah")).unwrap();
    for enabled in [false, true] {
        reader.long_paths_enabled = enabled;
        assert_eq!(reader.read(&short).unwrap().unwrap(), b"short");
        assert_eq!(reader.read(&absent).unwrap(), None);
        assert_eq!(reader.list_names(&absent).unwrap(), None);
        assert_eq!(
            reader.read(&page).unwrap(),
            enabled.then(|| b"long".to_vec())
        );
        assert_eq!(
            reader.read_page(&page).unwrap(),
            enabled.then(|| b"long".to_vec())
        );
        assert_eq!(
            reader.list_names(&folder).unwrap(),
            enabled.then(|| vec!["page.md".into()])
        );
        if enabled {
            assert!(
                reader
                    .list_names(&boundary_folder)
                    .unwrap()
                    .unwrap()
                    .is_empty()
            );
        } else {
            let error = reader.list_names(&boundary_folder).unwrap_err();
            assert_eq!(
                (error.code(), error.exit_code()),
                ("OAH_DESIGN_PATH_INVALID", 69)
            );
            assert!(error.message().contains(": [WinError 3] "), "{error}");
        }
    }

    let last_listable = format!(r"C:\{}\{}x", "a".repeat(150), "𐐀".repeat(50));
    let suffix_units = CPYTHON_SCANDIR_SUFFIX.len();
    assert!(!exceeds_legacy_path_limit(Path::new(&last_listable), false, suffix_units).unwrap());
    let too_long_to_list = format!("{last_listable}x");
    assert!(exceeds_legacy_path_limit(Path::new(&too_long_to_list), false, suffix_units).unwrap());
    let boundary = format!("{last_listable}xxxx");
    assert!(!exceeds_legacy_path_limit(Path::new(&boundary), false, 0).unwrap());
    let over = format!("{boundary}x");
    assert!(exceeds_legacy_path_limit(Path::new(&over), false, 0).unwrap());
    assert!(!exceeds_legacy_path_limit(Path::new(&over), true, suffix_units).unwrap());
    let verbatim = format!(r"\\?\{over}");
    assert!(!exceeds_legacy_path_limit(Path::new(&verbatim), false, suffix_units).unwrap());
}

#[test]
fn retries_only_changes_and_reports_busy_after_twenty_attempts() {
    let path = Path::new("record");
    let mut attempts = 0;
    let result = retry_read(path, || {
        attempts += 1;
        Ok(ReadAttempt::Changed)
    });
    let error = result.unwrap_err();
    assert_eq!(attempts, 20);
    assert_eq!((error.code(), error.exit_code()), ("OAH_WIKI_BUSY", 1));

    let mut attempts = 0;
    let result = retry_read(path, || {
        attempts += 1;
        match attempts {
            1 => Ok(ReadAttempt::Changed),
            2 => Ok(ReadAttempt::Complete(None)),
            _ => panic!("retry after a confirmed absence"),
        }
    });
    assert_eq!(result.unwrap(), None);
    assert_eq!(attempts, 2);

    let mut attempts = 0;
    let result = retry_read(path, || {
        attempts += 1;
        Err(WorktreeError::PathInvalid("refused".into()))
    });
    assert_eq!(result.unwrap_err().code(), "OAH_DESIGN_PATH_INVALID");
    assert_eq!(attempts, 1);
}
