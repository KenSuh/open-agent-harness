mod files;

use serde_json::{Value, json};

use crate::Coded;
use crate::lease_document::LeaseWriteError;
use crate::review::json::{canonical, sha256_hex};
use files::{Files, Kind, add, data_listing};

use super::materials::{BUNDLE_LIMIT, ENTRY_LIMIT, PART_LIMIT, Screened};
use super::{
    LIMIT,
    block::{Required, Section, assemble, included, receiving},
    digest, refused, string,
};

pub(super) enum Failure {
    Privacy(LeaseWriteError),
    Unavailable(Option<String>),
}

struct Preview<'a> {
    files: Files<'a>,
    sections: Vec<Section>,
    parts: Vec<Value>,
    included: Vec<Value>,
    omitted: Vec<Value>,
    problems: Vec<String>,
}

pub(super) fn preview(
    task: &str,
    header: &str,
    required: &[Required<'_>],
    record: &mut Value,
) -> Result<String, Failure> {
    let preview = collect(task, required)?;
    if preview.omitted.is_empty() {
        return Err(Failure::Unavailable(None));
    }
    let identity = json!({"version": 1, "task_identity": record["task"]["task_identity"],
        "task_basis_digest": record["task"]["basis"], "run": "preview", "root": "holder-worktree",
        "engine": "claude", "operation": "work", "profile": "claude-2.1.318-darwin-arm64-native-v1"});
    let entries: Vec<_> = preview.files.iter().map(|(id, file)| {
        json!({"id": id, "kind": file.kind.name(), "roles": file.roles, "bytes": file.bytes.len(),
            "sha256": format!("sha256:{id}"), "verified_relative_file": id, "read_method": "file",
            "chunk_limit": 32_768, "access": "required-access", "read_obligation": file.kind.obligation(), "required_slices": []})
    }).collect();
    let manifest = format!(
        "{}\n",
        canonical(&json!({"version": 1, "target_identity": identity, "files": entries}))
    );
    let manifest_id = sha256_hex(manifest.as_bytes());
    if preview.files.contains_key(&manifest_id) {
        return Err(unavailable(
            task,
            "its read manifest's sha256 equals a payload's",
        ));
    }
    let count = preview.files.len();
    if count > ENTRY_LIMIT {
        return Err(Failure::Unavailable(Some(format!(
            "task {task}: the reference bundle needs {count} files, more than {ENTRY_LIMIT}; split the design's evidence into fewer originals. Nothing was launched"
        ))));
    }
    let bytes = manifest.len()
        + preview
            .files
            .values()
            .map(|file| file.bytes.len())
            .sum::<usize>();
    if bytes > BUNDLE_LIMIT {
        return Err(Failure::Unavailable(Some(format!(
            "task {task}: the reference bundle is {bytes} bytes, over {BUNDLE_LIMIT}; split the design's evidence across designs. Nothing was launched"
        ))));
    }
    let header = format!(
        "{header}- Transport: every semantic field is below; the verified public originals it names are files in .oah-design-data/{manifest_id}/ (read plan {manifest_id}), listed under Design data at the end\n"
    );
    let data = data_listing(&preview.files);
    let text =
        assemble(&header, preview.sections.into_iter(), Some(&data)).map_err(Failure::Privacy)?;
    let size = text.len();
    if size > LIMIT {
        let listed = preview
            .included
            .iter()
            .map(|part| {
                format!(
                    "{} r{} {} {} {} bytes",
                    string(part, "role"),
                    part["revision"],
                    string(part, "part"),
                    string(part, "mode"),
                    part["bytes"]
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        return Err(Failure::Unavailable(Some(format!(
            "task {task}: even with its originals by reference, the design context needs {size} bytes, over the {LIMIT}-byte brief budget ({listed}). Split the design: keep what this task needs in fewer, shorter parts (oah design new), accept it, then carry or rebind the task. Nothing was launched"
        ))));
    }
    let hash = digest(text.as_bytes());
    let receiving = receiving(
        preview
            .files
            .values()
            .filter(|file| file.kind == Kind::PortableOriginal)
            .count(),
    );
    let manifest_digest = format!("sha256:{manifest_id}");
    record["transport"] = json!({
        "version": 1, "selection": "materials-originals-reference-v1", "task_identity": record["task"]["task_identity"],
        "task_basis_digest": record["task"]["basis"], "view": {"accepted": record["accepted"], "working": record["working"],
            "authority_observation": {"source": record["source"], "freshness": record["freshness"], "page_state": record["page_state"]}},
        "delivered": false, "whole_parts_inline": false, "block": "design-context-v1", "block_bytes": size, "block_sha256": hash,
        "parts": preview.parts, "read_plan": {"version": 1, "target_identity": identity, "bundle_identity": manifest_digest,
            "files": entries, "manifest_sha256": manifest_digest}, "omitted_inline": preview.omitted, "receiving": receiving,
        "limits": {"inline_bytes": LIMIT, "bundle_bytes": BUNDLE_LIMIT, "entries": ENTRY_LIMIT}, "bundle_bytes": bytes, "problems": preview.problems,
    });
    record["included"] = json!(preview.included);
    record["omitted"] = json!(preview.omitted);
    record["block_bytes"] = json!(size);
    record["block_sha256"] = json!(hash);
    record["inline_complete"] = json!(true);
    record["receiving"] = receiving;
    Ok(text)
}

fn collect<'a>(task: &str, required: &'a [Required<'_>]) -> Result<Preview<'a>, Failure> {
    let mut preview = Preview {
        files: Files::new(),
        sections: Vec::new(),
        parts: Vec::new(),
        included: Vec::new(),
        omitted: Vec::new(),
        problems: Vec::new(),
    };
    let collision = || unavailable(task, "two different payloads share one sha256");
    for item in required {
        let part = &item.part;
        let size = part.text.len();
        if size >= PART_LIMIT {
            return Err(unavailable(
                task,
                &format!(
                    "part {} of r{} is {size} bytes, not under {PART_LIMIT}",
                    part.name, part.revision
                ),
            ));
        }
        let material = match &item.screened {
            Screened::Materials(material)
                if material
                    .originals
                    .iter()
                    .any(|original| original.projectable) =>
            {
                Some(material)
            }
            Screened::Unrecognized(problem) => {
                preview
                    .problems
                    .push(format!("{part}: {problem}; it is sent whole"));
                None
            }
            Screened::Materials(_) | Screened::Plain => None,
        };
        let (section, mode, semantic, saved) = if let Some(material) = material {
            for original in material
                .originals
                .iter()
                .filter(|original| original.projectable)
            {
                if let Some(codec) = original.codec_problem() {
                    return Err(unavailable(
                        task,
                        &format!(
                            "original {} of {part} cannot be read losslessly by the pinned Read tool: {codec}",
                            original.sha
                        ),
                    ));
                }
                let mut role = part.identity();
                role["evidence"] = json!(original.evidence_id);
                role["blob"] = json!(original.sha);
                role["blob_kind"] = json!(original.kind);
                add(
                    &mut preview.files,
                    &original.text,
                    role,
                    Kind::PortableOriginal,
                )
                .ok_or_else(collision)?;
                preview.omitted.push(json!({"ref": {"revision": part.revision, "digest": part.digest}, "part": part.name,
                    "blob_id": original.sha, "bytes": original.text.len(), "sha256": format!("sha256:{}", original.sha),
                    "reason": "portable-original-encoding"}));
            }
            let (text, inspection) = material.projection(&part.text);
            let section = part.section(&text, &inspection, true);
            let saved = add(
                &mut preview.files,
                &part.text,
                part.identity(),
                Kind::SavedPart,
            )
            .ok_or_else(collision)?;
            (section, "materials-projection", text.into(), Some(saved))
        } else {
            (
                item.whole(),
                "whole-inline",
                std::borrow::Cow::Borrowed(part.text.as_str()),
                None,
            )
        };
        preview.sections.push(section);
        preview
            .included
            .push(included(part, semantic.len(), Some(mode)));
        preview.parts.push(json!({"roles": [part.role], "ref": {"revision": part.revision, "digest": part.digest}, "part": part.name,
            "original_bytes": size, "original_sha256": digest(part.text.as_bytes()), "mode": mode,
            "semantic_sha256": digest(semantic.as_bytes()), "original_part_file": saved}));
    }
    Ok(preview)
}

fn unavailable(task: &str, why: &str) -> Failure {
    Failure::Unavailable(Some(refused(task, why.to_owned()).message()))
}
