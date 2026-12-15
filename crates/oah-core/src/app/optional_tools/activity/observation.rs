use super::read_regular;
use crate::fsx::Fingerprint;
use crate::fsx::skill_publish::Folder;
use serde_json::{Map, Value};
use std::fs::TryLockError;
use std::path::Path;

const OBSERVATION_LIMIT: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct Observation {
    pub(super) session: Option<String>,
    pub(super) running: bool,
    actions: Map<String, Value>,
}

impl Observation {
    pub(super) fn read(
        state: Option<&Folder>,
        root: &Path,
        relative: &str,
        raw: &[u8],
        session_exists: impl Fn(&str) -> bool,
    ) -> Self {
        let Some(folder) = state.and_then(|state| state.folder("gate-activity").ok()) else {
            return Self::default();
        };
        let tag = record_tag(root, relative);
        let ledger = Fingerprint::of(raw).to_hex();
        let session = |value: &Value| {
            value["session"]
                .as_str()
                .filter(|id| session_exists(id))
                .map(str::to_owned)
        };
        if let Some(marker) = record(&folder, &format!("{tag}.running.json"), &ledger)
            && let Ok(lock) = folder.open_working_file(&format!("{tag}.lock"))
            && matches!(lock.try_lock_shared(), Err(TryLockError::WouldBlock))
        {
            return Self {
                session: session(&marker),
                running: true,
                ..Self::default()
            };
        }
        if let Some(mut record) = record(&folder, &format!("{tag}.json"), &ledger) {
            let session = session(&record);
            if let Value::Object(actions) = record["actions"].take() {
                return Self {
                    session,
                    actions,
                    running: false,
                };
            }
        }
        Self::default()
    }

    pub(super) fn action(&self, id: &str) -> Option<&str> {
        self.actions.get(id)?.as_str()
    }
}

fn record(folder: &Folder, name: &str, digest: &str) -> Option<Value> {
    let raw = read_regular(folder, name, OBSERVATION_LIMIT).ok()??;
    let record: Value = serde_json::from_slice(&raw).ok()?;
    (record.get("ledger")?.as_str()? == digest).then_some(record)
}

fn record_tag(root: &Path, relative: &str) -> String {
    #[cfg(target_os = "macos")]
    let root = root.as_os_str().as_encoded_bytes();
    #[cfg(windows)]
    let normalized = super::git::windows_key(&root.to_string_lossy());
    #[cfg(windows)]
    let root = normalized.as_bytes();
    Fingerprint::of(&[root, b"\0", relative.as_bytes()].concat()).to_hex()
}
