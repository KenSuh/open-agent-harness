mod selection;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::{GeneralPurpose, PAD, STANDARD};
use serde_json::{Map, Value, json};

use crate::review::json::{canonical, record_bytes, sha256_hex};
use crate::review::{license, snapshot as limits};

use super::model::{exact, falsy, hex, hex_digest, validate_observation, version_one};
use super::snapshot;

const KIND: &str = "oah-portable-evidence";
const SPEC_KEYS: &[&str] = &[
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
const MAX_BLOBS: usize = 2048;
const MAX_TOTAL_BYTES: usize = 128 << 20;
const NOTES_LIMIT: usize = 64 * 1024;
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    PAD.with_decode_allow_trailing_bits(true),
);

pub const HISTORICAL: &str = "verified-from-portable-bytes";
pub const OFFLINE_FRESHNESS: &str = "unknown(offline-or-unregistered)";

#[derive(Debug, PartialEq, Eq)]
pub enum PortableError {
    Invalid(String),
    Missing(String),
}

impl PortableError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "OAH_SOURCES_EVIDENCE_INVALID",
            Self::Missing(_) => "OAH_SOURCES_EVIDENCE_MISSING",
        }
    }
}

impl fmt::Display for PortableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Invalid(detail) | Self::Missing(detail)) = self;
        write!(f, "{}: {detail}", self.code())
    }
}

impl std::error::Error for PortableError {}

fn bad(detail: impl Into<String>) -> PortableError {
    PortableError::Invalid(detail.into())
}

#[derive(Debug, PartialEq, Eq)]
pub struct OriginalUse<'a> {
    pub kind: &'static str,
    pub path_or_field: std::borrow::Cow<'a, str>,
    pub sha256: &'a Value,
}

pub fn uses<'a>(
    manifest: &'a Value,
    selection: Option<&'a Value>,
) -> Result<Vec<OriginalUse<'a>>, PortableError> {
    if !manifest.is_object() {
        return Err(bad("manifest is not an object"));
    }
    snapshot::validate_shape(manifest).map_err(bad)?;
    let license = &manifest["license"];
    let mut out = Vec::new();
    for (kind, files) in [
        ("selected-file", &manifest["files"]),
        ("license", &license["files"]),
        ("notice", &license["notices"]),
    ] {
        for item in files.as_array().into_iter().flatten() {
            out.push(OriginalUse {
                kind,
                path_or_field: item["path"].as_str().expect("validated path").into(),
                sha256: &item["sha256"],
            });
        }
    }
    let package = &license["manifest"];
    if !package.is_null() {
        out.push(OriginalUse {
            kind: "license-manifest",
            path_or_field: package["path"].as_str().expect("validated path").into(),
            sha256: &package["sha256"],
        });
    }
    let document = &manifest["document"];
    if !document.is_null() {
        for (kind, path, digest) in [
            ("document-body", "document.sha256", "sha256"),
            ("document-text", "document.text_sha256", "text_sha256"),
        ] {
            out.push(OriginalUse {
                kind,
                path_or_field: path.into(),
                sha256: &document[digest],
            });
        }
    }
    let notes = &manifest["observed"]["release"]["notes"]["sha256"];
    if !falsy(notes) {
        out.push(OriginalUse {
            kind: "release-notes",
            path_or_field: "observed.release.notes".into(),
            sha256: notes,
        });
    }
    if let Some(selection) = selection.filter(|value| !value.is_null()) {
        let selection = selection
            .as_object()
            .ok_or_else(|| bad("selection is not an object"))?;
        if let Some(originals) = selection.get("originals") {
            if !originals.is_object() {
                return Err(bad("selection.originals is not an object"));
            }
            for (kind, key) in [
                ("release-advertisement", "advertisements"),
                ("release-metadata", "metadata"),
            ] {
                if falsy(&originals[key]) {
                    continue;
                }
                let entries = originals[key]
                    .as_array()
                    .filter(|entries| entries.len() <= selection::REQUEST_LIMIT)
                    .ok_or_else(|| bad("selection originals exceed their count quota"))?;
                for (index, item) in entries.iter().enumerate() {
                    let chunks = item["chunks"]
                        .as_array()
                        .filter(|chunks| chunks.len() <= 2)
                        .ok_or_else(|| bad("selection originals have invalid chunk membership"))?;
                    for (chunk, sha256) in chunks.iter().enumerate() {
                        out.push(OriginalUse {
                            kind,
                            path_or_field: format!("selection.{kind}.{index}.{chunk}").into(),
                            sha256,
                        });
                    }
                }
            }
        }
    }
    Ok(out)
}

