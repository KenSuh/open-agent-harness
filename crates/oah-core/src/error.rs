// 공통 오류: 모듈별 오류를 하나의 Error 로 묶고, 화면과 CLI 가 함께 쓰는 {code, message, hint} 로 바꾼다.
//! The one error type core operations return, and its serialized form `{code, message, hint}` (§2.4, C3).
//!
//! Module errors keep their own types; [`Error`] wraps them, one variant per module. Every variant has a stable
//! `OAH_*` code through [`Coded`]. [`Error::to_dto`] writes the home folder as `~` in the message, so no full user
//! path crosses IPC; [`hint_for`] provides the default hints for error codes.

use crate::agents::AgentError;
use crate::app::ReviewFailed;
use crate::config::ConfigError;
use crate::fsx::FsxError;
use crate::fsx::skill_publish::PublishError;
use crate::paths::{Env, PathsError};
use crate::plan::PlanError;
use crate::project::ProjectError;
use crate::project_tools::wiki::WikiError;
use crate::review::StoreError;
use crate::review::delivery::DeliveryError;
use crate::rules::RulesError;
use crate::supervisor::SupervisorError;
use crate::tasks::{Cancelled, TaskError};
use crate::workflow::WorkflowError;
use serde::Serialize;
use std::fmt;
use std::sync::Arc;

