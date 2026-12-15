use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::Coded;
use crate::dto::rfc3339_utc;
use crate::fsx::LockOptions;
use crate::intent::python_repr;
use crate::paths::{Env, PathsErrorKind, ProjectKind, locate_project};

use super::{DOCUMENT_LIMIT, DesignField, LeaseDocumentV1, transaction, validation};

#[derive(Debug)]
pub struct LeaseLogError {
    code: &'static str,
    message: String,
}

impl LeaseLogError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn not_a_repo(env: &Env) -> Self {
        Self::new(
            "OAH_NOT_A_REPO",
            format!("{} is not inside a git repository", env.cwd().display()),
        )
    }
}

impl Coded for LeaseLogError {
    fn code(&self) -> &'static str {
        self.code
    }

    fn message(&self) -> String {
        self.message.clone()
    }
}

impl fmt::Display for LeaseLogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for LeaseLogError {}

impl From<transaction::Error> for LeaseLogError {
    fn from(error: transaction::Error) -> Self {
        Self::new(error.code(), error.message())
    }
}

pub fn append_lease_note(
    env: &Env,
    task: &str,
    agent: &str,
    message: &str,
) -> Result<(), LeaseLogError> {
    let project = locate_project(env, env.cwd()).map_err(|error| match error.kind() {
        PathsErrorKind::GitMissing => {
            LeaseLogError::new("OAH_GIT_MISSING", "git was not found on PATH")
        }
        PathsErrorKind::GitProbeFailed | PathsErrorKind::HomeUnavailable => {
            LeaseLogError::not_a_repo(env)
        }
        _ => LeaseLogError::new(error.code(), error.message()),
    })?;
    if !matches!(project.kind, ProjectKind::Git { .. }) {
        return Err(LeaseLogError::not_a_repo(env));
    }
    if env.var("OAH_WORKER").is_some_and(|value| value == "1") {
        return Err(transaction::Error::Worker.into());
    }
    if !validation::task_id(task.as_bytes()) {
        return Err(invalid_name("OAH_TASK_INVALID", task, 64));
    }
    if !validation::named(agent.as_bytes(), 32) {
        return Err(invalid_name("OAH_AGENT_INVALID", agent, 32));
    }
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

fn invalid_name(code: &'static str, name: &str, max: usize) -> LeaseLogError {
    LeaseLogError::new(
        code,
        format!(
            "{}: use letters, digits, '.', '_' or '-' (max {max})",
            python_repr(name)
        ),
    )
}

fn prepare_note(
    document: LeaseDocumentV1<'_>,
    task: &str,
    agent: &str,
    message: &str,
) -> Result<transaction::Publication, LeaseLogError> {
    let raw = document.raw.unwrap_or_default();
    let mut state = b"{\n  \"leases\": [".to_vec();
    for (index, record) in document.records.iter().enumerate() {
        if matches!(&record.design, DesignField::Invalid(field) if field.preserved_document_sha256.is_none())
        {
            return Err(LeaseLogError::new(
                "OAH_STATE_UNSUPPORTED",
                "the lease document contains unpreserved invalid design data",
            ));
        }
        state.extend_from_slice(if index == 0 { b"\n    " } else { b",\n    " });
        state.extend_from_slice(&raw[record.span.clone()]);
    }
    if !document.records.is_empty() {
        state.extend_from_slice(b"\n  ");
    }
    state.extend_from_slice(b"],\n  \"version\": 1\n}\n");
    if state.len() > DOCUMENT_LIMIT {
        return Err(LeaseLogError::new(
            "OAH_STATE_TOO_LARGE",
            "the lease publication exceeds its read limit; narrow the task metadata before retrying",
        ));
    }

    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|error| {
        LeaseLogError::new(
            "OAH_STATE_IO",
            format!("cannot generate a lease transaction ID: {error}"),
        )
    })?;
    let transaction_id = format!("{:032x}", u128::from_be_bytes(random));
    let event = Map::from_iter([
        ("ts".into(), timestamp()?.into()),
        ("event".into(), "note".into()),
        ("task".into(), task.into()),
        ("agent".into(), agent.into()),
        ("lease_id".into(), Value::Null),
        ("message".into(), message.into()),
        ("transaction_id".into(), transaction_id.into()),
    ]);
    Ok(transaction::Publication { state, event })
}

fn timestamp() -> Result<String, LeaseLogError> {
    let now = SystemTime::now();
    let elapsed = now.duration_since(UNIX_EPOCH).map_err(|error| {
        LeaseLogError::new(
            "OAH_STATE_IO",
            format!("system clock precedes the Unix epoch: {error}"),
        )
    })?;
    let mut text = rfc3339_utc(now);
    let micros = elapsed.subsec_micros();
    if micros != 0 {
        text.pop();
        text.push_str(&format!(".{micros:06}Z"));
    }
    Ok(text)
}
