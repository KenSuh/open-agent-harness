#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::{
    fs::{self, File},
    io,
    os::unix::fs::symlink,
    rc::Rc,
};

use serde_json::json;
use tempfile::{TempDir, tempdir};

#[path = "../src/project_tools/wiki_gbrain_results.rs"]
mod wiki_gbrain_results;
#[path = "../src/project_tools/wiki_mirror_content.rs"]
mod wiki_mirror_content;
#[path = "../src/project_tools/wiki_mirror_reader.rs"]
mod wiki_mirror_reader;

use wiki_gbrain_results::{CheckedManifest, ResolvedResults, ResolvedRow};
use wiki_mirror_content::{VerifyError, verify_notes};
use wiki_mirror_reader::{ReadError, verify_mirror};

const A: &str = "w0123456789abcdef01234567";
const B: &str = "wbbbbbbbbbbbbbbbbbbbbbbbb";
const C: &str = "wcccccccccccccccccccccccc";
const EMPTY: &str = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
const ABC: &str = "f2ba8f84ab5c1bce84a7b441cb1959cfc7093b7f";

fn mirror() -> (TempDir, File) {
    let dir = tempdir().unwrap();
    let held = File::open(dir.path()).unwrap();
    (dir, held)
}

fn hits<'a>(entries: &[(&'a str, &'a str, &'a str)]) -> ResolvedResults<'a, 'static> {
    ResolvedResults {
        rows: entries
            .iter()
            .enumerate()
            .map(|(row_index, &(id, path, oid))| ResolvedRow {
                row_index,
                id,
                path,
                oid: Some(oid),
                row_json: "{}",
            })
            .collect(),
        object_format: Some("sha1"),
        dropped: 0,
        degraded: Vec::new(),
    }
}

#[test]
fn uses_the_held_directory_and_shares_verified_text_in_hit_order() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("mirror");
    fs::create_dir(&path).unwrap();
    fs::write(path.join(format!("{A}.md")), b"a\xffb").unwrap();
    fs::write(path.join(format!("{B}.md")), b"").unwrap();
    let held = File::open(&path).unwrap();
    fs::rename(&path, dir.path().join("held")).unwrap();
    fs::create_dir(&path).unwrap();

    let stdout = json!([{"slug": "unknown"}, {"slug": format!("wiki/{A}")}, {"slug": B},
                        {"slug": C}, {"slug": A}])
    .to_string();
    for (format, raw, empty) in [
        ("sha1", "208c2ed4bc9527f38cd04399cecde2ac1b56b5ee", EMPTY),
        (
            "sha256",
            "d8930dfd5669e031a2827f93ed6ff02ee33f739cad5bde25278ff223e8af8a7c",
            "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
        ),
    ] {
        let manifest = json!({
            "digest": "fixture", "source": {"object_format": format},
            "entries": [
                {"id": A, "path": "wiki/raw.md", "oid": raw},
                {"id": B, "path": "wiki/empty.md", "oid": empty},
                {"id": C, "path": "wiki/raw.md", "oid": raw},
            ],
        });
        let resolved = CheckedManifest::check(&manifest, "fixture")
            .and_then(|m| m.resolve(&stdout, "", "wiki", |_| false))
            .unwrap_or_else(|e| panic!("{}", e.code()));
        let rows = verify_mirror(&resolved, &held, 3, 3).unwrap();
        assert_eq!(
            rows.iter()
                .map(|r| (r.row.row_index, r.text.as_ref()))
                .collect::<Vec<_>>(),
            [(1, "a�b"), (2, ""), (3, "a�b"), (4, "a�b")]
        );
        assert!(Rc::ptr_eq(&rows[0].text, &rows[2].text));
        assert!(Rc::ptr_eq(&rows[0].text, &rows[3].text));
    }
}

