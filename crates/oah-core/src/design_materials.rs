//! Render and parse design materials parts and their reference records.

mod build;
mod check;
mod parse;
mod render;

pub use build::{
    BuildError, BuildOptions, Built, Finding, MaterialSources, MaterialsDesignRef,
    MaterialsDesignView, MaterialsSnapshot, SnapshotChoice, SourceHeads, SourceStatus,
    VerifiedEvidence, build, decision_inputs_digest, input_basis, policy_digest,
};
pub use check::{CheckContext, CheckOptions, CheckReport, CheckStatus, DecisionCheck, check};
pub use parse::{INVALID_CODE, MaterialsInvalid, parse, parse_with_material_errors, refs_of};

use std::cmp::Reverse;
use std::fmt;

use serde_json::{Value, json};

use crate::Coded;
use crate::models_records::ascii_json;
use crate::review::json::{canonical, sha256_hex};

const FENCE: &str = "```oah-materials";
pub const MAX_BYTES: usize = 1024 * 1024;
pub const INLINE_BUDGET: usize = 256 * 1024;
pub const TOO_LARGE_CODE: &str = "OAH_MATERIALS_EVIDENCE_TOO_LARGE";

/// A materials part at or above the design store's strict 1 MiB limit.
#[derive(Debug)]
pub struct MaterialsTooLarge {
    pub details: Value,
}

impl Coded for MaterialsTooLarge {
    fn code(&self) -> &'static str {
        TOO_LARGE_CODE
    }

    fn message(&self) -> String {
        format!(
            "the materials part would be {} bytes; a design part must stay under {MAX_BYTES} bytes, so narrow the selected paths or split the decisions across designs",
            self.details["measured_bytes"]
        )
    }
}

impl fmt::Display for MaterialsTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for MaterialsTooLarge {}

/// Render a validated version-2 record and check the full UTF-8 byte length.
pub fn render(record: &Value) -> Result<String, MaterialsTooLarge> {
    let text = render::markdown(record);
    if text.len() >= MAX_BYTES {
        return Err(MaterialsTooLarge {
            details: size_report(record, text.len()),
        });
    }
    Ok(text)
}

/// The compact sorted ASCII JSON used in the final Markdown data block.
pub fn canonical_json(record: &Value) -> String {
    ascii_json(&canonical(record))
}

/// Report the contribution of the original payloads to a measured materials part.
pub fn size_report(record: &Value, measured_bytes: usize) -> Value {
    let mut rows = Vec::new();
    for envelope in array(&record["portable_evidence"]) {
        let blobs = array(&envelope["blobs"]);
        let original_bytes: u64 = blobs.iter().filter_map(|blob| blob["bytes"].as_u64()).sum();
        let encoded_bytes = payload_bytes(blobs);
        rows.push((
            encoded_bytes,
            json!({
                "envelope": envelope_id(envelope),
                "source": envelope["source"]["id"],
                "blobs": blobs.len(),
                "original_bytes": original_bytes,
                "encoded_bytes": encoded_bytes,
            }),
        ));
    }
    rows.sort_by_key(|(encoded_bytes, _)| Reverse(*encoded_bytes));
    let mut plan: Vec<_> = rows
        .iter()
        .take(5)
        .map(|(_, row)| {
            format!(
                "narrow the selected paths of source {} ({} originals, {} bytes)",
                row["source"].as_str().unwrap_or_default(),
                row["blobs"],
                row["original_bytes"]
            )
        })
        .collect();
    plan.push(
        "or split the decisions across designs so each materials part stays under the bound".into(),
    );
    json!({
        "measured_bytes": measured_bytes, "limit": MAX_BYTES, "complete": false,
        "evidence": rows.into_iter().map(|(_, row)| row).collect::<Vec<_>>(), "plan": plan,
    })
}

/// Describe the UTF-8 part and the semantic text obtained by blanking original base64 data.
pub fn projection(text: &str, record: &Value) -> Value {
    let mut stripped = record.clone();
    let mut payload = 0;
    let mut envelopes = Vec::new();
    if let Some(items) = stripped["portable_evidence"].as_array_mut() {
        for (original, stripped) in array(&record["portable_evidence"]).iter().zip(items) {
            let mut blobs = Vec::new();
            for blob in stripped["blobs"].as_array_mut().into_iter().flatten() {
                let encoded_bytes = encoded_len(blob);
                payload += encoded_bytes;
                blob["data"] = json!("");
                blobs.push(json!({
                    "id": blob["id"], "kind": blob["kind"], "path_or_field": blob["path_or_field"],
                    "bytes": blob["bytes"], "sha256": blob["sha256"], "encoded_bytes": encoded_bytes,
                }));
            }
            envelopes.push(json!({
                "id": envelope_id(original), "source": original["source"]["id"],
                "snapshot": original["snapshot"]["digest"], "blobs": blobs,
            }));
        }
    }
    let semantic = text.replace(&canonical_json(record), &canonical_json(&stripped));
    json!({
        "version": 1, "kind": "oah-materials-projection",
        "part_bytes": text.len(), "part_digest": text_digest(text),
        "semantic_bytes": semantic.len(), "semantic_sha256": sha256_hex(semantic.as_bytes()),
        "original_payload_bytes": payload, "envelopes": envelopes,
        "inline_budget": INLINE_BUDGET, "semantic_fits_inline": semantic.len() <= INLINE_BUDGET,
        "limit": MAX_BYTES,
    })
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn encoded_len(blob: &Value) -> usize {
    blob["data"].as_str().map_or(0, str::len)
}

fn payload_bytes(blobs: &[Value]) -> usize {
    blobs.iter().map(encoded_len).sum()
}

fn envelope_id(envelope: &Value) -> String {
    text_digest(&canonical(envelope))
}

fn text_digest(text: &str) -> String {
    format!("sha256:{}", sha256_hex(text.as_bytes()))
}
