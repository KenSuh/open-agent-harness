use super::AgentIdDto;
use crate::error::ErrorDto;
use crate::fsx::skill_publish::Engine;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkillScopeDto {
    Project,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledSkillDto {
    pub name: String,
    pub engine: AgentIdDto,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub compatible_agents: Vec<AgentIdDto>,
    pub scope: SkillScopeDto,
    pub location: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed: Option<ManagedSkillDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManagedSkillDto {
    pub review_id: String,
    pub snapshot_id: String,
    pub repo: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledSkillTarget {
    pub project: Option<String>,
    pub location: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinkedSkillSourceDto {
    pub repo: String,
    pub path: String,
    pub commit: String,
    pub updates_in_oah: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstalledSkillManagementDto {
    pub revision: String,
    pub location: String,
    pub agents: Vec<AgentIdDto>,
    pub source: Option<LinkedSkillSourceDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterSkillSourceReq {
    pub target: InstalledSkillTarget,
    pub revision: String,
    pub review_id: String,
    pub acknowledge_warnings: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveInstalledSkillReq {
    pub target: InstalledSkillTarget,
    pub revision: String,
    pub confirm_shared: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemovedSkillDto {
    pub archive: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyProjectSkillReq {
    pub project: String,
    pub engine: Engine,
    pub review_id: String,
    pub expected_review_id: Option<String>,
    pub acknowledge_warnings: bool,
}

/// `apply_user_skill`'s request: the review to install in one engine's user-level skill folder, and for an update
/// the review installed there now.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyUserSkillReq {
    pub engine: Engine,
    pub review_id: String,
    pub expected_review_id: Option<String>,
    pub acknowledge_warnings: bool,
}

/// `skill_destinations`'s request: the stored review to place.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillDestinationsReq {
    pub review_id: String,
}

/// What a destination holds for a review now. Advisory: every write checks again under its lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillDestinationState {
    /// Nothing holds the name: an install creates the folder.
    Vacant,
    /// OAH installed this review there; installing it again changes nothing.
    Installed,
    /// OAH installed an earlier review of the same source there; installing updates it.
    Update,
    /// A folder OAH did not install, or an install of another source, holds the name. OAH does not write there.
    Occupied,
    /// The destination cannot be used now; `reason` says why.
    Unavailable,
}

/// One place a reviewed skill can go: an engine's user-level folder in the home folder, or its folder in the
/// selected project, with the skill folder's path (home written as `~`) and what it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkillDestinationDto {
    pub scope: SkillScopeDto,
    pub engine: Engine,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub state: SkillDestinationState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_review_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<ErrorDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ApplyProjectSkillStatus {
    Installed,
    Updated,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApplyProjectSkillDto {
    pub status: ApplyProjectSkillStatus,
    pub review_id: String,
}
