use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use super::inputs::{self, Manifest, digest_json, uncovered};
use super::ledger::{Gate, GateState, Ledger, gate_state, sha256_text};
use super::tools::{ToolError, Unlazy};
use crate::dto::rfc3339_utc;
use crate::fsx::{self, Fingerprint, FsxErrorKind};
use crate::lease_document::{
    LeaseDocumentV1, LeaseStatusEntry, LeaseStatusSnapshotError, gate_design_keys,
    with_lease_status_entries,
};
use crate::paths::{Env, Project, ProjectKind};

mod history;
pub use history::{read_task_gate_history, restore_task_gate_history};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Freshness {
    Fresh,
    Stale,
    Missing,
    Abandoned,
}

impl Freshness {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::Missing => "missing",
            Self::Abandoned => "abandoned",
        }
    }
}

pub fn freshness<'a>(
    env: &Env,
    project: &Project,
    task: &str,
    ledger_path: &Path,
    ledger: &'a Ledger,
    unlazy: &Unlazy,
    env_names: &[&str],
) -> Result<Vec<(&'a str, Freshness)>, ToolError> {
    if !super::valid_task(task) {
        return Err(ToolError::new(
            "OAH_TASK_INVALID",
            "invalid task identifier",
        ));
    }
    if !ledger.errors.is_empty() {
        return Err(ToolError::new(
            "OAH_GATES_INVALID",
            ledger.errors.join(", "),
        ));
    }
    let ProjectKind::Git { common_dir } = &project.kind else {
        return Err(ToolError::new(
            "OAH_NOT_A_REPO",
            "gates require a Git worktree",
        ));
    };
    let state = state_dir(project);
    let (declared, design_keys) = with_task_lease(state, task, |document, lease| {
        Ok((
            declared_ledgers(&project.root, lease)?,
            gate_design_keys(env, common_dir, &project.root, state, document, task, lease),
        ))
    })?;
    let key = ledger_key(&project.root, ledger_path)?;
    let mut excludes = BTreeSet::from([key.clone()]);
    excludes.extend(declared);
    let manifest = inputs::collect(&project.root, env, &excludes, env_names, unlazy)?;
    let store = BindingStore::new(state, task).load(false)?;
    Ok(project_freshness(
        ledger,
        &manifest,
        store.entries(&key),
        design_keys.as_ref(),
    ))
}

pub(super) fn state_dir(project: &Project) -> &Path {
    project
        .state_dir
        .parent()
        .expect("Git project state includes v1")
}

pub(super) fn with_task_lease<T>(
    state: &Path,
    task: &str,
    read: impl FnOnce(&LeaseDocumentV1<'_>, Option<&LeaseStatusEntry<'_, '_>>) -> Result<T, ToolError>,
) -> Result<T, ToolError> {
    with_lease_status_entries(
        state,
        || rfc3339_utc(SystemTime::now()),
        |doc, entries| {
            let lease = entries
                .iter()
                .find(|entry| entry.record.task == task.as_bytes());
            read(doc, lease)
        },
    )
    .map_err(|error| match error {
        LeaseStatusSnapshotError::Storage(error) => {
            use crate::Coded;
            ToolError::new(error.code(), error.message())
        }
        LeaseStatusSnapshotError::Comparison(error) => {
            ToolError::new("OAH_STATE_CORRUPT", error.to_string())
        }
    })?
}

pub(super) fn lease_gates(lease: &LeaseStatusEntry<'_, '_>) -> Result<Vec<String>, ToolError> {
    serde_json::from_str::<Option<Vec<String>>>(lease.core_field("gates").unwrap_or("null"))
        .map(Option::unwrap_or_default)
        .map_err(|_| {
            ToolError::new(
                "OAH_STATE_CORRUPT",
                "cannot read the lease's declared gates",
            )
        })
}

pub(super) fn lease_in_worktree(
    root: &Path,
    lease: &LeaseStatusEntry<'_, '_>,
) -> Result<bool, ToolError> {
    let worktree = lease.worktree();
    let worktree =
        std::str::from_utf8(&worktree).map_err(|_| uncovered("lease worktree is not UTF-8"))?;
    Ok(resolve(&root.join(worktree))? == resolve(root)?)
}

pub(super) fn declared_ledgers(
    root: &Path,
    lease: Option<&LeaseStatusEntry<'_, '_>>,
) -> Result<Vec<String>, ToolError> {
    let Some(lease) = lease else {
        return Ok(vec![]);
    };
    if !lease_in_worktree(root, lease)? {
        return Ok(vec![]);
    }
    lease_gates(lease)?
        .iter()
        .map(|name| ledger_key(root, &root.join(name)))
        .collect()
}

pub fn ledger_key(root: &Path, ledger: &Path) -> Result<String, ToolError> {
    let path = resolve(ledger)?;
    let root = resolve(root)?;
    let key = path
        .strip_prefix(&root)
        .unwrap_or(&path)
        .to_str()
        .ok_or_else(|| uncovered("ledger path is not UTF-8"))?;
    #[cfg(windows)]
    let key = if let Some(unc) = key.strip_prefix(r"\\?\UNC\") {
        format!("//{}", unc.replace('\\', "/"))
    } else {
        key.strip_prefix(r"\\?\").unwrap_or(key).replace('\\', "/")
    };
    #[cfg(not(windows))]
    let key = key.to_owned();
    Ok(key)
}

fn resolve(path: &Path) -> Result<PathBuf, ToolError> {
    match fs::canonicalize(path) {
        Ok(path) => Ok(path),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                return Ok(resolve(parent)?.join(name));
            }
            Err(uncovered(format!(
                "cannot resolve {}: {error}",
                path.display()
            )))
        }
        Err(error) => Err(uncovered(format!(
            "cannot resolve {}: {error}",
            path.display()
        ))),
    }
}

