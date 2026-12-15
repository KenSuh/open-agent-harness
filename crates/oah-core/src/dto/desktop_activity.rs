use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ActivityInput {
    Snapshot,
    Impact { session_id: String, secondary: bool },
}

impl ActivityInput {
    pub(crate) fn action(&self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::Impact { .. } => "impact",
        }
    }
}

#[derive(Serialize)]
pub struct ActivityReply {
    pub project_id: String,
    #[serde(flatten)]
    pub report: ActivityReport,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ActivityReport {
    Snapshot {
        state: SnapshotState,
        reason: Option<String>,
        sessions: Vec<ActivitySession>,
        gates: Vec<ActivityGate>,
        truncated: bool,
    },
    Impact {
        session_id: String,
        state: ActivityImpactState,
        reason: Option<String>,
        checkout: Option<String>,
        changed: Vec<String>,
        first: Vec<ActivityEdge>,
        second: Vec<ActivityEdge>,
        truncated: bool,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SnapshotState {
    Ready,
    Unavailable,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActivityImpactState {
    Ready,
    Stale,
    Unavailable,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActivitySession {
    pub id: String,
    pub task: String,
    pub agent: String,
    pub worktree: String,
    pub branch: Option<String>,
    pub created_at: String,
    pub expires_at: String,
    pub state: ActivitySessionState,
    pub worktree_available: bool,
    pub scope: Vec<String>,
    pub overlaps: Vec<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActivitySessionState {
    Active,
    Expired,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityGate {
    pub id: String,
    pub title: String,
    pub ledger: String,
    pub session_id: Option<String>,
    pub state: ActivityGateState,
    pub evidence: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActivityGateState {
    Running,
    Passed,
    Failed,
    Pending,
    Landing,
    Stale,
    MissingEvidence,
    Abandoned,
    Invalid,
    Unavailable,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityEdge {
    pub from: String,
    pub to: String,
    pub binding: ActivityBinding,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActivityBinding {
    Pin,
    Exec,
    Link,
    Mention,
}
