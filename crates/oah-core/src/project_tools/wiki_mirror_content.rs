use std::{
    collections::{HashMap, hash_map::Entry},
    convert::Infallible,
    io,
    rc::Rc,
};

use sha1::Sha1;
use sha2::{Digest, Sha256};

use super::wiki_gbrain_results::{GbrainResultError, ResolvedResults, ResolvedRow};

pub(super) struct VerifiedRow<'row> {
    pub(super) row: &'row ResolvedRow<'row, 'row>,
    pub(super) text: Rc<str>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum VerifyError<E> {
    Read(E),
    InvalidObjectFormat,
    OidMismatch,
}

/// Released Python fixture semantics only. An I/O error supplies empty bytes,
/// and later aliases of a path reuse the first hit unconditionally.
#[allow(dead_code, reason = "Used by the release conformance fixtures")]
pub(super) fn verify_notes<'row>(
    resolved: &'row ResolvedResults<'_, '_>,
    mut read_bytes: impl FnMut(&str) -> io::Result<Vec<u8>>,
) -> Result<Vec<VerifiedRow<'row>>, GbrainResultError> {
    verify_with(
        resolved,
        |id| Ok::<_, Infallible>(read_bytes(id).unwrap_or_default()),
        |_, _| Ok(()),
    )
    .map_err(|_| GbrainResultError::InvalidManifest)
}

pub(super) fn verify_with<'row, E>(
    resolved: &'row ResolvedResults<'_, '_>,
    mut read_bytes: impl FnMut(&str) -> Result<Vec<u8>, E>,
    check_reuse: impl Fn(&ResolvedRow<'_, '_>, Option<&str>) -> Result<(), VerifyError<E>>,
) -> Result<Vec<VerifiedRow<'row>>, VerifyError<E>> {
    let mut notes = HashMap::new();
    let mut verified = Vec::with_capacity(resolved.rows.len());
    for row in &resolved.rows {
        let text = match notes.entry(row.path) {
            Entry::Occupied(note) => {
                let (oid, text) = note.get();
                check_reuse(row, *oid)?;
                Rc::clone(text)
            }
            Entry::Vacant(note) => {
                let bytes = read_bytes(row.id).map_err(VerifyError::Read)?;
                let oid = resolved
                    .object_format
                    .and_then(|format| git_blob_oid(&bytes, format))
                    .ok_or(VerifyError::InvalidObjectFormat)?;
                if row.oid != Some(oid.as_str()) {
                    return Err(VerifyError::OidMismatch);
                }
                let text = Rc::from(String::from_utf8_lossy(&bytes).as_ref());
                note.insert((row.oid, Rc::clone(&text)));
                text
            }
        };
        verified.push(VerifiedRow { row, text });
    }
    Ok(verified)
}

pub(super) fn git_blob_oid(bytes: &[u8], format: &str) -> Option<String> {
    match format {
        "sha1" => Some(blob_oid::<Sha1>(bytes)),
        "sha256" => Some(blob_oid::<Sha256>(bytes)),
        _ => None,
    }
}

pub(super) fn blob_oid<D: Digest>(bytes: &[u8]) -> String {
    let mut hasher = D::new();
    hasher.update(format!("blob {}\0", bytes.len()).as_bytes());
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
