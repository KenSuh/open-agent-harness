use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use super::binding::{
    BindingStore, Freshness, declared_ledgers, lease_gates, ledger_key, project_freshness,
    safe_directory, state_dir, storage, with_task_lease,
};
use super::check::Check;
use super::inputs;
use super::ledger::{Ledger, parse_ledger, sha256_text};
use super::status::{Verdict, structural_status, with_unlazy};
use super::tools::ToolError;
use crate::fsx::{self, Fingerprint};
use crate::lease_document::gate_design_keys;
use crate::paths::ProjectKind;

pub enum Summary {
    NoLedger,
    Written(PathBuf),
}

pub(super) const HEADER: &str = "# oah gates summary v1\nverified: unlazy\n";

pub(super) fn path(root: &Path, task: &str) -> PathBuf {
    super::default_ledger(root, task).with_file_name("GATES.summary.md")
}

pub(super) fn write(check: &Check<'_>) -> Result<Summary, ToolError> {
    let root = &check.project.root;
    let state = state_dir(check.project);
    let task = check.task;
    let ProjectKind::Git { common_dir } = &check.project.kind else {
        unreachable!("validated Git project");
    };
    let (declared, mut excludes, design_keys) = with_task_lease(state, task, |doc, lease| {
        let active = lease.filter(|lease| !lease.stale);
        Ok((
            active.map(lease_gates).transpose()?.unwrap_or_default(),
            declared_ledgers(root, lease)?
                .into_iter()
                .collect::<BTreeSet<_>>(),
            gate_design_keys(check.env, common_dir, root, state, doc, task, lease),
        ))
    })?;
    let fallback = super::default_ledger(root, task);
    let paths: Vec<_> = if declared.is_empty() {
        if !fallback.is_file() {
            return Ok(Summary::NoLedger);
        }
        vec![fallback.clone()]
    } else {
        let missing: Vec<_> = declared
            .iter()
            .filter(|path| !root.join(path).is_file())
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(ToolError::new(
                "OAH_GATES_MISSING",
                format!(
                    "declared ledger {} does not exist; create it (oah gates new {task}) or renew the lease with the right --gates",
                    missing.join(", ")
                ),
            ));
        }
        declared.iter().map(|name| root.join(name)).collect()
    };
    let many = paths.len() > 1;
    let mut invalid = Vec::new();
    let mut unmet = Vec::new();
    let mut ledgers = Vec::new();
    for path in &paths {
        let key = ledger_key(root, path)?;
        excludes.insert(key.clone());
        let raw = fs::read(path).map_err(storage)?;
        let ledger = parse_ledger(path);
        let structural = structural_status(&ledger);
        let status = if structural.verdict == Verdict::Invalid {
            structural
        } else {
            let result = check.unlazy.status(check.env, root, path)?;
            with_unlazy(structural, &result)
        };
        if status.verdict == Verdict::Invalid {
            invalid.push(format!("{key}: {}", status.detail));
            continue;
        }
        for id in &status.unmet {
            unmet.push(label(&key, id, many));
        }
        ledgers.push((path, key, raw, ledger));
    }
    if !invalid.is_empty() {
        return Err(ToolError::new(
            "OAH_GATES_INVALID",
            format!(
                "{}. Fix the ledger and run oah gates lint {task}",
                invalid.join("; ")
            ),
        ));
    }
    if !unmet.is_empty() {
        return Err(ToolError::new(
            "OAH_GATES_UNMET",
            format!(
                "gates not met: {}. To finish, run oah gates check {task} (inspect the CHECK commands; add --approve to run them), then run oah finish again. If a gate is genuinely impossible, write ABANDON: <id> <reason> in the ledger",
                unmet.join(", ")
            ),
        ));
    }
    let manifest = inputs::collect(root, check.env, &excludes, check.env_names, check.unlazy)?;
    let bindings = BindingStore::new(state, task).load(false)?;
    let mut stale = Vec::new();
    for (_, key, _, ledger) in &ledgers {
        for (id, freshness) in project_freshness(
            ledger,
            &manifest,
            bindings.entries(key),
            design_keys.as_ref(),
        ) {
            if matches!(freshness, Freshness::Stale | Freshness::Missing) {
                stale.push(format!("{} ({})", label(key, id, many), freshness.as_str()));
            }
        }
    }
    if !stale.is_empty() {
        return Err(ToolError::new(
            "OAH_GATES_STALE",
            format!(
                "evidence does not match the current files for {}. Run oah gates check {task}, then oah finish again",
                stale.join(", ")
            ),
        ));
    }
    let mut text = String::from(HEADER);
    for (path, key, raw, ledger) in &ledgers {
        if fs::read(path).map_err(storage)? != *raw {
            return Err(inputs::uncovered(
                "a declared gate ledger changed while assessing the summary; run oah gates check again",
            ));
        }
        render_ledger(&mut text, raw, ledger, bindings.entries(key))?;
    }
    let path = path(root, task);
    let folder = path.parent().expect("task directory");
    for directory in folder.ancestors().take(3) {
        safe_directory(directory)?;
    }
    fs::create_dir_all(folder).map_err(storage)?;
    fsx::write_atomic(&path, text.as_bytes()).map_err(storage)?;
    Ok(Summary::Written(
        path.strip_prefix(root)
            .expect("summary under root")
            .to_owned(),
    ))
}

