use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::binding::{
    json_bytes, lease_gates, lease_in_worktree, ledger_key, redirected, safe_directory, state_dir,
    with_task_lease,
};
use super::check::{Action, Check};
use crate::fsx::{Fingerprint, LockOptions, open_regular, write_private_atomic};
use crate::lease_document::StateLock;

const LEDGER_LIMIT: usize = 256 * 1024;

pub(super) struct Activity {
    lock: StateLock,
    path: PathBuf,
    session: Value,
}

impl Activity {
    pub(super) fn begin(check: &Check<'_>, path: &Path) -> Option<Self> {
        let root = &check.project.root;
        let state = state_dir(check.project);
        let relative = ledger_key(root, path).ok()?;
        if Path::new(&relative).is_absolute() {
            return None;
        }
        let canonical = crate::paths::canonical_folder(root).ok()?;
        #[cfg(windows)]
        let canonical = canonical.to_str()?.replace('/', "\\").to_lowercase();
        #[cfg(windows)]
        let canonical = Path::new(&canonical);
        let mut identity = canonical.as_os_str().as_encoded_bytes().to_vec();
        identity.push(0);
        identity.extend_from_slice(relative.as_bytes());
        let folder = state.join("gate-activity");
        let path_tag = folder.join(format!("{}.json", Fingerprint::of(&identity).to_hex()));
        let lock_path = path_tag.with_extension("lock");
        let running = path_tag.with_extension("running.json");
        safe_directory(state).ok()?;
        safe_directory(&folder).ok()?;
        for entry in [
            &path_tag,
            &lock_path,
            &running,
            &state.join("leases.json"),
            &state.join("transaction.json"),
        ] {
            match fs::symlink_metadata(entry) {
                Ok(meta) if meta.is_file() && !redirected(&meta) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                _ => return None,
            }
        }
        let session = with_task_lease(state, check.task, |_, lease| {
            let Some(lease) = lease.filter(|lease| !lease.stale) else {
                return Ok(Value::Null);
            };
            let gates = lease_gates(lease)?;
            let governed = if gates.is_empty() {
                relative == format!(".oah/tasks/{}/GATES.md", check.task)
            } else {
                gates.contains(&relative)
            };
            if governed && lease_in_worktree(root, lease)? {
                Ok(
                    serde_json::from_str(lease.core_field("id").unwrap_or("null"))
                        .unwrap_or(Value::Null),
                )
            } else {
                Ok(Value::Null)
            }
        })
        .ok()?;
        let ledger = ledger_digest(path)?;
        fs::create_dir_all(&folder).ok()?;
        let options = LockOptions {
            wait: Duration::from_millis(500),
            ..LockOptions::default()
        };
        let lock = StateLock::acquire_named(&folder, lock_path.file_name()?, options).ok()?;
        write_private_atomic(
            &running,
            &json_bytes(&json!({"ledger": ledger, "session": session})),
        )
        .ok()?;
        Some(Self {
            lock,
            path: path_tag,
            session,
        })
    }

    pub(super) fn finish(self, path: &Path, actions: &[(String, Action)]) {
        let Some(ledger) = ledger_digest(path) else {
            return;
        };
        let outcomes: Map<_, _> = actions
            .iter()
            .take(120)
            .filter(|(id, action)| {
                id.chars().count() <= 96
                    && matches!(
                        action,
                        Action::Run
                            | Action::Carry
                            | Action::Attest
                            | Action::Failed
                            | Action::Stale
                            | Action::Invalidated
                    )
            })
            .map(|(id, action)| (id.clone(), json!(action.as_str())))
            .collect();
        let lock_path = self.path.with_extension("lock");
        if !outcomes.is_empty()
            && self
                .lock
                .verify_named(
                    self.path.parent().expect("activity folder"),
                    lock_path.file_name().expect("activity lock name"),
                )
                .is_ok()
        {
            let _ = write_private_atomic(
                &self.path,
                &json_bytes(
                    &json!({"ledger": ledger, "session": self.session, "actions": outcomes}),
                ),
            );
        }
    }
}

fn ledger_digest(path: &Path) -> Option<String> {
    let mut raw = Vec::new();
    open_regular(path)
        .ok()?
        .0
        .take((LEDGER_LIMIT + 1) as u64)
        .read_to_end(&mut raw)
        .ok()?;
    (raw.len() <= LEDGER_LIMIT).then(|| Fingerprint::of(&raw).to_hex())
}
