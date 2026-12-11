use serde::{Deserialize, Serialize};

pub const NODE_LIMIT: usize = 6_000;
pub const EDGE_LIMIT: usize = 12_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GraphState {
    Ready,
    Missing,
    Empty,
    Stale,
    ProjectChanged,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct GraphNode {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub group: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct GraphEdge {
    pub source: String,
    pub target: String,
    pub relation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct GraphData {
    pub state: GraphState,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_nodes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_edges: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unresolved_links: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unparsed_files: Option<usize>,
}

impl GraphData {
    pub fn unavailable(state: GraphState) -> Self {
        Self {
            state,
            nodes: Vec::new(),
            edges: Vec::new(),
            truncated: false,
            total_nodes: None,
            total_edges: None,
            unresolved_links: None,
            unparsed_files: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct GraphNote {
    pub title: String,
    pub path: String,
    pub content: String,
}