pub(super) fn label(key: &str, id: &str, many: bool) -> String {
    if many {
        format!("{key}:{id}")
    } else {
        id.to_owned()
    }
}

pub(super) fn render_ledger(
    text: &mut String,
    raw: &[u8],
    ledger: &Ledger,
    bindings: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), ToolError> {
    writeln!(text, "ledger: {}", Fingerprint::of(raw).to_hex()).expect("write to String");
    let reject = |reason: &str| ToolError::new("OAH_SUMMARY_FIELD_REJECTED", reason);
    for gate in &ledger.gates {
        if !gate.id.strip_prefix('G').is_some_and(|number| {
            (1..=4).contains(&number.len())
                && !number.starts_with('0')
                && number.bytes().all(|byte| byte.is_ascii_digit())
        }) {
            return Err(reject(
                "a gate id is not of the form G<n>; rename the gates in the ledger to G1, G2, ... (the summary exports only validated ids)",
            ));
        }
        let abandoned = ledger.abandoned.contains_key(&gate.id);
        let binding = bindings.get(&gate.id).filter(|_| !abandoned);
        let kind = binding.map_or(Some("none"), |value| value["kind"].as_str());
        let kind = kind
            .filter(|kind| matches!(*kind, "run" | "attest" | "carry" | "none"))
            .ok_or_else(|| {
                reject(&format!(
                    "gate {} has a binding outside run, attest, carry, none",
                    gate.id
                ))
            })?;
        let inputs = match binding
            .and_then(|value| value.get("inputs"))
            .filter(|value| !value.is_null())
        {
            None => "none",
            Some(value) => value
                .as_str()
                .filter(|digest| {
                    digest.len() == 64
                        && digest
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                })
                .ok_or_else(|| reject("field inputs is not a sha256 digest"))?,
        };
        let optional_hash = |part: Option<&str>| {
            part.filter(|text| !text.is_empty())
                .map_or_else(|| "none".to_owned(), sha256_text)
        };
        let state = if abandoned { "abandoned" } else { "met" };
        writeln!(
            text,
            "{} {state} binding={kind} title={} check={} expect={} evidence={} inputs={inputs}",
            gate.id,
            sha256_text(&gate.title),
            optional_hash(gate.check.as_deref()),
            optional_hash(gate.expect.as_deref()),
            sha256_text(gate.evidence.as_deref().unwrap_or_default())
        )
        .expect("write to String");
    }
    Ok(())
}