/// The codes M1-S1, M1-S2, M1-S3 and M2-S1 add (CONTRACTS C16).
pub mod codes {
    /// A task of the same kind and subject is already running.
    pub const TASK_BUSY: &str = "OAH_TASK_BUSY";
    /// The task stopped at a cancellation check before it published anything. Shown as the `cancelled` state.
    pub const TASK_CANCELLED: &str = "OAH_TASK_CANCELLED";
    /// A basis of a change plan moved, at the initial preflight or later.
    pub const PLAN_STALE: &str = "OAH_PLAN_STALE";
    /// The CLI copy failed before publishing; the previous copy, or none, is still in place.
    pub const CLI_COPY_FAILED: &str = "OAH_CLI_COPY_FAILED";
    /// The chosen path is not a folder.
    pub const PROJECT_NOT_FOLDER: &str = "OAH_PROJECT_NOT_FOLDER";
    /// An agent's detection or sign-in command could not launch, timed out or exited with an error (M1-S2).
    pub const AGENT_PROBE_FAILED: &str = "OAH_AGENT_PROBE_FAILED";
    /// A Windows batch file OAH does not launch: not an npm shim it can map to `node` (v0.4.0 code, M1-S2).
    pub const UNSUPPORTED_BATCH_SHIM: &str = "OAH_UNSUPPORTED_BATCH_SHIM";
    /// The program found under an agent's command name does not report itself as that agent (M1-S2).
    pub const AGENT_UNIDENTIFIED: &str = "OAH_AGENT_UNIDENTIFIED";
    /// Warning: a section and a section it lists in `independent_of` are done by the same agent (M2-S1, v0.4.0's
    /// code). It never blocks.
    pub const REVIEW_NOT_INDEPENDENT: &str = "OAH_REVIEW_NOT_INDEPENDENT";
    /// The config was saved and the rules re-sync was refused; the reason follows and *Sync now* is offered (M2-S1).
    pub const RULES_NOT_SYNCED: &str = "OAH_RULES_NOT_SYNCED";
    /// A Team Workflow or rules operation needs an open project (M2-S1).
    pub const PROJECT_NOT_OPEN: &str = "OAH_PROJECT_NOT_OPEN";
    pub const PROJECT_CHANGED: &str = "OAH_PROJECT_CHANGED";
    /// An assignment names a section that is not in `sections.order` (M2-S1).
    pub const SECTION_UNKNOWN: &str = "OAH_SECTION_UNKNOWN";
    /// A preset that does not exist or names an agent that is not installed here (M2-S1).
    pub const PRESET_UNAVAILABLE: &str = "OAH_PRESET_UNAVAILABLE";
    /// No answer from a host of the network table: no connection, an unresolved name or a missed deadline (M1-S3).
    pub const NET_OFFLINE: &str = "OAH_NET_OFFLINE";
    /// A host of the network table refused more requests for now; the message names the retry time (M1-S3).
    pub const NET_RATE_LIMITED: &str = "OAH_NET_RATE_LIMITED";
    /// An answer was larger than the call's byte limit (M1-S3).
    pub const NET_TOO_LARGE: &str = "OAH_NET_TOO_LARGE";
    /// A stored review or snapshot file OAH cannot use; it is never repaired or reset (v0.4.0 code, M1-S3).
    pub const SKILL_STATE_CORRUPT: &str = "OAH_SKILL_STATE_CORRUPT";
    pub const SKILL_APPROVAL_REQUIRED: &str = "OAH_SKILL_APPROVAL_REQUIRED";
    /// Supervisor is disabled by `--no-supervisor`, `OAH_NO_SUPERVISOR=1`, or config.
    pub const SUP_DISABLED: &str = "OAH_SUP_DISABLED";
    /// Supervisor daemon could not bind lock/IPC or failed readiness handshake.
    pub const SUP_START_FAILED: &str = "OAH_SUP_START_FAILED";
    /// Local Supervisor IPC peer failed UID/SID/PID/socket-ownership verification.
    pub const SUP_IPC_UNAUTHENTICATED: &str = "OAH_SUP_IPC_UNAUTHENTICATED";
    /// Supervisor daemon reached its concurrent IPC connection limit.
    pub const SUP_IPC_OVERLOADED: &str = "OAH_SUP_IPC_OVERLOADED";
    /// Running Supervisor daemon version differs from CLI binary while workers are still active.
    pub const SUP_VERSION_DRIFT: &str = "OAH_SUP_VERSION_DRIFT";
    /// `oah supervisor stop` refused because managed workers are active (use `--force`).
    pub const SUP_WORKERS_ACTIVE: &str = "OAH_SUP_WORKERS_ACTIVE";
    /// Unknown Supervisor `worker_id`.
    pub const SUP_WORKER_NOT_FOUND: &str = "OAH_SUP_WORKER_NOT_FOUND";
    /// Requested engine is missing, not signed in, or has no spawn adapter.
    pub const SUP_ENGINE_UNAVAILABLE: &str = "OAH_SUP_ENGINE_UNAVAILABLE";
    /// Spawn or check-in requires an active lease for `task`.
    pub const SUP_LEASE_MISSING: &str = "OAH_SUP_LEASE_MISSING";
    /// Requested write scope overlaps another active worker's lease scope.
    pub const SUP_SCOPE_CONFLICT: &str = "OAH_SUP_SCOPE_CONFLICT";
    /// Worker modified or staged paths outside its bound lease scope.
    pub const SUP_SCOPE_VIOLATION: &str = "OAH_SUP_SCOPE_VIOLATION";
    /// Managed rules drifted under `strict_rules = true`.
    pub const SUP_RULES_DRIFT: &str = "OAH_SUP_RULES_DRIFT";
    /// Forbidden `context-mode` `PreToolUse` hook detected (violates Option A).
    pub const SUP_CONTEXT_MODE_HOOK_FORBIDDEN: &str = "OAH_SUP_CONTEXT_MODE_HOOK_FORBIDDEN";
    /// Worker exceeded stall silence threshold without output or heartbeat.
    pub const SUP_WORKER_STALLED: &str = "OAH_SUP_WORKER_STALLED";
    /// `oah_evidence_check` detected missing or invalid gate/raw evidence.
    pub const SUP_EVIDENCE_INCOMPLETE: &str = "OAH_SUP_EVIDENCE_INCOMPLETE";
    /// Supervisor IPC request was malformed or violated bounds.
    pub const SUP_INVALID_REQUEST: &str = "OAH_SUP_INVALID_REQUEST";
    /// Supervisor concurrency limit reached.
    pub const SUP_LIMIT_REACHED: &str = "OAH_SUP_LIMIT_REACHED";
    /// Supervisor I/O or IPC transport failure.
    pub const SUP_IO: &str = "OAH_SUP_IO";
}

/// A failure with a stable code and a message for a person.
pub trait Coded {
    fn code(&self) -> &'static str;
    fn message(&self) -> String;
}

pub(crate) fn python_utf8_error(data: &[u8], error: std::str::Utf8Error) -> String {
    let start = error.valid_up_to();
    let byte = data[start];
    let (length, reason) = match error.error_len() {
        None => (data.len() - start, "unexpected end of data"),
        Some(1) if !(0xc2..=0xf4).contains(&byte) => (1, "invalid start byte"),
        Some(length) => (length, "invalid continuation byte"),
    };
    let location = if length == 1 {
        format!("byte 0x{byte:02x} in position {start}")
    } else {
        format!("bytes in position {start}-{}", start + length - 1)
    };
    format!("'utf-8' codec can't decode {location}: {reason}")
}

