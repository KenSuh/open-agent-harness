use std::time::SystemTime;

use serde_json::{Map, Value};

use crate::fsx::LockOptions;
use crate::paths::Env;

use super::{LeaseDocumentV1, mutation, transaction};

pub use super::mutation::LeaseWriteError as LeaseLogError;

pub fn append_lease_note(
    env: &Env,
    task: &str,
    agent: &str,
    message: &str,
) -> Result<(), LeaseLogError> {
    let project = mutation::locate_writer_project(env)?;
    mutation::validate_names(task, agent)?;
    transaction::transact_with(
        &project,
        env,
        LockOptions::default(),
        true,
        None,
        |document| prepare_note(document, task, agent, message).map(Some),
        |_| Ok(()),
    )
}

fn prepare_note(
    document: LeaseDocumentV1<'_>,
    task: &str,
    agent: &str,
    message: &str,
) -> Result<transaction::Publication, LeaseLogError> {
    let state = unchanged_state(document)?;
    let transaction_id = mutation::transaction_id()?;
    let event = Map::from_iter([
        ("ts".into(), mutation::timestamp(SystemTime::now())?.into()),
        ("event".into(), "note".into()),
        ("task".into(), task.into()),
        ("agent".into(), agent.into()),
        ("lease_id".into(), Value::Null),
        ("message".into(), message.into()),
        ("transaction_id".into(), transaction_id.into()),
    ]);
    Ok(transaction::Publication { state, event })
}

pub(super) fn unchanged_state(document: LeaseDocumentV1<'_>) -> Result<Vec<u8>, LeaseLogError> {
    mutation::check_design_preservation(&document)?;
    let raw = document.raw.unwrap_or_default();
    let mut state = b"{\n  \"leases\": [".to_vec();
    for (index, record) in document.records.iter().enumerate() {
        state.extend_from_slice(if index == 0 { b"\n    " } else { b",\n    " });
        state.extend_from_slice(&raw[record.span.clone()]);
    }
    if !document.records.is_empty() {
        state.extend_from_slice(b"\n  ");
    }
    state.extend_from_slice(b"],\n  \"version\": 1\n}\n");
    mutation::check_state_size(state.len())?;
    Ok(state)
}
