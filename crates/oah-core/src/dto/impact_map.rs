use crate::project_tools::runner::{MapState, QueryGroup, QueryResult};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImpactMapAction {
    Status,
    Refresh,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactMapRunReq {
    pub action: ImpactMapAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImpactGraphState {
    Absent,
    Available,
    Stale,
    Unproven,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImpactMapSummaryDto {
    pub updated_at: Option<String>,
    pub files: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ImpactGraphSummaryDto {
    pub nodes: u64,
    pub edges: u64,
}

/// `project_impact_query`'s input: one file relative to the project, or a `db_table:`/`db_routine:` entity, and
/// which page of its rows to read.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactQueryReq {
    pub target: String,
    #[serde(default)]
    pub offset: Option<u64>,
    #[serde(default)]
    pub group: Option<QueryGroup>,
}

/// `project_impact_query`: one bounded page of the stored map's rows for one target, read only. `refusal` holds the
/// tool's code (or `OAH_IMPACT_TARGET_INVALID` for a target core refused before starting anything) and `query` is
/// then `None`. `state` is where the stored map stands; a stale map still answers, labelled stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImpactQueryDto {
    pub project_id: String,
    /// The target as it was asked for.
    pub target: String,
    pub state: Option<MapState>,
    pub refusal: Option<String>,
    /// The checked-out commit and the commit the stored map was made for, when known.
    pub head: Option<String>,
    pub map_commit: Option<String>,
    pub query: Option<QueryResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImpactMapRunDto {
    pub project_id: String,
    pub action: ImpactMapAction,
    pub changed: bool,
    pub graph: Option<ImpactGraphState>,
    pub refusal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map: Option<ImpactMapSummaryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph_summary: Option<ImpactGraphSummaryDto>,
}
