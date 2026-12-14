//! Staleness projection for the read-only status path.
//!
//! The future adapter must check the pending journal, capture one comparison time,
//! load and project the document, then check the pending journal again before
//! returning status. Keep the bounded file reads and filesystem error behavior of
//! the snapshot reader. Unsupported comparisons require the pinned Python fallback.
//! Public JSON and text output also need parity, including intent and design state.

use super::{LeaseDocumentV1, LeaseExpiryError, LeaseRecordV1, json, lease_expired};

#[derive(Debug)]
pub struct LeaseStatusEntry<'document, 'raw> {
    pub record: &'document LeaseRecordV1<'raw>,
    pub stale: bool,
}

/// Project a document from [super::read_lease_document] in its original record order.
///
/// Expiries at or before `now` are stale. Missing and empty documents have no
/// comparisons. A comparison error stops the projection.
pub fn project_lease_status<'document, 'raw>(
    document: &'document LeaseDocumentV1<'raw>,
    now: &[u8],
) -> Result<Vec<LeaseStatusEntry<'document, 'raw>>, LeaseExpiryError> {
    document
        .records
        .iter()
        .map(|record| {
            let expiry = record
                .core
                .iter()
                .find(|member| member.name.as_ref() == b"expires_at")
                .and_then(|member| document.raw?.get(member.value_span.clone()))
                .and_then(|value| std::str::from_utf8(value).ok())
                .and_then(json::string)
                .ok_or(LeaseExpiryError::ExpiryTimestamp)?;
            Ok(LeaseStatusEntry {
                record,
                stale: lease_expired(&expiry, now)?,
            })
        })
        .collect()
}