/// Every failure a core operation can return.
#[derive(Debug)]
pub enum Error {
    Paths(PathsError),
    Fsx(FsxError),
    Config(ConfigError),
    Task(TaskError),
    Plan(PlanError),
    Project(ProjectError),
    Agents(AgentError),
    Rules(RulesError),
    ProjectSkill(ProjectSkillError),
    /// An install in an agent's user-level skill folder was refused or failed.
    UserSkill(UserSkillError),
    ProjectTools(crate::project_tools::runner::RunnerError),
    Workflow(WorkflowError),
    /// A skill review that ended without an outcome, with the upstream cause behind it (M1-S3).
    Review(ReviewFailed),
    /// The review store under `OAH_HOME/state` could not be read or written (M1-S3).
    ReviewStore(StoreError),
    SkillDelivery(DeliveryError),
    /// A Project Wiki action was refused or stopped; every path in it is relative to the project.
    Wiki(WikiError),
    /// A Built-in Supervisor daemon, IPC, or worker supervision failure.
    Supervisor(SupervisorError),
}

/// The serialized error: `code` is stable, `message` and `hint` are English text for a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorDto {
    pub code: String,
    pub message: String,
    pub hint: Option<String>,
}

impl Error {
    /// The serialized form, with the home folder written as `~` in the message.
    pub fn to_dto(&self, env: &Env) -> ErrorDto {
        let code = self.code();
        let hint = match self {
            Error::ReviewStore(StoreError::WriteTooLarge { .. }) => {
                Some("Reduce the size of the skill folder or its metadata, then review it again.")
            }
            Error::UserSkill(error) => error.hint(),
            _ => hint_for(code),
        };
        ErrorDto {
            code: code.to_string(),
            message: crate::dto::display_text(env, &self.message()),
            hint: hint.map(str::to_string),
        }
    }

    /// Whether this is the stop of a cancelled task.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Error::Task(TaskError::Cancelled))
            || matches!(self, Error::ProjectTools(error) if error.is_cancelled())
    }
}