const LIVE_LIMIT: usize = 1024 * 1024;
const RECENT_LIMIT: usize = 128;
const HISTORY_DIR: &str = "design-history";

pub(super) struct BindingStore {
    path: PathBuf,
}

pub(super) struct BindingDocument {
    raw: Option<Vec<u8>>,
    data: Value,
}

impl BindingStore {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn new(state: &Path, task: &str) -> Self {
        Self {
            path: state.join("gates").join(task).join("bindings.json"),
        }
    }

    fn check_directories(&self) -> Result<(), ToolError> {
        let folder = self.path.parent().expect("binding folder");
        let gates = folder.parent().expect("gates folder");
        let state = gates.parent().expect("binding state folder");
        for directory in [state, gates, folder] {
            safe_directory(directory)?;
        }
        Ok(())
    }

    pub(super) fn load(&self, design: bool) -> Result<BindingDocument, ToolError> {
        self.check_directories()?;
        let raw = if design {
            read_bounded(&self.path)?
        } else {
            fsx::read_regular_optional(&self.path)
                .map_err(storage)?
                .map(|(bytes, _)| bytes)
        };
        let corrupt = || {
            ToolError::new(
                "OAH_STATE_CORRUPT",
                format!(
                    "{} is not a version-1 binding file; remove it and run oah gates check again",
                    self.path.display(),
                ),
            )
        };
        let data = match &raw {
            Some(raw) => serde_json::from_slice(raw).map_err(|_| corrupt())?,
            None => json!({"version": 1, "ledgers": {}}),
        };
        if data["version"] != 1
            || !data["ledgers"]
                .as_object()
                .is_some_and(|ledgers| ledgers.values().all(Value::is_object))
        {
            return Err(corrupt());
        }
        if design {
            history(&data)?;
        }
        Ok(BindingDocument { raw, data })
    }

