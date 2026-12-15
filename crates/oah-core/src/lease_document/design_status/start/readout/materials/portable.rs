mod material_link;
mod membership;
mod provenance;
mod selection;
mod spec;

use serde_json::Value;
use std::collections::BTreeSet;

use crate::review::json::{canonical, record_bytes, sha256_hex};

use super::super::super::super::digest;
use super::{Decoded, ENTRY_LIMIT, Original};

const SPEC: &[&str] = &[
    "id",
    "provider",
    "locator",
    "track",
    "tag_prefix",
    "channel",
    "ref",
    "paths",
    "manifest_path",
    "release_order",
    "selection_policy",
    "verification_policy",
];

type Proof<T> = Result<T, &'static str>;

pub(super) fn exact(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.len() == keys.len() && keys.iter().all(|key| map.contains_key(*key)))
}

fn require(condition: bool, reason: &'static str) -> Proof<()> {
    condition.then_some(()).ok_or(reason)
}

fn hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn bare(value: &Value) -> Option<&str> {
    let text = value.as_str()?;
    let text = text.strip_prefix("sha256:").unwrap_or(text);
    hex(text, 64).then_some(text)
}

fn compact_digest(value: &Value) -> String {
    digest(canonical(value).as_bytes())
}

fn saved_digest(value: &Value) -> String {
    digest(record_bytes(value).as_bytes())
}

fn same(left: &Value, right: &Value, fields: &[(&str, &str)]) -> bool {
    fields.iter().all(|&(a, b)| left[a] == right[b])
}

pub(super) fn originals(
    record: &Value,
    decoded: Vec<Vec<Decoded>>,
) -> Result<Vec<Original>, String> {
    let envelopes = record["portable_evidence"]
        .as_array()
        .ok_or("invalid envelope roster")?;
    let materials = record["materials"]
        .as_array()
        .ok_or("invalid material roster")?;
    let identities: Vec<_> = envelopes.iter().map(compact_digest).collect();
    let known: BTreeSet<_> = identities.iter().map(String::as_str).collect();
    if known.len() != identities.len() {
        return Err("duplicate external portable envelope identity".into());
    }
    if materials
        .iter()
        .map(|m| &m["portable_evidence_id"])
        .any(|id| !id.is_null() && !id.as_str().is_some_and(|value| known.contains(value)))
    {
        return Err("a material names an unknown external envelope identity".into());
    }
    let mut originals = Vec::new();
    for (n, ((envelope, id), blobs)) in envelopes.iter().zip(identities).zip(decoded).enumerate() {
        originals.extend(
            envelope_originals(envelope, materials, blobs, (&id, n)).map_err(|why| {
                format!("portable_evidence[{n}] failed its neutral wire validation ({why})")
            })?,
        );
    }
    Ok(originals)
}

fn envelope_originals(
    evidence: &Value,
    materials: &[Value],
    decoded: Vec<Decoded>,
    (id, index): (&str, usize),
) -> Proof<Vec<Original>> {
    require(
        exact(
            evidence,
            &[
                "version",
                "kind",
                "source",
                "spec_digest",
                "snapshot",
                "provenance",
                "blobs",
            ],
        ) && evidence["version"].as_u64() == Some(1)
            && evidence["kind"] == "oah-portable-evidence",
        "not the pinned portable envelope schema",
    )?;
    let source = &evidence["source"];
    require(
        exact(source, SPEC) && source["id"].is_string(),
        "incomplete SourceSpec",
    )?;
    let mut spec = source.clone();
    spec.as_object_mut()
        .ok_or("incomplete SourceSpec")?
        .remove("id");
    require(
        evidence["spec_digest"] == compact_digest(&spec),
        "SourceSpec digest mismatch",
    )?;
    spec::validate(&spec)?;
    let snapshot = &evidence["snapshot"];
    let manifest = &snapshot["manifest"];
    require(
        exact(snapshot, &["digest", "manifest"]) && manifest.is_object(),
        "malformed nested snapshot",
    )?;
    require(
        exact(
            manifest,
            &[
                "version",
                "kind",
                "spec",
                "spec_digest",
                "content_key",
                "files",
                "license",
                "document",
                "notices",
                "observed",
                "verified",
                "problems",
            ],
        ) && snapshot["digest"] == saved_digest(manifest)
            && manifest["kind"] == "oah-source-snapshot"
            && manifest["version"].as_u64() == Some(1)
            && manifest["verified"].is_boolean()
            && bare(&manifest["content_key"]).is_some()
            && ["files", "notices", "problems"]
                .iter()
                .all(|key| manifest[*key].is_array())
            && exact(&manifest["observed"], &["commit", "ref", "release"])
            && manifest["spec"] == spec
            && manifest["spec_digest"] == evidence["spec_digest"],
        "snapshot manifest identity mismatch",
    )?;
    let proven = provenance::validate(evidence, &spec)?;
    let linked: Vec<_> = materials
        .iter()
        .filter(|m| m["portable_evidence_id"] == id)
        .collect();
    require(
        !linked.is_empty(),
        "the external envelope identity has no matching material",
    )?;
    for material in &linked {
        material_link::validate(material, evidence, &proven)?;
    }
    let qualified = spec::public_source(&spec)?
        && manifest["verified"] == true
        && !proven.observation.is_null()
        && linked
            .iter()
            .all(|m| m["checked"]["historical"] == "verified");
    membership::originals(evidence, proven.selection, decoded, (id, index, qualified))
}
