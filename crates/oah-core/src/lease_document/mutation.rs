use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::Coded;
use crate::dto::rfc3339_utc;
use crate::intent::python_repr;
use crate::paths::{Env, PathsErrorKind, Project, ProjectKind, locate_project};

use super::{DOCUMENT_LIMIT, DesignField, LeaseDocumentV1, transaction, validation};

#[derive(Debug)]
pub struct LeaseWriteError {
    code: &'static str,
    message: String,
}

impl LeaseWriteError {
    pub(super) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl Coded for LeaseWriteError {
    fn code(&self) -> &'static str {
        self.code
    }

    fn message(&self) -> String {
        self.message.clone()
    }
}

impl fmt::Display for LeaseWriteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for LeaseWriteError {}

impl From<transaction::Error> for LeaseWriteError {
    fn from(error: transaction::Error) -> Self {
        Self::new(error.code(), error.message())
    }
}

pub(super) fn locate_writer_project(env: &Env) -> Result<Project, LeaseWriteError> {
    let not_a_repo = || {
        LeaseWriteError::new(
            "OAH_NOT_A_REPO",
            format!("{} is not inside a git repository", env.cwd().display()),
        )
    };
    let project = locate_project(env, env.cwd()).map_err(|error| match error.kind() {
        PathsErrorKind::GitMissing => {
            LeaseWriteError::new("OAH_GIT_MISSING", "git was not found on PATH")
        }
        PathsErrorKind::GitProbeFailed | PathsErrorKind::HomeUnavailable => not_a_repo(),
        _ => LeaseWriteError::new(error.code(), error.message()),
    })?;
    if !matches!(project.kind, ProjectKind::Git { .. }) {
        return Err(not_a_repo());
    }
    if env.var("OAH_WORKER").is_some_and(|value| value == "1") {
        return Err(transaction::Error::Worker.into());
    }
    Ok(project)
}

pub(super) fn validate_names(task: &str, agent: &str) -> Result<(), LeaseWriteError> {
    let invalid_name = |code, name, max| {
        LeaseWriteError::new(
            code,
            format!(
                "{}: use letters, digits, '.', '_' or '-' (max {max})",
                python_repr(name)
            ),
        )
    };
    if !validation::task_id(task.as_bytes()) {
        return Err(invalid_name("OAH_TASK_INVALID", task, 64));
    }
    if !validation::named(agent.as_bytes(), 32) {
        return Err(invalid_name("OAH_AGENT_INVALID", agent, 32));
    }
    Ok(())
}

pub(super) fn check_design_preservation(
    document: &LeaseDocumentV1<'_>,
) -> Result<(), LeaseWriteError> {
    if document.records.iter().any(|record| {
        matches!(&record.design, DesignField::Invalid(field) if field.preserved_document_sha256.is_none())
    }) {
        return Err(LeaseWriteError::new(
            "OAH_STATE_UNSUPPORTED",
            "the lease document contains unpreserved invalid design data",
        ));
    }
    Ok(())
}

pub(super) fn check_state_size(bytes: usize) -> Result<(), LeaseWriteError> {
    if bytes > DOCUMENT_LIMIT {
        return Err(LeaseWriteError::new(
            "OAH_STATE_TOO_LARGE",
            "the lease publication exceeds its read limit; narrow the task metadata before retrying",
        ));
    }
    Ok(())
}

pub(super) fn transaction_id() -> Result<String, LeaseWriteError> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|error| {
        LeaseWriteError::new(
            "OAH_STATE_IO",
            format!("cannot generate a lease transaction ID: {error}"),
        )
    })?;
    Ok(format!("{:032x}", u128::from_be_bytes(random)))
}

pub(super) fn timestamp(now: SystemTime) -> Result<String, LeaseWriteError> {
    let elapsed = now.duration_since(UNIX_EPOCH).map_err(|error| {
        LeaseWriteError::new(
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