    pub(super) fn publish(
        &self,
        lock: &crate::lease_document::StateLock,
        mut document: BindingDocument,
        key: &str,
        entries: Map<String, Value>,
        replaced: Option<Vec<Value>>,
    ) -> Result<(), ToolError> {
        let current = &mut document.data["ledgers"];
        current[key] = Value::Object(entries);
        let mut candidate = json!({"version": 1, "ledgers": current});
        let mut page = None;
        if let Some(replaced) = replaced {
            let (recent, head) = history(&document.data)?;
            let mut recent = recent.to_vec();
            let mut known: BTreeSet<_> = recent.iter().map(semantic_identity).collect();
            let mut added: Vec<_> = replaced
                .into_iter()
                .filter(|entry| known.insert(semantic_identity(entry)))
                .map(|mut entry| {
                    entry
                        .as_object_mut()
                        .expect("prior gate entry")
                        .remove("design_history");
                    entry
                })
                .collect();
            recent.extend(added.iter().cloned());
            candidate["design_history"] = json!(recent);
            candidate["design_archive_head"] = head.clone();
            if recent.len() > RECENT_LIMIT || json_bytes(&candidate).len() > LIVE_LIMIT {
                let Some(raw) = document.raw.as_deref() else {
                    return Err(too_large(format!(
                        "the current gate entries alone are over the live limit ({} bytes); split the task's ledgers",
                        json_bytes(&candidate).len()
                    )));
                };
                let sha256 = Fingerprint::of(raw).to_hex();
                let previous = if head.is_null() {
                    Value::Null
                } else {
                    json!({"sha256": head["sha256"], "bytes": head["bytes"]})
                };
                let keep = added.len().saturating_sub(RECENT_LIMIT);
                candidate["design_history"] = json!(added.split_off(keep));
                candidate["design_archive_head"] =
                    json!({"sha256": sha256, "bytes": raw.len(), "previous_head": previous});
                if json_bytes(&candidate).len() > LIVE_LIMIT {
                    let sizes = candidate["ledgers"]
                        .as_object()
                        .expect("validated ledgers")
                        .iter()
                        .map(|(name, gates)| {
                            format!(
                                "{}: {}",
                                crate::intent::python_repr(name),
                                json_bytes(&json!({"ledgers": {name: gates}})).len()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(too_large(format!(
                        "the current gate entries alone are over the live limit (per ledger bytes: {{{sizes}}}); split the task's ledgers"
                    )));
                }
                page = Some((sha256, raw));
            }
        }
        let folder = self.path.parent().expect("binding folder");
        fs::create_dir_all(folder).map_err(storage)?;
        if let Some((sha256, raw)) = page {
            let archive = folder.join(HISTORY_DIR);
            let path = archive.join(format!("{sha256}.json"));
            let history_storage = |error: &dyn std::fmt::Display| {
                ToolError::new(
                    "OAH_GATES_HISTORY_STORAGE",
                    format!(
                        "the gate history page {} ({} bytes) cannot be written ({error}); free storage or fix permissions, then run the same check again (successful unchanged gates are not rerun)",
                        path.display(),
                        raw.len()
                    ),
                )
            };
            safe_directory(&archive).map_err(|error| history_storage(&error))?;
            fs::create_dir_all(&archive).map_err(|error| history_storage(&error))?;
            if let Err(error) = fsx::publish_new(&path, raw)
                && (error.kind() != FsxErrorKind::Exists
                    || !matches!(read_bounded(&path), Ok(Some(existing)) if existing == raw))
            {
                return Err(history_storage(&error));
            }
        }
        let bytes = json_bytes(&candidate);
        let state = folder.ancestors().nth(2).expect("binding state folder");
        lock.verify_named(state, std::ffi::OsStr::new(".lock"))
            .map_err(storage)?;
        if document.raw.as_deref() == Some(bytes.as_slice()) {
            return Ok(());
        }
        fsx::write_atomic(&self.path, &bytes).map_err(|error| {
            if candidate.get("design_history").is_some() {
                ToolError::new(
                    "OAH_GATES_HISTORY_STORAGE",
                    format!("{} cannot be written ({error})", self.path.display()),
                )
            } else {
                storage(error)
            }
        })?;
        Ok(())
    }
}

impl BindingDocument {
    pub(super) fn entries(&self, key: &str) -> &Map<String, Value> {
        static EMPTY: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);
        self.data["ledgers"][key].as_object().unwrap_or(&EMPTY)
    }

    pub(super) fn has_design_history(&self) -> bool {
        self.data.get("design_history").is_some() || self.data.get("design_archive_head").is_some()
    }
}

pub(super) fn storage(error: impl std::fmt::Display) -> ToolError {
    ToolError::new("OAH_STATE_IO", error.to_string())
}

pub(super) fn safe_directory(path: &Path) -> Result<(), ToolError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !redirected(&metadata) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(storage(error)),
        Ok(_) => Err(storage(format!(
            "{} is not an ordinary directory",
            path.display()
        ))),
    }
}

