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
