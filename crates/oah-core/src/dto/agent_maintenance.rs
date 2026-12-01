use super::AgentIdDto;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentMaintenanceAction {
    CheckUpdate,
    Install,
    Update,
    ListModels,
    UseModel,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentMaintenanceReq {
    pub agent: AgentIdDto,
    pub action: AgentMaintenanceAction,
    pub model: Option<String>,
    pub update_offer: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentMaintenanceState {
    Available,
    UpToDate,
    Ready,
    Done,
    Unavailable,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentMaintenanceReason {
    ManagerUnavailable,
    DistributionUnverified,
    Installed,
    NotInstalled,
    UpdateCheckFailed,
    UpdateOfferStale,
    InstallerFailed,
    InstallUnconfirmed,
    ModelsUnavailable,
    ModelListFailed,
    ModelWriteUnavailable,
    ModelSaveFailed,
    OperationInProgress,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct AgentModelDto {
    pub id: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub recommended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentUpdateMode {
    ExactVersion,
    HomebrewCurrent,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct AgentUpdateOffer {
    pub id: String,
    pub mode: AgentUpdateMode,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct AgentMaintenanceResult {
    pub state: AgentMaintenanceState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<AgentMaintenanceReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_offer: Option<AgentUpdateOffer>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<AgentModelDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_configurable: Option<bool>,
}

impl AgentMaintenanceResult {
    pub fn new(state: AgentMaintenanceState) -> Self {
        Self {
            state,
            reason: None,
            current_version: None,
            available_version: None,
            update_offer: None,
            models: Vec::new(),
            current_model: None,
            model_configurable: None,
        }
    }

    pub fn stopped(state: AgentMaintenanceState, reason: AgentMaintenanceReason) -> Self {
        Self {
            reason: Some(reason),
            ..Self::new(state)
        }
    }
}
