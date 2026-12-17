use super::*;
use std::time::Duration;

const NOW: &str = "2026-01-31T00:00:00+00:00";
const EXPIRED: &str = "2025-12-31T23:59:59.999999Z";

fn cache_at(state: PathBuf) -> Cache {
    Cache {
        key: format!("sha256:{}", "a".repeat(64)),
        state,
        identity: json!({}),
        hours: 24.0,
    }
}

fn save(cache: &Cache, padding: &str) -> Option<()> {
    save_with_model(cache, json!("jev-1.2.3"), padding)
}

fn save_with_model(cache: &Cache, model: Value, padding: &str) -> Option<()> {
    let now = DateTime::parse_from_rfc3339(NOW)
        .unwrap()
        .with_timezone(&Utc);
    cache.save_at(
        json!({"model": model, "answers": {"padding": padding}})
            .to_string()
            .as_bytes(),
        &StageAdvice {
            status: "used".into(),
            applied: false,
            choice: None,
            reason: None,
        },
        now,
        LockOptions {
            wait: Duration::ZERO,
            ..LockOptions::default()
        },
    )
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn candidate(root: &Path, bucket: &str, index: usize) -> PathBuf {
    root.join(bucket).join(format!("{bucket}{index:062x}.json"))
}

#[test]
fn prunes_only_expired_entries_in_cache_buckets() {
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(dir.path().join("state"));
    let root = cache.root().unwrap();
    let records = [
        ("00", json!(EXPIRED), false),
        ("ff", json!("2025-12-31T18:59:59.999999-05:00"), false),
        ("ff", json!("2025-12-31Z23:59:59.999999+00:00"), false),
        ("00", json!("2026-01-01T00:00:00Z"), true),
        ("ff", json!("2026-01-01T00:00:00.000001Z"), true),
        ("00", json!("2026-02-01T00:00:00Z"), true),
        ("00", json!("2025-12-31T23:59:59"), true),
        ("00", json!("2025-12-31T23:59:59ZZ"), true),
        ("ff", json!("2025-12-31T23:59:59Z+00:00"), true),
        ("00", json!("2025-12-31T23:59:59+98:00"), true),
        ("00", json!("invalid"), true),
        ("00", json!(17), true),
        ("00", Value::Null, true),
    ];
    for (index, (bucket, stamp, _)) in records.iter().enumerate() {
        write(
            &candidate(&root, bucket, index),
            json!({"assessed_at": stamp}).to_string(),
        );
    }
    let surrogate = candidate(&root, "ff", records.len());
    write(
        &surrogate,
        br#"{"assessed_at":"2025-12-31\ud80023:59:59Z"}"#,
    );
    let unrelated = [
        root.join("notice-design.json"),
        root.join("00/notes.json"),
        root.join("00").join(format!("{}.json", "F".repeat(64))),
        root.join("AB").join(format!("{}.json", "ab".repeat(32))),
        cache
            .state
            .join("sources/assessments")
            .join(format!("{}.json", "a".repeat(64))),
    ];
    for path in &unrelated {
        write(path, json!({"assessed_at": EXPIRED}).to_string());
    }
    assert_eq!(save(&cache, ""), Some(()));
    for (index, (bucket, _, survives)) in records.iter().enumerate() {
        assert_eq!(
            candidate(&root, bucket, index).exists(),
            *survives,
            "case {index}"
        );
    }
    assert!(unrelated.iter().all(|path| path.is_file()));
    assert!(!surrogate.exists());
    assert!(cache.path().unwrap().is_file());
    assert!(root.join(LOCK).is_file());
}

#[test]
fn bounds_prefix_enumeration_including_lock_and_other_files() {
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(dir.path().join("state"));
    let root = cache.root().unwrap();
    for prefix in 0..256 {
        fs::create_dir_all(root.join(format!("{prefix:02x}"))).unwrap();
    }
    let notice = root.join("notice-design.json");
    write(&notice, b"notice");
    let old = candidate(&root, "00", 1);
    write(&old, json!({"assessed_at": EXPIRED}).to_string());
    assert_eq!(save(&cache, ""), None);
    assert!(old.is_file());
    assert!(!cache.path().unwrap().exists());

    fs::remove_file(notice).unwrap();
    assert_eq!(save(&cache, ""), Some(()));
    assert!(!old.exists());
}

#[test]
fn bounds_entry_enumeration_across_buckets_including_invalid_names() {
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(dir.path().join("state"));
    let root = cache.root().unwrap();
    for bucket in ["00", "ff"] {
        fs::create_dir_all(root.join(bucket)).unwrap();
        for number in 0..2048 {
            fs::write(root.join(bucket).join(format!("ignored-{number}")), b"").unwrap();
        }
    }
    let overflow = root.join("ff/overflow");
    write(&overflow, b"");
    assert_eq!(save(&cache, ""), None);
    assert!(!cache.path().unwrap().exists());
    fs::remove_file(&overflow).unwrap();
    assert_eq!(save(&cache, ""), Some(()));
    assert!(cache.path().unwrap().is_file());
}

#[test]
fn leaves_cache_untouched_on_contention_or_unavailable_state() {
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(dir.path().join("state"));
    let root = cache.root().unwrap();
    let old = candidate(&root, "00", 1);
    write(&old, json!({"assessed_at": EXPIRED}).to_string());
    let lock = StateLock::acquire_named(&root, OsStr::new(LOCK), LockOptions::default()).unwrap();
    assert_eq!(save(&cache, ""), None);
    assert!(old.is_file());
    assert!(!cache.path().unwrap().exists());

    drop(lock);
    let corrupt = candidate(&root, "ff", 1);
    write(&corrupt, b"{");
    assert_eq!(save(&cache, ""), None);
    assert_eq!(fs::read(&corrupt).unwrap(), b"{");
    assert!(!cache.path().unwrap().exists());
    fs::remove_file(corrupt).unwrap();
    assert_eq!(save(&cache, ""), Some(()));
    assert!(!old.exists());
    assert!(cache.path().unwrap().is_file());

    let blocked = cache_at(dir.path().join("blocked"));
    write(&blocked.state, b"keep");
    assert_eq!(save(&blocked, ""), None);
    assert_eq!(fs::read(blocked.state).unwrap(), b"keep");
}

#[test]
fn checks_save_size_in_reference_record_format() {
    let dir = tempfile::tempdir().unwrap();
    let at_limit = cache_at(dir.path().join("at-limit"));
    assert_eq!(save(&at_limit, ""), Some(()));
    let path = at_limit.path().unwrap();
    let baseline = serde_json::from_str(&read_record(&path).unwrap().unwrap()).unwrap();
    fs::remove_file(&path).unwrap();
    let padding = "x".repeat(LIMIT as usize - record_bytes(&baseline).len());
    assert_eq!(save(&at_limit, &padding), Some(()));
    assert!(fs::metadata(&path).unwrap().len() > LIMIT);
    assert!(read_record(&path).is_err());

    let over_limit = cache_at(dir.path().join("over-limit"));
    assert_eq!(save(&over_limit, &(padding + "x")), None);
    assert!(!over_limit.state.exists());
}

#[test]
fn maintains_cache_for_an_alias_reply_and_skips_a_missing_model() {
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(dir.path().join("state"));
    let root = cache.root().unwrap();
    let old = candidate(&root, "00", 1);
    write(&old, json!({"assessed_at": EXPIRED}).to_string());
    assert_eq!(save_with_model(&cache, Value::Null, ""), None);
    assert!(old.is_file());
    assert!(!cache.path().unwrap().exists());
    assert_eq!(save_with_model(&cache, json!("jev-latest"), ""), Some(()));
    assert!(!old.exists());
    let bytes = read_record(&cache.path().unwrap()).unwrap().unwrap();
    let row: Value = serde_json::from_str(&bytes).unwrap();
    assert_eq!(row["answered_model"], "jev-latest");
}

#[cfg(unix)]
#[test]
fn ignores_linked_buckets_and_records_and_refuses_linked_state() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(dir.path().join("state"));
    let root = cache.root().unwrap();
    let body = json!({"assessed_at": EXPIRED}).to_string();
    let outside = dir.path().join("outside");
    let target = candidate(&outside, "ff", 1);
    write(&target, &body);
    fs::create_dir_all(root.join("00")).unwrap();
    let linked_bucket = root.join("ff");
    let linked_file = candidate(&root, "00", 1);
    symlink(outside.join("ff"), &linked_bucket).unwrap();
    symlink(&target, &linked_file).unwrap();
    assert_eq!(save(&cache, ""), Some(()));
    assert!(fs::symlink_metadata(&linked_bucket).unwrap().is_symlink());
    assert!(fs::symlink_metadata(&linked_file).unwrap().is_symlink());
    assert_eq!(fs::read_to_string(&target).unwrap(), body);

    let linked_state = cache_at(dir.path().join("linked-state"));
    symlink(&outside, &linked_state.state).unwrap();
    assert_eq!(save(&linked_state, ""), None);
    assert!(!outside.join("rerank").exists());
}
