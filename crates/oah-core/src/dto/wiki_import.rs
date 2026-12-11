use super::AgentIdDto;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WikiImportReq {
    Scan {
        folder: Option<String>,
    },
    Options,
    Plan {
        folder: Option<String>,
        paths: Vec<String>,
        draft: Option<String>,
    },
    AgentRequest {
        folder: Option<String>,
        paths: Vec<String>,
        plan_id: String,
        agent: AgentIdDto,
        approved: bool,
    },
    Apply {
        folder: Option<String>,
        paths: Vec<String>,
        draft: Option<String>,
        plan_id: String,
        approved: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WikiImportRow {
    pub path: String,
    pub title: String,
    pub topic: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WikiImportDto {
    pub project_id: String,
    #[serde(flatten)]
    pub reply: WikiImportReply,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum WikiImportReply {
    Scan {
        folder: Option<String>,
        paths: Vec<String>,
        truncated: bool,
        batch_limit: usize,
        needs_selection: bool,
    },
    Options {
        agents: Vec<WikiImportAgentDto>,
        jev: WikiImportJevAvailability,
    },
    Plan {
        plan_id: String,
        note_path: String,
        index_path: String,
        rows: Vec<WikiImportRow>,
        already_imported: bool,
    },
    AgentRequest {
        agent: AgentIdDto,
        prompt: String,
    },
    Apply {
        note_path: String,
        index_path: String,
        count: usize,
        changed: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WikiImportAgentDto {
    pub id: AgentIdDto,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WikiImportJevAvailability {
    Ready,
    Off,
    Unavailable,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WikiImportRunReq {
    pub folder: Option<String>,
    pub paths: Vec<String>,
    pub agent: AgentIdDto,
    pub jev: WikiImportJevAvailability,
    pub approved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WikiImportJevResult {
    Used,
    Off,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WikiImportRunDto {
    pub project_id: String,
    pub documents: u32,
    pub notes: Vec<String>,
    /// The note paths this run wrote: published new, or replaced after the reviewed bytes matched.
    pub saved: Vec<String>,
    /// The note paths that already held exactly these bytes, so nothing was written to them.
    pub reused: Vec<String>,
    pub index_path: String,
    pub jev: WikiImportJevResult,
    /// Whether anything was written, a note or only the index.
    pub changed: bool,
}