fn digest(data: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(data))
}

fn record_digest(value: &Value) -> String {
    digest(record_bytes(value).as_bytes())
}

pub fn envelope_id(envelope: &Value) -> String {
    digest(canonical(envelope).as_bytes())
}

pub struct BuildInput<'a> {
    pub source_id: &'a str,
    pub spec: &'a Value,
    pub snapshot: &'a str,
    pub manifest: &'a Value,
    pub registration: Option<&'a str>,
    pub observation: Option<&'a Value>,
    pub release_observation: Option<&'a Value>,
    pub selection: Option<&'a Value>,
}

pub fn build(
    input: BuildInput<'_>,
    mut read: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Result<Value, PortableError> {
    let BuildInput {
        source_id,
        spec,
        snapshot,
        manifest,
        registration,
        observation,
        release_observation,
        selection,
    } = input;
    if record_digest(manifest) != snapshot {
        return Err(bad(format!(
            "snapshot {snapshot} does not match its manifest bytes"
        )));
    }
    let mut seen = BTreeSet::new();
    let mut blobs = Vec::new();
    for OriginalUse {
        kind,
        path_or_field,
        sha256,
    } in uses(manifest, selection)?
    {
        let sha =
            bare_sha(sha256).ok_or_else(|| bad(format!("{path_or_field} names no sha256")))?;
        if !seen.insert(sha) {
            continue;
        }
        let data = read(sha).filter(|data| sha256_hex(data) == sha).ok_or_else(|| {
            PortableError::Missing(format!(
                "the original {path_or_field} ({}) of snapshot {snapshot} is not stored in this clone; check the source again before building portable evidence",
                &sha[..12],
            ))
        })?;
        blobs.push(json!({
            "id": format!("sha256:{sha}"), "kind": kind, "path_or_field": path_or_field,
            "encoding": "base64", "bytes": data.len(), "sha256": sha, "data": STANDARD.encode(data),
        }));
    }
    let mut source: Map<_, _> = SPEC_KEYS
        .iter()
        .map(|key| ((*key).into(), spec[*key].clone()))
        .collect();
    let spec_digest = envelope_id(&Value::Object(source.clone()));
    source.insert("id".into(), json!(source_id));
    let stored = |value: Option<&Value>| value.filter(|v| !v.is_null()).map(record_digest);
    Ok(json!({
        "version": 1, "kind": KIND, "source": source, "spec_digest": spec_digest,
        "snapshot": {"digest": snapshot, "manifest": manifest},
        "provenance": {
            "claim": "local-observation", "registration": registration,
            "observation": observation, "observation_digest": stored(observation),
            "release_observation": release_observation, "release_observation_digest": stored(release_observation),
            "selection": selection, "selection_digest": stored(selection),
        },
        "blobs": blobs,
    }))
}

#[derive(Debug)]
#[non_exhaustive]
pub struct Evidence {
    pub ident: String,
    pub source_id: String,
    pub spec: Value,
    pub spec_digest: String,
    pub snapshot: String,
    pub manifest: Value,
    pub provenance: Provenance,
    pub blobs: BTreeMap<String, Original>,
}

#[derive(Debug)]
pub struct Provenance {
    pub registration: Value,
    pub observation: Option<Value>,
    pub release_observation: Option<Value>,
    pub selection: Option<Value>,
}

#[derive(Debug)]
pub struct Original {
    pub kind: &'static str,
    pub path_or_field: String,
    pub data: Vec<u8>,
}

impl Evidence {
    pub fn read(&self, sha: &str) -> Option<&[u8]> {
        self.blobs.get(sha).map(|blob| blob.data.as_slice())
    }

    pub fn times(&self) -> Option<Value> {
        let observation = self.provenance.observation.as_ref()?;
        Some(Value::Object(
            [
                "attempted_at",
                "observed_at",
                "outcome",
                "confirmed_at",
                "verified_at",
            ]
            .into_iter()
            .map(|key| (key.into(), observation[key].clone()))
            .collect(),
        ))
    }
}

pub fn verify(envelope: &Value) -> Result<Evidence, PortableError> {
    if !exact(
        envelope,
        &[
            "version",
            "kind",
            "source",
            "spec_digest",
            "snapshot",
            "provenance",
            "blobs",
        ],
    ) || !version_one(&envelope["version"])
        || envelope["kind"] != KIND
    {
        return Err(bad("not a version-1 portable evidence envelope"));
    }
    let source = envelope["source"]
        .as_object()
        .filter(|source| {
            source.len() == SPEC_KEYS.len() + 1
                && SPEC_KEYS.iter().all(|key| source.contains_key(*key))
        })
        .ok_or_else(|| bad("the source spec is not complete"))?;
    let source_id = source
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("the source spec is not complete"))?;
    let spec = Value::Object(
        SPEC_KEYS
            .iter()
            .map(|key| ((*key).into(), source[*key].clone()))
            .collect(),
    );
    let spec_digest = envelope_id(&spec);
    if envelope["spec_digest"] != spec_digest {
        return Err(bad("the spec digest does not match the spec"));
    }
    let snapshot = &envelope["snapshot"];
    let manifest = &snapshot["manifest"];
    let snapshot_id = snapshot["digest"]
        .as_str()
        .filter(|value| {
            hex_digest(value).is_some()
                && manifest.is_object()
                && exact(snapshot, &["digest", "manifest"])
        })
        .ok_or_else(|| bad("the snapshot is malformed"))?;
    if record_digest(manifest) != snapshot_id {
        return Err(bad("the snapshot digest does not match the manifest"));
    }
    if manifest["kind"] != "oah-source-snapshot"
        || !version_one(&manifest["version"])
        || manifest["spec"] != spec
        || manifest["spec_digest"] != spec_digest
    {
        return Err(bad("the manifest belongs to another spec"));
    }
    let provenance = &envelope["provenance"];
    if !exact(
        provenance,
        &[
            "claim",
            "registration",
            "observation",
            "observation_digest",
            "release_observation",
            "release_observation_digest",
            "selection",
            "selection_digest",
        ],
    ) || provenance["claim"] != "local-observation"
    {
        return Err(bad("the provenance is malformed"));
    }
    let proof = &provenance["selection"];
    let originals = uses(manifest, Some(proof))?;
    let observation = &provenance["observation"];
    if !observation.is_null() {
        validate_observation(observation)
            .map_err(|_| bad("the observation record is malformed"))?;
        if provenance["observation_digest"] != record_digest(observation)
            || observation["snapshot"] != snapshot_id
            || observation["source"]["spec_digest"] != spec_digest
        {
            return Err(bad("the observation does not belong to this snapshot"));
        }
    } else if !provenance["observation_digest"].is_null() {
        return Err(bad("an observation digest without its record"));
    }
    let release = &manifest["observed"]["release"];
    let release_record = &provenance["release_observation"];
    if !release.is_null() {
        if release_record["kind"] != "oah-release-observation"
            || provenance["release_observation_digest"] != record_digest(release_record)
            || provenance["release_observation_digest"] != release["release_observation"]
            || release_record["metadata_digest"] != release["metadata_digest"]
            || release_record["release_id"] != release["id"]
            || release_record["tag"] != release["tag"]
            || release_record["notes"] != release["notes"]
        {
            return Err(bad(
                "the release observation does not match the snapshot's release",
            ));
        }
        if !proof.is_object()
            || release["selection"] != record_digest(proof)
            || provenance["selection_digest"] != release["selection"]
        {
            return Err(bad("the release selection does not match the snapshot"));
        }
    } else if !release_record.is_null() || !provenance["release_observation_digest"].is_null() {
        return Err(bad(
            "a release observation for a snapshot without a release",
        ));
    } else if !proof.is_null() || !provenance["selection_digest"].is_null() {
        return Err(bad("a selection for a snapshot without a release"));
    }
    let blobs = verify_blobs(&envelope["blobs"], originals)?;
    verify_originals(manifest, &spec, &blobs)?;
    if !release.is_null() {
        selection::verify(proof, &spec, release, release_record, &blobs)
            .map_err(|error| bad(format!("the release selection cannot be verified: {error}")))?;
    }
    let present = |value: &Value| (!value.is_null()).then(|| value.clone());
    Ok(Evidence {
        ident: envelope_id(envelope),
        source_id: source_id.into(),
        spec,
        spec_digest,
        snapshot: snapshot_id.into(),
        manifest: manifest.clone(),
        provenance: Provenance {
            registration: provenance["registration"].clone(),
            observation: present(observation),
            release_observation: present(release_record),
            selection: present(proof),
        },
        blobs,
    })
}

