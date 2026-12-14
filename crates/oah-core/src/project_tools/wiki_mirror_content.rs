use std::{
    collections::{HashMap, hash_map::Entry},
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

/// A production caller must validate manifest provenance and bound reads to canonical IDs in the verified generation.
pub(super) fn verify_notes<'row>(
    resolved: &'row ResolvedResults<'_, '_>,
    mut read_bytes: impl FnMut(&str) -> io::Result<Vec<u8>>,
) -> Result<Vec<VerifiedRow<'row>>, GbrainResultError> {
    let mut notes = HashMap::new();
    let mut verified = Vec::with_capacity(resolved.rows.len());
    for row in &resolved.rows {
        let text = match notes.entry(row.path) {
            Entry::Occupied(note) => Rc::clone(note.get()),
            Entry::Vacant(note) => {
                // The released reader treats an I/O error as empty bytes, which still need a matching blob OID.
                let bytes = read_bytes(row.id).unwrap_or_default();
                let oid = match resolved.object_format {
                    Some("sha1") => blob_oid::<Sha1>(&bytes),
                    Some("sha256") => blob_oid::<Sha256>(&bytes),
                    _ => return Err(GbrainResultError::InvalidManifest),
                };
                if row.oid != Some(oid.as_str()) {
                    return Err(GbrainResultError::InvalidManifest);
                }
                Rc::clone(note.insert(Rc::from(String::from_utf8_lossy(&bytes).as_ref())))
            }
        };
        verified.push(VerifiedRow { row, text });
    }
    Ok(verified)
}

fn blob_oid<D: Digest>(bytes: &[u8]) -> String {
    let mut hasher = D::new();
    hasher.update(format!("blob {}\0", bytes.len()).as_bytes());
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