/// The hint shown under a message, for the codes that have one.
pub fn hint_for(code: &str) -> Option<&'static str> {
    Some(match code {
        codes::TASK_BUSY => "Wait for the running task to finish, or cancel it, then try again.",
        codes::PLAN_STALE => {
            "Files changed after the plan was made. Review the new plan, then apply it again."
        }
        codes::CLI_COPY_FAILED => {
            "Check the hook CLI status in Desktop. Select Retry CLI setup to try again."
        }
        codes::PROJECT_NOT_FOLDER => "Choose a folder, not a file.",
        codes::AGENT_PROBE_FAILED => {
            "Run the agent's command in a terminal to see what is wrong, then refresh."
        }
        codes::UNSUPPORTED_BATCH_SHIM => {
            "Install the tool's native executable, or configure an explicit command such as \
             [\"node.exe\", \"<path to the script>\"] in .oah/config.toml."
        }
        codes::AGENT_UNIDENTIFIED => {
            "Another program uses this name. Fix PATH, or set the agent's command in .oah/config.toml."
        }
        codes::REVIEW_NOT_INDEPENDENT => {
            "Assign a different agent to one of the two sections, or switch the rule off. This only warns."
        }
        codes::RULES_NOT_SYNCED => {
            "The assignment is saved. Fix the reason shown, then use Sync now or run `oah rules sync`."
        }
        codes::PROJECT_NOT_OPEN => "Open a project folder first.",
        codes::PROJECT_CHANGED => "Open the intended project and repeat the action.",
        "OAH_SKILL_HOME_SCOPE" | "OAH_SKILL_PATH_UNSAFE" => {
            "Open an ordinary local project folder and review the skill there."
        }
        "OAH_SKILL_HOME_UNVERIFIED" => "Check that your home and project folders are accessible.",
        "OAH_SKILL_FS_UNSUPPORTED" => "Choose an APFS or fixed local NTFS project folder.",
        "OAH_SKILL_PAYLOAD_INVALID" | "OAH_SKILL_SOURCE_MISMATCH" | "OAH_SKILL_REVISION_STALE" => {
            "Refresh Installed, then review the skill from its source again."
        }
        "OAH_SKILL_REVIEW_MISSING" | "OAH_SKILL_REVIEW_INVALID" | "OAH_SKILL_INSTALL_BLOCKED" => {
            "Review the skill again under the current project policy."
        }
        "OAH_SKILL_APPROVAL_REQUIRED" => "Read and acknowledge the warnings for this review.",
        "OAH_SKILL_RECEIPT_INVALID" | "OAH_SKILL_ACQUISITION_CHANGED" => {
            "Refresh Installed and check the local skill and its original review."
        }
        "OAH_SKILL_DESTINATION_OCCUPIED" => "Check the skill already present at this destination.",
        "OAH_SKILL_WRITER_BUSY" => "Wait for the other skill operation to finish, then try again.",
        "OAH_SKILL_TRANSACTION_PENDING" | "OAH_SKILL_RECOVERY_REQUIRED" => {
            "Retry the same confirmed change to resume publication."
        }
        "OAH_SKILL_MOVED_UNVERIFIED" => {
            "Inspect the skill folder and .oah/project-skills-v1 before retrying."
        }
        "OAH_SKILL_FS_IO" => "Check access to the project folder, then try again.",
        codes::SECTION_UNKNOWN => "Add the section id to sections.order in .oah/config.toml first.",
        codes::PRESET_UNAVAILABLE => {
            "Install the agents the preset names, or assign each section by hand."
        }
        "OAH_CONFIG_UPGRADE_REQUIRED" => {
            "Read the upgrade warning, then save again with its approval. Nothing was written."
        }
        "OAH_AGENT_DEPLOY_ONLY" => {
            "Cursor receives the rules but cannot take a section; choose another agent."
        }
        "OAH_RULES_BLOCK_TOO_LARGE" | "OAH_RULES_BUDGET" => {
            "Shorten the text named in the message, then sync again. AGENTS.md was not changed."
        }
        "OAH_RULES_LINK" => "Replace the link with a regular file, then sync again.",
        "OAH_RULES_MARKER_BROKEN" | "OAH_RULES_MARKER_DUPLICATE" => {
            "Fix the marker lines by hand, then sync again. Nothing was written."
        }
        "OAH_RULES_NEWER" => "Upgrade OAH; this block was written by a newer version.",
        "OAH_RULES_ENCODING" => "Save the file as UTF-8, then sync again.",
        "OAH_RULES_VERIFY" => "Refresh to read the files again, then sync again.",
        "OAH_RULES_DRIFT" => "Run Sync now or `oah rules sync` to restore the managed text.",
        "OAH_PROJECT_MISSING" => "Check that the folder still exists, then open it again.",
        "OAH_HOME_UNAVAILABLE" => "Set OAH_HOME, or make sure the home folder is set.",
        "OAH_GIT_MISSING" => "Install Git or add it to PATH, then open the folder again.",
        "OAH_CONFIG_INVALID" => "Fix the file, or remove it to use the defaults.",
        "OAH_CONFIG_CHANGED" => "The file changed while OAH was saving it. Try again.",
        "OAH_CONFIG_KEY_NOT_OWNED" => "OAH changes only its own settings.",
        "OAH_FILE_BUSY" => {
            "Another OAH window or command is writing this file. Try again in a moment."
        }
        "OAH_FILE_IO" => "Check that the folder exists and that you have access to it.",
        "OAH_FILE_UNVERIFIED" => "Refresh to read the file again.",
        codes::NET_OFFLINE => "Check the internet connection, then try again.",
        codes::NET_RATE_LIMITED => {
            "Wait until the time in the message, or set GITHUB_TOKEN or GH_TOKEN in the environment OAH starts \
             from, then try again."
        }
        codes::NET_TOO_LARGE => "The repository or one of its files is larger than OAH reviews.",
        codes::SKILL_STATE_CORRUPT => {
            "Move the named file aside; OAH never repairs it, and the next review starts that record again."
        }
        "OAH_SKILL_SOURCE_UNSUPPORTED" => {
            "Give a public GitHub repository as OWNER/REPO and the skill folder inside it."
        }
        "OAH_WIKI_AMBIGUOUS" => "Choose one of the folders listed, then preview again.",
        "OAH_WIKI_MISSING" => {
            "Create the folder, or correct dir under [wiki] in .oah/config.toml, then check again."
        }
        "OAH_WIKI_PLAN_BLOCKED" | "OAH_WIKI_COPY_OVERLAP" => {
            "Resolve what the preview lists, then preview again. Nothing was written."
        }
        "OAH_WIKI_PATH_UNSAFE" | "OAH_WIKI_DIR_INVALID" => {
            "Use a real folder inside the project, not a link, then check again."
        }
        "OAH_WIKI_FS_UNSUPPORTED" | "OAH_WIKI_HOME_SCOPE" => {
            "Open an ordinary project folder on a local APFS or fixed NTFS volume."
        }
        "OAH_WIKI_ACCESS_DENIED" | "OAH_WIKI_IO" => {
            "Check access to the project folder, then preview again."
        }
        "OAH_WIKI_STOPPED" => "Preview again to finish; the files already written are kept.",
        "OAH_SKILL_REVIEW_FAILED" => {
            "Check that the repository is public and the folder holds a SKILL.md, then review again."
        }
        codes::SUP_DISABLED => {
            "Remove --no-supervisor / OAH_NO_SUPERVISOR or enable [supervisor] in config to run the Supervisor."
        }
        codes::SUP_START_FAILED => {
            "Check $OAH_HOME/supervisor/daemon.log and local socket/pipe permissions, then retry `oah supervisor start`."
        }
        codes::SUP_IPC_UNAUTHENTICATED => {
            "Ensure the Supervisor socket/pipe and daemon are owned by the current user with private permissions."
        }
        codes::SUP_IPC_OVERLOADED => {
            "The Supervisor daemon reached its concurrent IPC connection limit. Wait briefly or run `oah supervisor stop --force` to restart it."
        }
        codes::SUP_VERSION_DRIFT => {
            "Wait for active workers to finish or run `oah supervisor stop --force` to restart the daemon on the current binary."
        }
        codes::SUP_WORKERS_ACTIVE => {
            "Wait for active managed workers to finish, or pass `--force` to terminate them and stop the Supervisor."
        }
        codes::SUP_WORKER_NOT_FOUND => {
            "Run `oah supervisor status` to list active and recent worker IDs."
        }
        codes::SUP_ENGINE_UNAVAILABLE => {
            "Install and sign in to the requested engine, or omit --engine to select an available signed-in engine."
        }
        codes::SUP_LEASE_MISSING => {
            "Start a lease for this task with `oah start` before spawning or checking in a worker."
        }
        codes::SUP_SCOPE_CONFLICT => {
            "Narrow the worker's lease scope or wait for the conflicting write worker to finish."
        }
        codes::SUP_SCOPE_VIOLATION => {
            "Revert or move out-of-scope edits, or renew the lease with an expanded scope."
        }
        codes::SUP_RULES_DRIFT => {
            "Run `oah rules sync` to restore managed rules blocks before spawning under strict_rules."
        }
        codes::SUP_CONTEXT_MODE_HOOK_FORBIDDEN => {
            "Remove the context-mode PreToolUse hook to comply with Option A before retrying."
        }
        codes::SUP_WORKER_STALLED => {
            "Inspect the worker with `oah supervisor inspect <worker_id>` or stop it with `oah supervisor kill <worker_id>`."
        }
        codes::SUP_EVIDENCE_INCOMPLETE => {
            "Run the required verification commands and record raw evidence before finishing."
        }
        codes::SUP_INVALID_REQUEST => "Check the request parameters and bounds, then try again.",
        codes::SUP_LIMIT_REACHED => {
            "Wait for an active worker to finish or raise [supervisor] max_concurrent_workers (up to 64)."
        }
        codes::SUP_IO => "Check local filesystem and Supervisor IPC access, then try again.",
        _ => return None,
    })
}