fn bare_sha(value: &Value) -> Option<&str> {
    value.as_str().filter(|sha| hex(sha, 64))
}

fn verify_blobs(
    raw: &Value,
    uses: Vec<OriginalUse<'_>>,
) -> Result<BTreeMap<String, Original>, PortableError> {
    let raw = raw
        .as_array()
        .filter(|items| items.len() <= MAX_BLOBS)
        .ok_or_else(|| bad("blobs is not a list"))?;
    let mut membership = BTreeMap::new();
    for item in uses {
        let sha =
            bare_sha(item.sha256).ok_or_else(|| bad("a required original has no valid digest"))?;
        membership
            .entry(sha)
            .or_insert((item.kind, item.path_or_field));
    }
    let mut blobs = BTreeMap::new();
    let mut total = 0;
    for (index, item) in raw.iter().enumerate() {
        let malformed = || bad(format!("blob {index} is malformed"));
        let sha = bare_sha(&item["sha256"]).ok_or_else(malformed)?;
        let (kind, path) = membership.get(sha).ok_or_else(malformed)?;
        let bytes = item["bytes"]
            .as_u64()
            .filter(|n| *n <= selection::RESPONSE_LIMIT as u64)
            .ok_or_else(malformed)? as usize;
        let encoded = item["data"]
            .as_str()
            .filter(|data| data.chars().count() <= bytes.div_ceil(3) * 4)
            .ok_or_else(malformed)?;
        if !exact(
            item,
            &[
                "id",
                "kind",
                "path_or_field",
                "encoding",
                "bytes",
                "sha256",
                "data",
            ],
        ) || item["encoding"] != "base64"
            || item["id"] != format!("sha256:{sha}")
            || item["kind"] != *kind
            || item["path_or_field"] != path.as_ref()
        {
            return Err(malformed());
        }
        total += bytes;
        if total > MAX_TOTAL_BYTES {
            return Err(bad("portable originals exceed their aggregate byte quota"));
        }
        let data = strict_base64(encoded, index)?;
        if data.len() != bytes || sha256_hex(&data) != sha {
            return Err(bad(format!(
                "blob {index} ({path}) does not match its size or sha256"
            )));
        }
        if blobs
            .insert(
                sha.into(),
                Original {
                    kind,
                    path_or_field: path.to_string(),
                    data,
                },
            )
            .is_some()
        {
            return Err(bad(format!("blob {index} repeats an original")));
        }
    }
    let missing: Vec<_> = membership
        .keys()
        .filter(|sha| !blobs.contains_key(**sha))
        .map(|sha| &sha[..12])
        .collect();
    if !missing.is_empty() {
        return Err(bad(format!(
            "the originals {} are missing",
            missing.join(", ")
        )));
    }
    Ok(blobs)
}