#[test]
fn enforces_both_byte_budgets_at_zero_exact_one_over_and_maximum() {
    let (dir, held) = mirror();
    for id in [A, B] {
        fs::write(dir.path().join(format!("{id}.md")), b"abc").unwrap();
    }
    fs::write(dir.path().join(format!("{C}.md")), b"").unwrap();
    let empty = hits(&[(C, "empty", EMPTY)]);
    assert_eq!(
        verify_mirror(&empty, &held, 0, 0).unwrap()[0].text.as_ref(),
        ""
    );
    let notes = hits(&[
        (A, "a", ABC),
        (A, "a", ABC),
        (B, "b", ABC),
        (C, "empty", EMPTY),
    ]);
    for (per_note, total) in [(3, 6), (u64::MAX, u64::MAX)] {
        assert_eq!(
            verify_mirror(&notes, &held, per_note, total).unwrap().len(),
            4
        );
    }
    for (per_note, total, error) in [
        (0, 6, ReadError::NoteLimit),
        (2, 6, ReadError::NoteLimit),
        (3, 0, ReadError::TotalLimit),
        (3, 5, ReadError::TotalLimit),
    ] {
        assert_eq!(
            verify_mirror(&notes, &held, per_note, total).err(),
            Some(VerifyError::Read(error))
        );
    }
}

#[test]
fn rejects_noncanonical_ids_even_on_cache_hits() {
    let (dir, held) = mirror();
    fs::write(dir.path().join(format!("{A}.md")), b"").unwrap();
    for id in [
        "",
        "W0123456789abcdef01234567",
        "w0123456789Abcdef01234567",
        "w0123456789abcdef0123456",
        "w0123456789abcdef012345678",
        "w0123456789abcdef0123456g",
        "w0123456789abcdef012345é",
        "w0123456789abcdef0123456/",
        "w0123456789abcdef0123456\0",
        "w0123456789abcdef01234567.md",
    ] {
        for path in ["a", "b"] {
            let notes = hits(&[(A, "a", EMPTY), (id, path, EMPTY)]);
            assert_eq!(
                verify_mirror(&notes, &held, 0, 0).err(),
                Some(VerifyError::Read(ReadError::InvalidId)),
                "{id:?} at {path}"
            );
        }
    }
}

#[test]
fn refuses_symlinks_hard_links_and_directories() {
    let (dir, held) = mirror();
    let original = dir.path().join("empty");
    fs::write(&original, b"").unwrap();
    symlink(&original, dir.path().join(format!("{A}.md"))).unwrap();
    fs::hard_link(&original, dir.path().join(format!("{B}.md"))).unwrap();
    fs::create_dir(dir.path().join(format!("{C}.md"))).unwrap();
    for id in [A, B, C] {
        let notes = hits(&[(id, "a", EMPTY)]);
        assert_eq!(
            verify_mirror(&notes, &held, 0, 0).err(),
            Some(VerifyError::Read(ReadError::UnsafeFile)),
            "{id}"
        );
    }
}

#[test]
fn only_the_fixture_reader_can_substitute_empty_bytes_on_io_failure() {
    let (dir, held) = mirror();
    let file = dir.path().join(format!("{A}.md"));
    fs::write(&file, b"").unwrap();
    let notes = hits(&[
        (A, "a", EMPTY),
        (B, "b", EMPTY),
        ("invalid", "later", EMPTY),
    ]);
    let legacy = verify_notes(&notes, |_| Err(io::ErrorKind::PermissionDenied.into())).unwrap();
    assert_eq!(legacy.len(), 3);
    assert_eq!(
        verify_mirror(&notes, &held, 0, 0).err(),
        Some(VerifyError::Read(ReadError::Missing))
    );
    let not_directory = File::open(file).unwrap();
    assert_eq!(
        verify_mirror(&notes, &not_directory, 0, 0).err(),
        Some(VerifyError::Read(ReadError::Io(
            io::ErrorKind::NotADirectory
        )))
    );
}

#[test]
fn rejects_raw_byte_and_cached_oid_mismatches_before_later_hits() {
    let (dir, held) = mirror();
    fs::write(dir.path().join(format!("{A}.md")), b"a\xfeb").unwrap();
    let other_raw = "208c2ed4bc9527f38cd04399cecde2ac1b56b5ee";
    let actual = "8bd6b50242f6ad857623dd196b253a1eac2e31d4";
    for notes in [
        hits(&[(A, "a", other_raw), (C, "missing", EMPTY)]),
        hits(&[(A, "a", actual), (B, "a", other_raw), (C, "missing", EMPTY)]),
    ] {
        assert_eq!(
            verify_mirror(&notes, &held, 3, 3).err(),
            Some(VerifyError::OidMismatch)
        );
    }
}
