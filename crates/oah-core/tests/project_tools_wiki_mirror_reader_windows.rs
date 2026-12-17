#![cfg(windows)]

use std::{
    fs, io,
    os::windows::fs::{OpenOptionsExt, symlink_file},
    path::PathBuf,
    rc::Rc,
};

use oah_core::fsx::skill_publish::{Folder, ProjectRoot};
use serde_json::json;
use tempfile::TempDir;
use windows_sys::Win32::Foundation::{ERROR_PRIVILEGE_NOT_HELD, ERROR_SHARING_VIOLATION};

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

struct Fixture {
    held: Folder,
    mirror: PathBuf,
    _temp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let home = base.join("home");
        let project = base.join("project");
        let mirror = project.join("mirror");
        fs::create_dir(&home).unwrap();
        fs::create_dir_all(&mirror).unwrap();
        let root = ProjectRoot::open(&project, &home).unwrap();
        Self {
            held: root.folder().unwrap().folder("mirror").unwrap(),
            mirror,
            _temp: temp,
        }
    }

    fn leaf(&self, id: &str) -> PathBuf {
        self.mirror.join(format!("{id}.md"))
    }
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
fn holds_the_project_ancestor_and_reads_each_path_once_in_hit_order() {
    let f = Fixture::new();
    fs::write(f.leaf(A), b"a\xffb").unwrap();
    fs::write(f.leaf(B), b"").unwrap();
    let project = f.mirror.parent().unwrap();
    let moved = project.with_file_name("moved");
    assert!(fs::rename(project, &moved).is_err());

    let stdout = json!([{"slug": "unknown"}, {"slug": format!("wiki/{A}")},
                        {"slug": B}, {"slug": C}, {"slug": A}])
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
        let rows = verify_mirror(&resolved, &f.held, 3, 3).unwrap();
        assert_eq!(
            rows.iter()
                .map(|r| (r.row.row_index, r.text.as_ref()))
                .collect::<Vec<_>>(),
            [(1, "a�b"), (2, ""), (3, "a�b"), (4, "a�b")]
        );
        assert!(Rc::ptr_eq(&rows[0].text, &rows[2].text));
        assert!(Rc::ptr_eq(&rows[0].text, &rows[3].text));
    }
    drop(f.held);
    fs::rename(project, moved).unwrap();
}

#[test]
fn charges_only_bytes_read_and_reports_the_tighter_limit() {
    let f = Fixture::new();
    fs::write(f.leaf(A), b"abc").unwrap();
    fs::write(f.leaf(B), b"abc").unwrap();
    fs::write(f.leaf(C), b"").unwrap();
    let empty = hits(&[(C, "empty", EMPTY)]);
    let rows = verify_mirror(&empty, &f.held, 0, 0).unwrap();
    assert_eq!(rows[0].text.as_ref(), "");
    let notes = hits(&[
        (A, "a", ABC),
        (A, "a", ABC),
        (B, "b", ABC),
        (C, "empty", EMPTY),
    ]);
    for (per_note, total) in [(3, 6), (u64::MAX, u64::MAX)] {
        let rows = verify_mirror(&notes, &f.held, per_note, total).unwrap();
        assert_eq!(rows.len(), 4);
    }
    for (per_note, total, error) in [
        (0, 6, ReadError::NoteLimit),
        (2, 6, ReadError::NoteLimit),
        (2, 2, ReadError::NoteLimit),
        (3, 0, ReadError::TotalLimit),
        (3, 5, ReadError::TotalLimit),
    ] {
        assert_eq!(
            verify_mirror(&notes, &f.held, per_note, total).err(),
            Some(VerifyError::Read(error))
        );
    }
}

