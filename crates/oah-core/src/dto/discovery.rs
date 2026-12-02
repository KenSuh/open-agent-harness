use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenGitHubRepositoryReq {
    pub full_name: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitHubTrendingReq {
    #[serde(default)]
    pub force_refresh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrendingStatus {
    Live,
    Stale,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubTrendingDto {
    pub status: TrendingStatus,
    pub fetched_at_ms: Option<u64>,
    pub next_refresh_at_ms: Option<u64>,
    pub message: Option<String>,
    pub repositories: Vec<GitHubRepositoryDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubRepositoryDto {
    pub rank: u32,
    pub full_name: String,
    pub description: Option<String>,
    pub language: Option<String>,
    pub stars_today: Option<u64>,
}