impl Coded for Error {
    fn code(&self) -> &'static str {
        match self {
            Error::Paths(error) => error.code(),
            Error::Fsx(error) => error.code(),
            Error::Config(error) => error.code(),
            Error::Task(error) => error.code(),
            Error::Plan(error) => error.code(),
            Error::Project(error) => error.code(),
            Error::Agents(error) => error.code(),
            Error::Rules(error) => Coded::code(error),
            Error::ProjectSkill(error) => error.code(),
            Error::UserSkill(error) => error.code(),
            Error::ProjectTools(error) => error.code(),
            Error::Workflow(error) => error.code(),
            Error::Review(error) => error.code(),
            Error::ReviewStore(error) => error.code(),
            Error::SkillDelivery(error) => error.code(),
            Error::Wiki(error) => error.code(),
            Error::Supervisor(error) => error.code(),
        }
    }

    fn message(&self) -> String {
        match self {
            Error::Paths(error) => error.message().to_string(),
            Error::Fsx(error) => fsx_message(error),
            Error::Config(error) => error.message().to_string(),
            Error::Task(error) => Coded::message(error),
            Error::Plan(error) => Coded::message(error),
            Error::Project(error) => Coded::message(error),
            Error::Agents(error) => Coded::message(error),
            Error::Rules(error) => Coded::message(error),
            Error::ProjectSkill(error) => error.message(),
            Error::UserSkill(error) => error.message(),
            Error::ProjectTools(error) => Coded::message(error),
            Error::Workflow(error) => Coded::message(error),
            Error::Review(error) => error.message(),
            Error::ReviewStore(error) => error.message(),
            Error::SkillDelivery(error) => error.message(),
            Error::Wiki(error) => Coded::message(error),
            Error::Supervisor(error) => Coded::message(error),
        }
    }
}