#[test]
fn rejects_noncanonical_ids_on_first_reads_and_cached_paths() {
    let f = Fixture::new();
    fs::write(f.leaf(A), b"").unwrap();
    for id in [
        "",
        "W0123456789abcdef01234567",
        "w0123456789Abcdef01234567",
        "w0123456789abcdef0123456",
        "w0123456789abcdef012345678",
        "w0123456789abcdef0123456g",
        "w0123456789abcdef0123456\\",
        "w0123456789abcdef0123456:",
        "w0123456789abcdef0123456\0",
        "w0123456789abcdef01234567.md",
    ] {
        for path in ["a", "b"] {
            let notes = hits(&[(A, "a", EMPTY), (id, path, EMPTY)]);
            assert_eq!(
                verify_mirror(&notes, &f.held, 0, 0).err(),
                Some(VerifyError::Read(ReadError::InvalidId)),
                "{id:?} at {path}"
            );
        }
    }
}

#[test]
fn rejects_wrong_raw_bytes_and_alias_digests_before_a_later_missing_note() {
    let f = Fixture::new();
    fs::write(f.leaf(A), b"a\xfeb").unwrap();
    let actual = "8bd6b50242f6ad857623dd196b253a1eac2e31d4";
    let same_text = "208c2ed4bc9527f38cd04399cecde2ac1b56b5ee";
    for notes in [
        hits(&[(A, "a", same_text), (C, "missing", EMPTY)]),
        hits(&[(A, "a", actual), (B, "a", same_text), (C, "missing", EMPTY)]),
    ] {
        assert_eq!(
            verify_mirror(&notes, &f.held, 3, 3).err(),
            Some(VerifyError::OidMismatch)
        );
    }
}

#[test]
fn missing_and_exclusively_held_files_cannot_supply_an_empty_blob() {
    let f = Fixture::new();
    let notes = hits(&[(A, "a", EMPTY)]);
    let legacy = verify_notes(&notes, |_| Err(io::ErrorKind::NotFound.into())).unwrap();
    assert_eq!(legacy[0].text.as_ref(), "");
    assert_eq!(
        verify_mirror(&notes, &f.held, 0, 0).err(),
        Some(VerifyError::Read(ReadError::Missing))
    );
    fs::write(f.leaf(A), b"").unwrap();
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(f.leaf(A))
        .unwrap();
    let kind = io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION as i32).kind();
    assert_eq!(
        verify_mirror(&notes, &f.held, 0, 0).err(),
        Some(VerifyError::Read(ReadError::Io(kind)))
    );
    drop(locked);
    assert_eq!(verify_mirror(&notes, &f.held, 0, 0).unwrap().len(), 1);
}

#[test]
fn refuses_hard_links_directories_and_junctions() {
    let f = Fixture::new();
    let original = f.mirror.join("original");
    fs::write(&original, b"").unwrap();
    fs::hard_link(original, f.leaf(A)).unwrap();
    fs::create_dir(f.leaf(B)).unwrap();
    junction::create(f.leaf(B), f.leaf(C)).unwrap();
    assert_eq!(
        verify_mirror(&hits(&[(A, "a", EMPTY)]), &f.held, 0, 0).err(),
        Some(VerifyError::Read(ReadError::UnsafeFile))
    );
    for id in [B, C] {
        let notes = hits(&[(id, "a", EMPTY)]);
        let error = verify_mirror(&notes, &f.held, 0, 0).err();
        assert!(
            matches!(
                error,
                Some(VerifyError::Read(
                    ReadError::UnsafeFile | ReadError::Io(io::ErrorKind::PermissionDenied)
                ))
            ),
            "{id}: {error:?}"
        );
    }
}

#[test]
fn refuses_file_symlinks_when_the_account_can_create_them() {
    let f = Fixture::new();
    let original = f.mirror.join("original");
    fs::write(&original, b"").unwrap();
    match symlink_file(original, f.leaf(A)) {
        Ok(()) => {}
        Err(e) if e.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD as i32) => {
            eprintln!("File symlink check unavailable: {e}");
            return;
        }
        Err(e) => panic!("creating the fixture symlink failed: {e}"),
    }
    assert_eq!(
        verify_mirror(&hits(&[(A, "a", EMPTY)]), &f.held, 0, 0).err(),
        Some(VerifyError::Read(ReadError::UnsafeFile))
    );
}
