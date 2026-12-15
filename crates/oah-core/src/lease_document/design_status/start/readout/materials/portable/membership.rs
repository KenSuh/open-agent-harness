use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::super::{BUNDLE_LIMIT, Decoded, ENTRY_LIMIT, Original};
use super::{Proof, exact, hex, require, sha256_hex};

struct Member {
    kind: &'static str,
    location: String,
    size: Option<usize>,
}

type Roster<'a> = BTreeMap<&'a str, Vec<Member>>;

fn member<'a>(
    roster: &mut Roster<'a>,
    kind: &'static str,
    location: &str,
    hash: &'a Value,
    size: &Value,
) -> Proof<()> {
    let malformed = "malformed manifest membership";
    let hash = hash
        .as_str()
        .filter(|hash| hex(hash, 64))
        .ok_or(malformed)?;
    require(!location.is_empty(), malformed)?;
    let size = if size.is_null() {
        None
    } else {
        Some(
            size.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or(malformed)?,
        )
    };
    roster.entry(hash).or_default().push(Member {
        kind,
        location: location.into(),
        size,
    });
    Ok(())
}

pub(super) fn rows(value: &Value) -> Proof<&[Value]> {
    if value.is_null() {
        Ok(&[])
    } else {
        value
            .as_array()
            .map(Vec::as_slice)
            .ok_or("malformed manifest membership")
    }
}

fn uses<'a>(manifest: &'a Value, selections: Option<&'a Value>) -> Proof<Roster<'a>> {
    let mut roster = BTreeMap::new();
    require(
        [
            &manifest["license"],
            &manifest["document"],
            &manifest["observed"]["release"]["notes"],
        ]
        .iter()
        .all(|value| value.is_null() || value.is_object()),
        "malformed manifest membership",
    )?;
    for (kind, files) in [
        ("selected-file", &manifest["files"]),
        ("license", &manifest["license"]["files"]),
        ("notice", &manifest["license"]["notices"]),
    ] {
        for file in rows(files)? {
            let path = file["path"]
                .as_str()
                .ok_or("malformed manifest membership")?;
            member(&mut roster, kind, path, &file["sha256"], &file["size"])?;
        }
    }
    let document = &manifest["document"];
    if !document.is_null() && !document.as_object().is_some_and(serde_json::Map::is_empty) {
        member(
            &mut roster,
            "document-body",
            "document.sha256",
            &document["sha256"],
            &document["bytes"],
        )?;
        member(
            &mut roster,
            "document-text",
            "document.text_sha256",
            &document["text_sha256"],
            &document["text_bytes"],
        )?;
    }
    let notes = &manifest["observed"]["release"]["notes"];
    if !notes["sha256"].is_null() && notes["sha256"] != "" {
        member(
            &mut roster,
            "release-notes",
            "observed.release.notes",
            &notes["sha256"],
            &notes["bytes"],
        )?;
    }
    if let Some(selections) = selections {
        require(
            exact(selections, &["advertisements", "metadata"]),
            "missing selected release originals",
        )?;
        for (field, kind) in [
            ("advertisements", "release-advertisement"),
            ("metadata", "release-metadata"),
        ] {
            let items = selections[field]
                .as_array()
                .filter(|items| items.len() <= ENTRY_LIMIT)
                .ok_or("invalid selected release original roster")?;
            for (index, row) in items.iter().enumerate() {
                let chunks = row["chunks"]
                    .as_array()
                    .filter(|items| (1..=ENTRY_LIMIT).contains(&items.len()))
                    .ok_or("missing selected release original chunks")?;
                for (ordinal, hash) in chunks.iter().enumerate() {
                    member(
                        &mut roster,
                        kind,
                        &format!("selection.{kind}.{index}.{ordinal}"),
                        hash,
                        &Value::Null,
                    )?;
                }
            }
        }
    }
    require(
        roster.len() <= ENTRY_LIMIT,
        "too many portable original members",
    )?;
    Ok(roster)
}

pub(super) fn originals(
    evidence: &Value,
    selection: &Value,
    decoded: Vec<Decoded>,
    (id, index, qualified): (&str, usize, bool),
) -> Proof<Vec<Original>> {
    let selections = (!selection.is_null()).then(|| &selection["originals"]);
    let roster = uses(&evidence["snapshot"]["manifest"], selections)?;
    let blobs = evidence["blobs"]
        .as_array()
        .filter(|blobs| blobs.len() <= ENTRY_LIMIT)
        .ok_or("invalid portable blob roster")?;
    let mut originals = Vec::with_capacity(blobs.len());
    let mut seen = BTreeSet::new();
    let mut total = 0;
    for (blob_index, (blob, Decoded { text, canonical })) in blobs.iter().zip(decoded).enumerate() {
        let malformed = "malformed original blob";
        let hash = blob["sha256"]
            .as_str()
            .filter(|hash| hex(hash, 64))
            .ok_or(malformed)?;
        let size = blob["bytes"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n <= BUNDLE_LIMIT)
            .ok_or(malformed)?;
        require(
            exact(
                blob,
                &[
                    "id",
                    "kind",
                    "path_or_field",
                    "encoding",
                    "bytes",
                    "sha256",
                    "data",
                ],
            ) && blob["encoding"] == "base64"
                && blob["id"] == format!("sha256:{hash}")
                && blob["data"].is_string(),
            malformed,
        )?;
        let uses = roster
            .get(hash)
            .filter(|_| seen.insert(hash))
            .ok_or("duplicate or unlisted original")?;
        let first = uses.first().ok_or("duplicate or unlisted original")?;
        require(
            blob["kind"] == first.kind && blob["path_or_field"] == first.location,
            "original path or role membership mismatch",
        )?;
        total += text.len();
        require(
            total <= BUNDLE_LIMIT
                && text.len() == size
                && sha256_hex(text.as_bytes()) == hash
                && canonical
                && uses
                    .iter()
                    .all(|entry| entry.size.is_none_or(|n| n == size)),
            "original byte count, digest or manifest size mismatch",
        )?;
        originals.push(Original {
            evidence_id: id.trim_start_matches("sha256:").into(),
            sha: hash.into(),
            kind: first.kind,
            text,
            projectable: qualified,
            evidence: index,
            blob: blob_index,
        });
    }
    require(
        seen.len() == roster.len(),
        "missing original manifest members",
    )?;
    if let Some(selections) = selections {
        super::selection::verify(selection, selections, &originals)?;
    }
    Ok(originals)
}
