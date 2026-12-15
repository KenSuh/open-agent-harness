use crate::init::{Answer, FileAction, FileChange};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolFact {
    pub name: String,
    pub requirement: String,
    pub purpose: String,
    pub display: String,
    pub url: String,
    pub note: String,
    pub manual: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInFact {
    pub name: String,
    pub check: String,
    pub login: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookFact {
    pub kind: String,
    pub action: String,
    pub path: String,
    pub target: String,
    pub note: String,
    pub diff: String,
    pub before: Option<Vec<u8>>,
    pub data: Option<Vec<u8>>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnlazyFact {
    pub action: String,
    pub note: String,
    pub backup: String,
    pub digest: String,
    pub runs: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiFact {
    pub action: String,
    pub target: String,
    pub note: String,
    pub before: Option<Vec<u8>>,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanionFact {
    pub app: String,
    pub title: String,
    pub global_write: bool,
    pub display: Option<String>,
    pub instruction: String,
    pub source: String,
    pub key: String,
    pub check: Option<Vec<String>>,
    pub project: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleFact {
    pub agents: String,
    pub claude: String,
    pub lang: String,
    pub block_bytes: usize,
    pub target_agents: String,
    pub target_claude: String,
    pub agents_before: Option<Vec<u8>>,
    pub agents_after: Option<Vec<u8>>,
    pub claude_before: Option<Vec<u8>>,
    pub claude_after: Option<Vec<u8>>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsideFact {
    pub local: FileChange,
    pub agents: String,
    pub claude: String,
    pub block_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPlan {
    pub root: String,
    pub answers: Vec<(&'static str, Answer)>,
    pub notes: Vec<String>,
    pub tool_steps: Vec<ToolFact>,
    pub sign_ins: Vec<SignInFact>,
    pub files: Vec<FileChange>,
    pub aside: Option<AsideFact>,
    pub rules: RuleFact,
    pub hooks: Vec<HookFact>,
    pub unlazy: Option<UnlazyFact>,
    pub ci: Option<CiFact>,
    pub apps: Vec<String>,
    pub companions: Vec<CompanionFact>,
    pub branch: String,
    pub how: String,
    pub map_state: String,
    pub map_reason: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub changed: usize,
    pub pending: Vec<String>,
    pub impact: String,
}

impl RenderPlan {
    pub(super) fn chosen(&self, key: &str) -> bool {
        self.answers
            .iter()
            .any(|(name, answer)| *name == key && answer.value)
    }

    pub fn changes(&self) -> usize {
        let (agents, claude) = self
            .aside
            .as_ref()
            .map_or((&self.rules.agents, &self.rules.claude), |aside| {
                (&aside.agents, &aside.claude)
            });
        self.files.iter().filter(|file| writes(file.action)).count()
            + usize::from(agents != "unchanged")
            + usize::from(claude != "unchanged")
            + usize::from(
                self.aside
                    .as_ref()
                    .is_some_and(|aside| writes(aside.local.action)),
            )
            + self.hooks.iter().filter(|h| h.action == "install").count()
            + usize::from(
                self.unlazy
                    .as_ref()
                    .is_some_and(|u| matches!(u.action.as_str(), "install" | "replace")),
            )
            + usize::from(
                self.ci
                    .as_ref()
                    .is_some_and(|c| matches!(c.action.as_str(), "create" | "replace")),
            )
            + self.tool_steps.iter().filter(|s| !s.manual).count()
    }
    pub fn map_action(&self) -> &'static str {
        match self.map_state.as_str() {
            "unavailable" => "unavailable",
            "missing" => "build",
            "stale" => "refresh",
            _ if self.changes() > 0 => "refresh",
            _ => "fresh",
        }
    }
}

fn writes(action: FileAction) -> bool {
    matches!(
        action,
        FileAction::Create | FileAction::Replace | FileAction::Update
    )
}