pub(super) fn redirected(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

fn too_large(detail: String) -> ToolError {
    ToolError::new("OAH_GATES_CURRENT_TOO_LARGE", detail)
}

fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, ToolError> {
    let (file, metadata) = match fsx::open_regular(path) {
        Ok(opened) => opened,
        Err(fsx::RegularOpenError::Inspect(error) | fsx::RegularOpenError::Open(error))
            if error.kind() == io::ErrorKind::NotFound =>
        {
            return Ok(None);
        }
        Err(fsx::RegularOpenError::Inspect(error) | fsx::RegularOpenError::Open(error)) => {
            return Err(storage(format!("{}: {error}", path.display())));
        }
    };
    let over = |size| {
        too_large(format!(
            "{} is {size} bytes, over {LIVE_LIMIT}",
            path.display()
        ))
    };
    if metadata.len() > LIVE_LIMIT as u64 {
        return Err(over(metadata.len()));
    }
    let mut bytes = Vec::new();
    file.take((LIVE_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(storage)?;
    if bytes.len() > LIVE_LIMIT {
        return Err(over(bytes.len() as u64));
    }
    Ok(Some(bytes))
}

fn malformed_history() -> ToolError {
    ToolError::new(
        "OAH_GATES_HISTORY_INVALID",
        "the gate history of this task is malformed; restore bindings.json from the archive head it names, or remove it and run oah gates check again",
    )
}

fn history(data: &Value) -> Result<(&[Value], &Value), ToolError> {
    let history = match data.get("design_history") {
        None => &[],
        Some(history) => history
            .as_array()
            .filter(|items| {
                items.len() <= RECENT_LIMIT
                    && items
                        .iter()
                        .all(|item| item.is_object() && item.get("design_history").is_none())
            })
            .map(Vec::as_slice)
            .ok_or_else(malformed_history)?,
    };
    let head = &data["design_archive_head"];
    if !head.is_null()
        && !head.as_object().is_some_and(|fields| {
            fields.len() == 3
                && fields.contains_key("sha256")
                && fields.contains_key("bytes")
                && fields.contains_key("previous_head")
        })
    {
        return Err(malformed_history());
    }
    Ok((history, head))
}

pub(super) fn json_bytes(value: &Value) -> Vec<u8> {
    let mut value = value.clone();
    value.sort_all_objects();
    let mut bytes = serde_json::to_vec_pretty(&value).expect("JSON value");
    bytes.push(b'\n');
    bytes
}

pub(super) fn semantic_identity(entry: &Value) -> String {
    let carry = &entry["carry"];
    digest_json(&json!({
        "kind": source_kind(entry), "evidence": entry["evidence"], "definition": entry["definition"],
        "title": entry["title"], "inputs": entry["inputs"], "prefixes": entry["prefixes"],
        "design": entry["design"],
        "edge": (carry["old_design"] != carry["new_design"]).then(|| [&carry["old_design"], &carry["new_design"], &carry["decision"]]),
    }))
}

pub(super) fn source_kind(entry: &Value) -> &Value {
    let kind = &entry["carry"]["source_kind"];
    if kind.as_str().is_some_and(|kind| !kind.is_empty()) {
        kind
    } else {
        &entry["kind"]
    }
}

pub(super) fn record(kind: &str, gate: &Gate, inputs: &str) -> Value {
    let now = SystemTime::now();
    let micros = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_micros();
    let seconds = rfc3339_utc(now);
    let recorded_at = if micros == 0 {
        seconds
    } else {
        format!("{}.{micros:06}Z", seconds.trim_end_matches('Z'))
    };
    json!({
        "kind": kind,
        "definition": gate.definition(),
        "title": sha256_text(&gate.title),
        "evidence": sha256_text(gate.evidence.as_deref().unwrap_or_default()),
        "prefixes": gate.inputs,
        "inputs": inputs,
        "recorded_at": recorded_at,
    })
}

pub(super) fn project_freshness<'a>(
    ledger: &'a Ledger,
    manifest: &Manifest,
    bindings: &Map<String, Value>,
    design_keys: Option<&BTreeSet<String>>,
) -> Vec<(&'a str, Freshness)> {
    let mut digests = std::collections::BTreeMap::new();
    ledger
        .gates
        .iter()
        .map(|gate| {
            let state = gate_state(gate, &ledger.abandoned);
            let freshness = match (state, bindings.get(&gate.id)) {
                (GateState::Abandoned, _) => Freshness::Abandoned,
                (_, None) => Freshness::Missing,
                (GateState::Met, Some(binding)) => {
                    let digest = digests
                        .entry(gate.inputs.as_deref())
                        .or_insert_with(|| manifest.digest_for(gate.inputs.as_deref()));
                    if matches(binding, gate, digest, design_keys) {
                        Freshness::Fresh
                    } else {
                        Freshness::Stale
                    }
                }
                _ => Freshness::Stale,
            };
            (gate.id.as_str(), freshness)
        })
        .collect()
}

pub(super) fn matches(
    binding: &Value,
    gate: &Gate,
    digest: &str,
    design_keys: Option<&BTreeSet<String>>,
) -> bool {
    binding.is_object()
        && binding["definition"] == json!(gate.definition())
        && binding["title"] == sha256_text(&gate.title)
        && binding["evidence"] == sha256_text(gate.evidence.as_deref().unwrap_or_default())
        && binding["prefixes"] == json!(gate.inputs)
        && binding["inputs"] == digest
        && match design_keys {
            None => binding["design"].is_null(),
            Some(keys) => binding["design"]
                .as_str()
                .is_some_and(|key| keys.contains(key)),
        }
}