/// An fsx error's text without its leading code.
fn fsx_message(error: &FsxError) -> String {
    let text = error.to_string();
    text.strip_prefix(error.code())
        .and_then(|rest| rest.strip_prefix(": "))
        .unwrap_or(&text)
        .to_string()
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Review(error) => error
                .cause
                .as_ref()
                .map(|cause| cause as &(dyn std::error::Error + 'static)),
            Error::ReviewStore(error) => Some(error),
            Error::SkillDelivery(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PathsError> for Error {
    fn from(error: PathsError) -> Self {
        Error::Paths(error)
    }
}

impl From<FsxError> for Error {
    fn from(error: FsxError) -> Self {
        Error::Fsx(error)
    }
}

impl From<ConfigError> for Error {
    fn from(error: ConfigError) -> Self {
        Error::Config(error)
    }
}

impl From<TaskError> for Error {
    fn from(error: TaskError) -> Self {
        Error::Task(error)
    }
}

impl From<crate::project_tools::runner::RunnerError> for Error {
    fn from(error: crate::project_tools::runner::RunnerError) -> Self {
        Error::ProjectTools(error)
    }
}

impl From<Cancelled> for Error {
    fn from(_: Cancelled) -> Self {
        Error::Task(TaskError::Cancelled)
    }
}

impl From<PlanError> for Error {
    fn from(error: PlanError) -> Self {
        Error::Plan(error)
    }
}

impl From<ProjectError> for Error {
    fn from(error: ProjectError) -> Self {
        Error::Project(error)
    }
}

impl From<AgentError> for Error {
    fn from(error: AgentError) -> Self {
        Error::Agents(error)
    }
}

impl From<RulesError> for Error {
    fn from(error: RulesError) -> Self {
        Error::Rules(error)
    }
}

impl From<WikiError> for Error {
    fn from(error: WikiError) -> Self {
        Error::Wiki(error)
    }
}

impl From<WorkflowError> for Error {
    fn from(error: WorkflowError) -> Self {
        Error::Workflow(error)
    }
}

impl From<SupervisorError> for Error {
    fn from(error: SupervisorError) -> Self {
        Error::Supervisor(error)
    }
}

#[derive(Debug, Clone)]
pub enum ProjectSkillError {
    NoProject,
    ProjectChanged,
    HomeScope,
    HomeUnverified,
    /// The review was checked under another license list than this project's.
    LicensePolicy,
    Publish(Arc<PublishError>),
}

impl Coded for ProjectSkillError {
    fn code(&self) -> &'static str {
        match self {
            Self::NoProject => codes::PROJECT_NOT_OPEN,
            Self::ProjectChanged => codes::PROJECT_CHANGED,
            Self::HomeScope => "OAH_SKILL_HOME_SCOPE",
            Self::HomeUnverified => "OAH_SKILL_HOME_UNVERIFIED",
            Self::LicensePolicy => "OAH_SKILL_INSTALL_BLOCKED",
            Self::Publish(error) => error.code(),
        }
    }

    fn message(&self) -> String {
        use PublishError as Publish;

        let detail = match self {
            Self::NoProject => "Open a project to apply a reviewed skill.",
            Self::ProjectChanged => "The selected project changed.",
            Self::HomeScope => "The home folder cannot be used for a project skill install.",
            Self::HomeUnverified => "OAH could not distinguish the project from your home folder.",
            Self::LicensePolicy => {
                "This review used another license list than this project's. Review the skill again with this project open to install it here."
            }
            Self::Publish(error) => match error.as_ref() {
                Publish::Unsupported => "This filesystem cannot publish project skills safely.",
                Publish::UnsafePath => "The skill destination contains an unsafe path component.",
                Publish::UntrustedDirectory(_)
                | Publish::AtDestination { .. }
                | Publish::BundledRecovery { .. } => {
                    return error.to_string();
                }
                Publish::InvalidPayload => {
                    "The reviewed files could not be used for this destination."
                }
                Publish::InvalidReceipt => "The original skill acquisition could not be verified.",
                Publish::Occupied => "A skill already occupies this project destination.",
                Publish::Changed => "The project destination or installed skill changed on disk.",
                Publish::StaleRevision => "The expected skill revision is no longer installed.",
                Publish::SourceMismatch => "The new review must match the original GitHub source.",
                Publish::SharedConfirmationRequired => {
                    "Confirm removal for every agent that shares this skill folder."
                }
                Publish::Busy => "Another OAH operation is writing project skills.",
                Publish::Pending => "An earlier confirmed skill operation is still pending.",
                Publish::Recovery { .. } => {
                    "OAH kept the previous skill under .oah/project-skills-v1."
                }
                Publish::MovedUnverified { path } => {
                    return format!(
                        "OAH could not verify the skill directory after a move. Inspect {}.",
                        path.display()
                    );
                }
                Publish::Io(_) => "OAH could not access the project skill files.",
            },
        };
        detail.to_owned()
    }
}

impl From<PublishError> for ProjectSkillError {
    fn from(error: PublishError) -> Self {
        Self::Publish(Arc::new(error))
    }
}

impl From<ProjectSkillError> for Error {
    fn from(error: ProjectSkillError) -> Self {
        Self::ProjectSkill(error)
    }
}

/// A refused or failed install in an agent's user-level skill folder in the home folder. The codes are the
/// project install's; the texts and hints name the user skills folder instead of a project.
#[derive(Debug, Clone)]
pub enum UserSkillError {
    HomeUnverified,
    /// The review was checked under another license list than OAH's default one, which user skills use.
    LicensePolicy,
    Publish(Arc<PublishError>),
}

impl UserSkillError {
    /// The hint shown under the message: the home folder's, else the code's usual hint.
    pub fn hint(&self) -> Option<&'static str> {
        if let Self::LicensePolicy = self {
            return Some(
                "Your user skills use OAH's default license list whatever project is open.",
            );
        }
        Some(match self.code() {
            "OAH_SKILL_HOME_UNVERIFIED" | "OAH_SKILL_FS_IO" => {
                "Check that your home folder is accessible, then try again."
            }
            "OAH_SKILL_PATH_UNSAFE" => {
                "Check the owner and permissions of the named directory and use plain directories for your skill paths."
            }
            "OAH_SKILL_FS_UNSUPPORTED" => {
                "Keep your home folder on APFS or a fixed local NTFS drive."
            }
            "OAH_SKILL_DESTINATION_OCCUPIED" => {
                "OAH never replaces a skill it did not install. Check the existing skill in Installed."
            }
            "OAH_SKILL_MOVED_UNVERIFIED" => {
                "Inspect the skill folder and ~/.oah/user-skills-v1 before retrying."
            }
            code => return hint_for(code),
        })
    }
}

impl Coded for UserSkillError {
    fn code(&self) -> &'static str {
        match self {
            Self::HomeUnverified => "OAH_SKILL_HOME_UNVERIFIED",
            Self::LicensePolicy => "OAH_SKILL_INSTALL_BLOCKED",
            Self::Publish(error) => error.code(),
        }
    }

    fn message(&self) -> String {
        use PublishError as Publish;

        let detail = match self {
            Self::HomeUnverified => "OAH could not find your home folder.",
            Self::LicensePolicy => {
                "This review used another license list than your user skills, which follow OAH's default list. Review the skill again with no project open to install it here."
            }
            Self::Publish(error) => match error.as_ref() {
                Publish::Unsupported => "This filesystem cannot publish user skills safely.",
                Publish::UnsafePath => {
                    "The user skills folder contains a link or another unsafe path component."
                }
                Publish::UntrustedDirectory(error) => {
                    return format!(
                        "The user skill path failed its ownership or access check at {}: {}.",
                        error.path().display(),
                        error.detail()
                    );
                }
                Publish::AtDestination { path, cause } => {
                    return match cause.as_ref() {
                        Publish::Occupied => format!(
                            "A skill already occupies {}. OAH did not change it.",
                            path.display()
                        ),
                        Publish::Changed => format!(
                            "The destination changed during installation at {}. Check it before retrying.",
                            path.display()
                        ),
                        other => format!("OAH could not prepare {} ({other}).", path.display()),
                    };
                }
                Publish::BundledRecovery { .. } => {
                    return format!(
                        "The starter install stopped. {error}. Retry only a vacant destination with --target claude or --target codex."
                    );
                }
                Publish::InvalidPayload => {
                    "The reviewed files could not be used for this destination."
                }
                Publish::InvalidReceipt => "The original skill acquisition could not be verified.",
                Publish::Occupied => {
                    "A skill folder with this name already exists in the user skills folder. OAH did not change it."
                }
                Publish::Changed => "The user skills folder or installed skill changed on disk.",
                Publish::StaleRevision => "The expected skill revision is no longer installed.",
                Publish::SourceMismatch => "The new review must match the original GitHub source.",
                Publish::SharedConfirmationRequired => {
                    "Confirm removal for every agent that shares this skill folder."
                }
                Publish::Busy => "Another OAH operation is writing user skills.",
                Publish::Pending => "An earlier confirmed skill operation is still pending.",
                Publish::Recovery { .. } => {
                    "OAH kept the previous skill under ~/.oah/user-skills-v1."
                }
                Publish::MovedUnverified { path } => {
                    return format!(
                        "OAH could not verify the skill directory after a move. Inspect {}.",
                        path.display()
                    );
                }
                Publish::Io(_) => "OAH could not access the user skill files.",
            },
        };
        detail.to_owned()
    }
}

impl From<PublishError> for UserSkillError {
    fn from(error: PublishError) -> Self {
        Self::Publish(Arc::new(error))
    }
}

impl From<UserSkillError> for Error {
    fn from(error: UserSkillError) -> Self {
        Self::UserSkill(error)
    }
}

impl From<PublishError> for Error {
    fn from(error: PublishError) -> Self {
        ProjectSkillError::from(error).into()
    }
}

impl From<ReviewFailed> for Error {
    fn from(error: ReviewFailed) -> Self {
        Error::Review(error)
    }
}

impl From<StoreError> for Error {
    fn from(error: StoreError) -> Self {
        Error::ReviewStore(error)
    }
}

impl From<DeliveryError> for Error {
    fn from(error: DeliveryError) -> Self {
        match error {
            DeliveryError::Store(error) => Error::ReviewStore(error),
            refusal @ (DeliveryError::ReviewMissing
            | DeliveryError::InvalidReview(_)
            | DeliveryError::Blocked(_)
            | DeliveryError::UnsupportedTarget(_)
            | DeliveryError::IncompatibleTarget(_)
            | DeliveryError::ApprovalRequired) => Error::SkillDelivery(refusal),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Env, Error, StoreError, codes};

    #[test]
    fn oversized_review_refusal_has_a_size_hint_with_the_existing_code() {
        let state = tempfile::tempdir().expect("state");
        let env = Env::new(state.path()).expect("test environment");
        let path = state.path().join("reviews").join("record.json");
        let refusal = Error::from(StoreError::WriteTooLarge {
            path: path.clone(),
            limit: 1_048_576,
        })
        .to_dto(&env);
        let corruption = Error::from(StoreError::Corrupt {
            path,
            detail: "is larger than 1048576 bytes".to_string(),
        })
        .to_dto(&env);

        assert_eq!(refusal.code, codes::SKILL_STATE_CORRUPT);
        assert_eq!(corruption.code, refusal.code);
        assert!(refusal.message.contains("1048576-byte storage limit"));
        assert!(refusal.message.contains("No files were published"));
        assert!(refusal.hint.unwrap().contains("Reduce the size"));
        assert!(
            corruption
                .hint
                .unwrap()
                .contains("Move the named file aside")
        );
    }
}
