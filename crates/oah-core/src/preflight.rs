mod git;
mod scope;

use std::time::Duration;

pub use git::{check_base, check_dirty};
pub use scope::{ScopeReport, check_scope};

const MAX_LISTED: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckLevel {
    Ok,
    Info,
    Warn,
    Abort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub level: CheckLevel,
    pub message: String,
    pub details: Vec<String>,
}

impl Check {
    fn new(name: &'static str, level: CheckLevel, message: impl Into<String>) -> Self {
        Self {
            name,
            level,
            message: message.into(),
            details: Vec::new(),
        }
    }
}

/// The Git settings from `[preflight]`. Empty names select the remote and its default branch automatically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseSettings {
    pub remote: String,
    pub default_branch: String,
    /// Deadline for each remote discovery or fetch command.
    pub fetch_timeout: Duration,
}

impl Default for BaseSettings {
    fn default() -> Self {
        Self {
            remote: String::new(),
            default_branch: String::new(),
            fetch_timeout: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseReport {
    pub check: Check,
    pub evidence: BaseEvidence,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BaseEvidence {
    pub remote: Option<String>,
    pub tracking_ref: Option<TrackingRef>,
    pub not_proven: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackingRef {
    pub full: String,
    pub short: String,
}