fn strict_base64(encoded: &str, index: usize) -> Result<Vec<u8>, PortableError> {
    let data = BASE64
        .decode(encoded)
        .map_err(|_| bad(format!("blob {index} data is not strict base64")))?;
    if STANDARD.encode(&data) != encoded {
        return Err(bad(format!("blob {index} data is not canonical base64")));
    }
    Ok(data)
}

fn verify_originals(
    manifest: &Value,
    spec: &Value,
    blobs: &BTreeMap<String, Original>,
) -> Result<(), PortableError> {
    let files = manifest["files"].as_array().expect("validated file roster");
    if files.len() > limits::FILE_COUNT_LIMIT {
        return Err(bad("selected originals exceed their file-count quota"));
    }
    let license = &manifest["license"];
    let package = &license["manifest"];
    if !package.is_null() && package["path"] != spec["manifest_path"] {
        return Err(bad("the package manifest is not the registered manifest"));
    }
    if package.is_null() && !license["declared"].is_null() {
        return Err(bad("a declared license has no original package manifest"));
    }
    let items = |key: &str| license[key].as_array().map_or(&[][..], Vec::as_slice);
    let mut selected_total = 0;
    for (index, (entries, limit)) in [
        (files.as_slice(), limits::FILE_LIMIT),
        (items("files"), license::FILE_LIMIT),
        (items("notices"), license::FILE_LIMIT),
        (
            if package.is_null() {
                &[]
            } else {
                std::slice::from_ref(package)
            },
            license::MANIFEST_LIMIT,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        if entries.len() > license::TREE_LIMIT {
            return Err(bad("license originals exceed their count quota"));
        }
        let mut paths = BTreeSet::new();
        let mut total = 0;
        for item in entries {
            let path = item["path"].as_str().expect("validated path");
            if !paths.insert(path) {
                return Err(bad("original file membership is malformed or duplicated"));
            }
            let size = item["size"]
                .as_u64()
                .filter(|size| {
                    *size <= limit
                        && item["sha256"]
                            .as_str()
                            .and_then(|sha| blobs.get(sha))
                            .is_some_and(|blob| blob.data.len() as u64 == *size)
                })
                .ok_or_else(|| {
                    bad("an original file differs from its size or exceeds its source quota")
                })?;
            total += size;
        }
        if index == 0 {
            selected_total = total;
        }
    }
    if selected_total > limits::SNAPSHOT_LIMIT {
        return Err(bad(
            "selected originals exceed their aggregate source quota",
        ));
    }
    if !package.is_null() {
        let data = &blobs[package["sha256"].as_str().expect("validated digest")].data;
        let (declared, problem) = license::declared_from_manifest(
            package["path"].as_str().expect("validated path"),
            data,
        );
        if json!(declared) != license["declared"]
            || problem.is_some_and(|p| {
                !license["problems"]
                    .as_array()
                    .expect("validated license problems")
                    .contains(&json!(p))
            })
        {
            return Err(bad(
                "the license declaration differs from the original package manifest",
            ));
        }
    }
    if manifest["observed"]["release"]["notes"]["sha256"]
        .as_str()
        .and_then(|sha| blobs.get(sha))
        .is_some_and(|blob| blob.data.len() > NOTES_LIMIT)
    {
        return Err(bad("release notes exceed their source quota"));
    }
    Ok(())
}

pub fn payload_bytes(envelope: &Value) -> usize {
    envelope["blobs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["data"].as_str())
        .map(|data| data.chars().count())
        .sum()
}
