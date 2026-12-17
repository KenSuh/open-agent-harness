use chrono::{DateTime, Utc};
use oah_core::capabilities::select::candidates;
use oah_core::capabilities::{Entry, ParentInventoryError, parse_parent, qualified, read_parent};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn pinned_empty_inventory_digest_and_expiry() {
    let raw = br#"{
        "version": 1, "target": {"route": "parent"}, "entries": [], "completeness": "partial",
        "observed_at": "2026-11-09T12:00:00+00:00", "expires_at": "2026-11-09T12:05:00+00:00",
        "digest": "sha256:b58f9a4cb913aace398f48207b7802d05561814ce3b2cbd80abcede8d5c19a0b"
    }"#;
    let parent = parse_parent(raw, "2026-11-09T12:04:59.999999Z".parse().unwrap()).unwrap();
    assert!(parent.entries().is_empty());
    assert_eq!(
        parent.stable_digest(),
        "sha256:9d3ea622eca98955feff9cb1064f95dc313ae8ea17f02fb0688d6495ec6aaf92"
    );
    assert_eq!(
        parse_parent(raw, "2026-11-09T12:05:00Z".parse().unwrap())
            .unwrap_err()
            .detail(),
        "the inventory's evidence has expired; read the tools again and write a new inventory"
    );
}

#[test]
fn invalid_json_diagnostics_for_bytes() {
    let now = "2026-11-09T12:00:00Z".parse().unwrap();
    for (raw, expected) in [
        ("null", "it is missing"),
        (
            "{\"x\":1,\"\\u0078\":2}",
            "it is unreadable, over 1 MiB or not JSON",
        ),
        ("1e400", "it is unreadable, over 1 MiB or not JSON"),
        (
            "18446744073709551616",
            "it is unreadable, over 1 MiB or not JSON",
        ),
        (
            "{}",
            "the inventory has keys ['completeness', 'digest', 'entries', 'expires_at', 'observed_at', 'target', 'version'] (missing ['completeness', 'digest', 'entries', 'expires_at', 'observed_at', 'target', 'version'], unknown [])",
        ),
    ] {
        assert_eq!(
            parse_parent(raw.as_bytes(), now).unwrap_err().detail(),
            expected
        );
    }
}

#[test]
#[ignore = "requires pinned v1.7.14 Git objects and OAH_CAPABILITY_ORACLE_PYTHON"]
fn pinned_python_parent_inventories() {
    let python = std::env::var_os("OAH_CAPABILITY_ORACLE_PYTHON")
        .expect("set OAH_CAPABILITY_ORACLE_PYTHON to Python with tarfile extraction filters");
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo = crate_root.join("../..");
    let fixtures = tempfile::Builder::new()
        .prefix("oah-parent-fixtures-")
        .tempdir_in(&repo)
        .unwrap();
    let output = Command::new(python)
        .current_dir(&repo)
        .args(["-I", "-B", "-S", "-X", "utf8"])
        .arg(crate_root.join("tests/capabilities_parent_oracle.py"))
        .arg(fixtures.path())
        .output()
        .expect("run the local Python parent inventory oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let fixture: Value = serde_json::from_slice(&output.stdout).unwrap();
    let child: Vec<Entry> = serde_json::from_value(fixture["direct"].clone()).unwrap();
    let class = fixture["cls"].as_str().unwrap();
    let rows = fixture["rows"].as_array().unwrap();
    for row in rows {
        let name = row["name"].as_str().unwrap();
        let path = fixtures.path().join(row["file"].as_str().unwrap());
        let now: DateTime<Utc> = row["now"].as_str().unwrap().parse().unwrap();
        let before = fs::read(&path).ok();
        let result = read_parent(&path, now);
        if let Some(detail) = row["detail"].as_str() {
            let error = result.expect_err(name);
            assert_eq!(error.detail(), detail, "{name}");
            assert_eq!(json!(ParentInventoryError::CODE), row["code"], "{name}");
            assert_eq!(
                json!(ParentInventoryError::EXIT_CODE),
                row["exit_code"],
                "{name}"
            );
            assert_eq!(
                error.to_string(),
                format!(
                    "{}: the parent inventory {}: {detail}",
                    ParentInventoryError::CODE,
                    path.display()
                ),
                "{name}"
            );
        } else {
            let parent = result.unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(parent.digest(), row["digest"], "{name}");
            assert_eq!(parent.stable_digest(), row["stable"], "{name}");
            assert_eq!(parent.expires_at(), row["expires_at"], "{name}");
            if let Some(record) = row.get("record") {
                assert_eq!(&json!(parent), record, "{name}");
            }
            let found = candidates(class, &child, Some(parent.entries()), now).unwrap();
            let found: Vec<_> = found
                .iter()
                .map(|(entry, route)| (&entry.id, route))
                .collect();
            assert_eq!(json!(found), row["candidates"], "{name}");
            let order: Vec<_> = parent.entries().iter().map(|entry| &entry.id).collect();
            assert_eq!(json!(order), row["order"], "{name}");
            let qualification: Vec<_> = parent
                .entries()
                .iter()
                .map(|e| qualified(e, now).unwrap())
                .collect();
            assert_eq!(json!(qualification), row["qualification"], "{name}");
        }
        assert_eq!(fs::read(path).ok(), before, "{name} changed its input");
    }
    eprintln!(
        "{} synthetic parent-inventory checks matched v1.7.14",
        rows.len()
    );
}
