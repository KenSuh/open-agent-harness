use super::AgentIdDto;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WikiImportReq {
    Scan {
        folder: Option<String>,
    },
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
