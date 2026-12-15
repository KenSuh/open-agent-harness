//! Strict reads require a held mirror directory. The caller must authenticate
//! the manifest and bind it and the supplied limits to that same generation.
//! A read failure aborts the projection even for an expected empty blob.
//! Byte limits bound input, not wall time. The caller owns generation lookup.

#![cfg(any(target_os = "macos", target_os = "linux", windows))]

use std::io;
#[cfg(unix)]
use std::{fs::File, io::Read, os::unix::fs::MetadataExt};

#[cfg(unix)]
use rustix::{
    fs::{Mode, OFlags, openat},
    io::Errno,
};

use super::{
    wiki_gbrain_results::ResolvedResults,
    wiki_mirror_content::{VerifiedRow, VerifyError, verify_with},
};

#[cfg(unix)]
pub(super) type Directory = File;
#[cfg(windows)]
#[path = "wiki_mirror_reader/windows.rs"]
mod windows;
#[cfg(windows)]
pub(super) type Directory = oah_core::fsx::skill_publish::Folder;
#[cfg(windows)]
pub(super) use windows::read_note;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ReadError {
    InvalidId,
    UnsafeFile,
    Missing,
    Io(io::ErrorKind),
    NoteLimit,
    TotalLimit,
}

pub(super) fn verify_mirror<'row>(
    resolved: &'row ResolvedResults<'_, '_>,
    directory: &Directory,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<Vec<VerifiedRow<'row>>, VerifyError<ReadError>> {
    let mut remaining = max_total_bytes;
    verify_with(
        resolved,
        |id| read_note(directory, id, max_file_bytes, &mut remaining),
        |row, verified_oid| {
            check_id(row.id).map_err(VerifyError::Read)?;
            if row.oid != verified_oid {
                return Err(VerifyError::OidMismatch);
            }
            Ok(())
        },
    )
}

fn check_id(id: &str) -> Result<(), ReadError> {
    if let Some(hex) = id.strip_prefix('w')
        && hex.len() == 24
        && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        Ok(())
    } else {
        Err(ReadError::InvalidId)
    }
}

fn read_limit(max_file_bytes: u64, remaining: u64) -> (u64, ReadError) {
    if max_file_bytes <= remaining {
        (max_file_bytes, ReadError::NoteLimit)
    } else {
        (remaining, ReadError::TotalLimit)
    }
}

#[cfg(unix)]
fn open_note(directory: &File, id: &str) -> Result<File, ReadError> {
    check_id(id)?;
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    let fd =
        openat(directory, format!("{id}.md"), flags, Mode::empty()).map_err(|err| match err {
            Errno::LOOP => ReadError::UnsafeFile,
            Errno::NOENT => ReadError::Missing,
            _ => ReadError::Io(io::Error::from(err).kind()),
        })?;
    Ok(File::from(fd))
}

#[cfg(unix)]
pub(super) fn read_note(
    directory: &File,
    id: &str,
    max_file_bytes: u64,
    remaining: &mut u64,
) -> Result<Vec<u8>, ReadError> {
    let file = open_note(directory, id)?;
    let metadata = file.metadata().map_err(|err| ReadError::Io(err.kind()))?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(ReadError::UnsafeFile);
    }
    read_bounded(file, metadata.len(), max_file_bytes, remaining)
}

#[cfg(unix)]
fn read_bounded(
    input: impl Read,
    reported_len: u64,
    max_file_bytes: u64,
    remaining: &mut u64,
) -> Result<Vec<u8>, ReadError> {
    let (limit, exceeded) = read_limit(max_file_bytes, *remaining);
    if reported_len > limit {
        return Err(exceeded);
    }
    let mut bytes = Vec::new();
    input
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| ReadError::Io(err.kind()))?;
    let used = bytes.len() as u64;
    if used > limit {
        return Err(exceeded);
    }
    *remaining -= used;
    Ok(bytes)
}

#[cfg(unix)]
#[test]
fn opens_regular_markdown_with_nonblocking_status() {
    let dir = tempfile::tempdir().unwrap();
    let held = File::open(dir.path()).unwrap();
    let id = "w0123456789abcdef01234567";
    std::fs::write(dir.path().join(format!("{id}.md")), b"# Fixture\n").unwrap();

    let file = open_note(&held, id).unwrap();

    let flags = rustix::fs::fcntl_getfl(&file).unwrap();
    assert!(
        flags.contains(OFlags::NONBLOCK),
        "live file flags: {flags:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_short_size_hint_allows_at_most_one_excess_byte() {
    for (max_file, mut remaining, error) in
        [(2, 5, ReadError::NoteLimit), (5, 2, ReadError::TotalLimit)]
    {
        let mut input = &b"abcdef"[..];
        assert_eq!(
            read_bounded(&mut input, 1, max_file, &mut remaining),
            Err(error)
        );
        assert_eq!(input, b"def");
    }
}

#[cfg(unix)]
#[test]
fn a_read_error_discards_partial_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let write_only = File::create(dir.path().join("write-only")).unwrap();
    let input = b"abc".as_slice().chain(write_only);
    let mut remaining = 3;
    assert!(matches!(
        read_bounded(input, 3, 3, &mut remaining),
        Err(ReadError::Io(_))
    ));
    assert_eq!(remaining, 3);
}
