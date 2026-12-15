// 프로젝트 도구 실행기 어댑터: 앱 실행 파일 옆에 설치된 oah-project-tools 를 정해진 Impact Map 동작으로만, 마감·취소·출력 상한 아래에서 돌리고, 답은 검증한 값으로만 돌려준다.
//! The bounded, cancellable adapter for the packaged project tools (`oah-project-tools`).
//!
//! The tool is a separate program, shipped beside the Desktop executable and pinned to the workspace version. This
//! module is the only place that starts it, and only for an explicit request: making a [`ProjectTools`] reads and
//! starts nothing, and no status card calls [`ProjectTools::impact`].
//!
//! What a call may do is fixed here, not by its caller:
//!
//! - Program. An absolute path to a file whose name starts with `oah-project-tools`: [`SIDECAR_NAME`] beside the
//!   app's own executable, or the copy a development build stages under a platform name. The app builds that
//!   path itself. Never a project path, a configured command or a name looked up on `PATH`.
//! - Version. `--version` must print exactly `oah-project-tools <VERSION>` before every action.
//! - Arguments. `impact status|refresh --root <root> [--git <git>]`, and `impact query` with the same options plus
//!   `--target <path|db_*:NAME> --offset <n> [--group <group>]`, and nothing else. Paths go as native strings.
//! - Environment. Cleared, then only the variables of [`PASSED`] from the session's environment, `PATH` reduced
//!   to its absolute entries outside the project (and only when no Git program is given), and `OAH_STATE_DIR`
//!   resolved the way [`crate::paths::locate_project`] resolves it, so the tool writes the map where the Impact
//!   Map card reads it. No key, loader, interpreter or other `GIT_*` variable reaches the tool.
//! - Folder. The tool's own folder, never the project.
//! - Limits. A deadline for each start, a byte cap on each stream and the task's cancellation, all enforced by
//!   [`crate::proc::tree`], which ends the tool's whole process tree before the call returns.
//! - Answer. One JSON object of schema 1 that names this tool, this action, this build and this project folder.
//!   Only checked values leave this module: states, counts, commit ids, a branch name and the tool's refusal code.
//!   Its free text, its absolute paths and its standard error do not.
//!
//! Stopping a refresh does not undo it. The tool replaces the map file in one step, so a stopped refresh has saved
//! either a complete map or none; [`RunnerError::Cancelled`] and [`RunnerError::TimedOut`] say when that is
//! possible. Nothing is remembered here, so the next status asks the tool again and reports what is there.

mod extensions;
#[cfg(any(target_os = "macos", windows))]
pub(super) use extensions::is_relative_note;
pub(crate) use extensions::{WikiJevDocument, WikiJevState};

#[cfg(any(not(any(target_os = "macos", windows)), all(test, unix)))]
use super::graph::{EDGE_LIMIT, GraphData, GraphState as WindowGraphState, NODE_LIMIT};
use crate::app::Ctx;
use crate::error::Coded;
#[cfg(windows)]
use crate::fsx::scratch::{OVERRIDE, ScratchDirectory, UNSAFE};
use crate::paths::Env;
use crate::proc::Output;
use crate::proc::tree::{TreeError, TreeRun, run_tree, run_tree_input};
use crate::tasks::{CancelToken, Progress, ProgressSink};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The file name of the tool beside the app's executable.
#[cfg(windows)]
pub const SIDECAR_NAME: &str = "oah-project-tools.exe";
/// The file name of the tool beside the app's executable.
#[cfg(not(windows))]
pub const SIDECAR_NAME: &str = "oah-project-tools";

/// The name the tool gives itself in `--version` and in every answer.
const RUNNER_NAME: &str = "oah-project-tools";
/// The answer schema this build reads.
const SCHEMA: u64 = 1;
/// The tool's exit code for a refusal: `ok` is false and `error.code` says why.
const EXIT_REFUSED: i32 = 69;
/// The most the tool prints for one answer (its own `OUTPUT_LIMIT`), and the newline after it.
const ANSWER_LIMIT: usize = (1 << 18) + 1;
const DATABASE_ANSWER_LIMIT: usize = ANSWER_LIMIT + (4 << 20);
/// The most `--version` may print.
const VERSION_LIMIT: usize = 4096;
/// The most the tool may write to standard error, which is never shown.
const STDERR_LIMIT: usize = 1 << 16;
/// How long a stopped tool may take to end by itself, removing the files it unpacked, before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// The steps of one call: the version check, then the action.
const STEPS: u32 = 2;

/// The variables the tool may see besides `PATH` and `OAH_STATE_DIR`, copied from the session's environment when
/// they are set there: where Git finds the user's own configuration, and where the tool unpacks itself and keeps
/// scratch files.
#[cfg(not(windows))]
const PASSED: &[&str] = &[
    "HOME",
    "XDG_CONFIG_HOME",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "TMPDIR",
];
/// The variables the tool may see besides `PATH` and `OAH_STATE_DIR`, copied from the session's environment when
/// they are set there: where Git finds the user's own configuration, where the tool unpacks itself and keeps
/// scratch files, and the system folder Windows programs need to start.
#[cfg(windows)]
const PASSED: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "SystemRoot",
    "XDG_CONFIG_HOME",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "TEMP",
    "TMP",
];

/// The deadline of each start. A one-file tool unpacks itself on every start, and a refresh may build the first
/// map of a large project; the tool bounds each Git call itself, and these bound the whole run.
#[derive(Debug, Clone, Copy)]
struct Deadlines {
    version: Duration,
    status: Duration,
    refresh: Duration,
}

const DEADLINES: Deadlines = Deadlines {
    version: Duration::from_secs(60),
    status: Duration::from_secs(5 * 60),
    refresh: Duration::from_secs(30 * 60),
};

/// What the Impact Map tool is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactAction {
    /// Read where the project's map stands. Changes nothing.
    Status,
    /// Build the first map, or bring the stored one up to date.
    Refresh,
    /// Read one bounded neighbourhood from the stored map. Changes nothing.
    Query,
    DatabaseGraph,
}

impl ImpactAction {
    /// The word on the tool's command line and in its answer.
    fn word(self) -> &'static str {
        match self {
            ImpactAction::Status => "status",
            ImpactAction::Refresh => "refresh",
            ImpactAction::Query => "query",
            ImpactAction::DatabaseGraph => "database-graph",
        }
    }

    /// The progress phase of a call.
    fn phase(self) -> &'static str {
        match self {
            ImpactAction::Status => "impact-status",
            ImpactAction::Refresh => "impact-refresh",
            ImpactAction::Query => "impact-query",
            ImpactAction::DatabaseGraph => "database-graph",
        }
    }
}

/// One Impact Map request.
///
/// `root` is the absolute project root the app or the CLI located and verified itself (`Project::root`), never
/// text from the renderer. `git` is an explicitly trusted, absolute Git program; without one the tool looks for
/// `git` on the reduced `PATH` and checks what it finds.
#[derive(Debug, Clone, Copy)]
pub struct ImpactRequest<'a> {
    pub action: ImpactAction,
    pub root: &'a Path,
    pub git: Option<&'a Path>,
}

/// Where a project's map stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MapState {
    Fresh,
    Stale,
    Missing,
    NoCommit,
    NotARepository,
    Unavailable,
}

/// What a call did to the stored map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Performed {
    None,
    Built,
    Refreshed,
}

/// The stored map: the commit it was made for, and how much uncommitted or unread work it carries.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MapSummary {
    /// The full commit id.
    pub commit: String,
    pub updated_at: Option<String>,
    pub files: Option<u64>,
    pub dirty: u64,
    pub untracked: u64,
    pub includes_uncommitted: bool,
    pub excluded_total: u64,
    pub sql_unparsed: u64,
}

/// What an existing graph file is worth for the current commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphState {
    Absent,
    Available,
    Stale,
    Unproven,
}

/// The graph file beside the map, which the tool reads and never builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct GraphSummary {
    pub state: GraphState,
    pub nodes: u64,
    pub edges: u64,
}

/// The tool's checked answer to one request.
///
/// A refusal is an answer too: `refusal` then holds the tool's `OAH_*` code (not a repository, no commit yet, an
/// unsupported Git, an unsafe repository setting, ...) and `state` what it could still tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactReply {
    pub action: ImpactAction,
    pub state: MapState,
    pub performed: Performed,
    /// How many files the refresh read again.
    pub changed: u64,
    /// The full id of the commit that is checked out, when there is one.
    pub head: Option<String>,
    pub branch: Option<String>,
    pub map: Option<MapSummary>,
    pub graph: Option<GraphSummary>,
    pub refusal: Option<String>,
}

/// Why the tool's answer cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyProblem {
    /// Not exactly one JSON object with the fields of an answer.
    Malformed,
    /// Another answer schema.
    Schema,
    /// Another tool or another action than the one asked for.
    Request,
    /// Another program or another version than this build's tool.
    Runner,
    /// Another folder than the project that was asked about.
    Root,
    /// The exit code, `ok` and `error` do not agree.
    Outcome,
    /// A value that cannot be right: a status that changed something, or an id or name of the wrong form.
    Value,
}

impl fmt::Display for ReplyProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ReplyProblem::Malformed => "it is not one answer of the expected form",
            ReplyProblem::Schema => "it uses another answer format",
            ReplyProblem::Request => "it answers another request",
            ReplyProblem::Runner => "it comes from another build of the tools",
            ReplyProblem::Root => "it is about another folder",
            ReplyProblem::Outcome => "its exit code and its result disagree",
            ReplyProblem::Value => "it holds a value that cannot be right",
        })
    }
}

/// How a run failed without an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The tool could not be started or watched.
    Io(io::ErrorKind),
    /// The tool ended with an exit code that is neither success nor a refusal, or was ended by a signal (`None`).
    Exit(Option<i32>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidecarRefusal {
    code: &'static str,
    message: &'static str,
}

impl SidecarRefusal {
    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn native_impact(code: &'static str) -> Self {
        let message = match code {
            "OAH_CONFIG_INVALID" => "Check the project's Impact Map settings.",
            "OAH_IMPACT_GIT_OUTPUT" => "Git returned unsupported Impact Map inputs.",
            "OAH_IMPACT_INPUT_LIMIT" => "The selected worktree exceeds the Impact Map read limits.",
            "OAH_IMPACT_SNAPSHOT_CHANGED" => "Retry when the worktree is stable.",
            "OAH_IMPACT_UNSAFE_INPUT" => {
                "The selected worktree uses unsupported Impact Map inputs."
            }
            _ => return Self::database_graph(code),
        };
        Self { code, message }
    }

    fn database_graph(code: &str) -> Self {
        const REFUSALS: &[(&str, &str)] = &[
            (
                "OAH_GIT_MISSING",
                "Install Git or add it to PATH to read the Impact Map.",
            ),
            (
                "OAH_NOT_A_REPO",
                "Git could not open the selected working tree.",
            ),
            (
                "OAH_PROJECT_TOOLS_GIT_LAYOUT",
                "Open a local Git working tree to read its Impact Map.",
            ),
            (
                "OAH_PROJECT_TOOLS_GIT_UNSUPPORTED",
                "The installed Git does not support this Impact Map operation.",
            ),
            (
                "OAH_PROJECT_TOOLS_GIT_UNTRUSTED",
                "OAH could not find a trusted Git executable.",
            ),
            (
                "OAH_PROJECT_TOOLS_ROOT_INVALID",
                "OAH could not open the selected project folder.",
            ),
            (
                "OAH_PROJECT_TOOLS_ROOT_MISMATCH",
                "Open the folder that contains the Git working tree.",
            ),
            (
                "OAH_PROJECT_TOOLS_UNSAFE_CONFIG",
                "Check the project's Git and Impact Map settings.",
            ),
            (
                "OAH_PROJECT_TOOLS_UNSAFE_STORE",
                "OAH could not verify the local Impact Map storage folder.",
            ),
            (
                "OAH_PROJECT_TOOLS_IO",
                "Check access to the project and its Impact Map storage folder.",
            ),
            (
                "OAH_PROJECT_TOOLS_INTERNAL",
                "The project tools could not prepare the Impact Map read.",
            ),
            (
                "OAH_IMPACT_GIT_TIMEOUT",
                "Git timed out while checking the Impact Map.",
            ),
            (
                "OAH_IMPACT_GIT_FAILED",
                "Git could not check the Impact Map.",
            ),
        ];
        let (code, message) = REFUSALS
            .iter()
            .copied()
            .find(|(known, _)| *known == code)
            .unwrap_or((
                "OAH_PROJECT_TOOLS_REFUSED",
                "The project tools refused to read the Impact Map.",
            ));
        Self { code, message }
    }
}

/// Why a project-tools call gave no answer. Every message is written here; none repeats the tool's own text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerError {
    /// The tool is not installed where the app looked: not an absolute path to a file whose name starts with
    /// `oah-project-tools`. Nothing was started.
    Unavailable,
    /// The installed tool did not report this build's exact version. No action was started.
    Version,
    #[cfg(windows)]
    Scratch,
    /// The project root or the Git program is not an absolute path. Nothing was started.
    Request,
    Cancelled {
        may_have_changed: bool,
    },
    /// The deadline passed and the tool's process tree was stopped. `may_have_changed` as for `Cancelled`.
    TimedOut {
        may_have_changed: bool,
    },
    /// The tool wrote more than a stream's cap and its process tree was stopped.
    Output,
    /// The tool could not be run to an answer.
    Failed(Failure),
    /// The tool answered, and the answer cannot be used.
    Reply(ReplyProblem),
    Refused(SidecarRefusal),
}

impl RunnerError {
    /// Whether the call ended because its task was cancelled.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, RunnerError::Cancelled { .. })
    }

    fn from_run(error: BundledRunError, may_have_changed: bool) -> RunnerError {
        #[cfg(windows)]
        let error = match error {
            BundledRunError::Process(error) => error,
            BundledRunError::Scratch => return RunnerError::Scratch,
        };
        #[cfg(not(windows))]
        let BundledRunError::Process(error) = error;
        match error {
            TreeError::Cancelled => RunnerError::Cancelled { may_have_changed },
            TreeError::Timeout => RunnerError::TimedOut { may_have_changed },
            TreeError::TooLarge => RunnerError::Output,
            TreeError::NotAbsolute => RunnerError::Unavailable,
            TreeError::Spawn(error) if error.kind() == io::ErrorKind::NotFound => {
                RunnerError::Unavailable
            }
            TreeError::Spawn(error) | TreeError::Wait(error) => {
                RunnerError::Failed(Failure::Io(error.kind()))
            }
        }
    }
}

impl From<ReplyProblem> for RunnerError {
    fn from(problem: ReplyProblem) -> RunnerError {
        RunnerError::Reply(problem)
    }
}

const CHECK_AGAIN: &str = "Changes may have been saved. Check the status again.";

impl Coded for RunnerError {
    fn code(&self) -> &'static str {
        match self {
            RunnerError::Unavailable => "OAH_PROJECT_TOOLS_UNAVAILABLE",
            RunnerError::Version => "OAH_PROJECT_TOOLS_VERSION",
            #[cfg(windows)]
            RunnerError::Scratch => UNSAFE,
            RunnerError::Request => "OAH_PROJECT_TOOLS_REQUEST",
            RunnerError::Cancelled { .. } => "OAH_PROJECT_TOOLS_CANCELLED",
            RunnerError::TimedOut { .. } => "OAH_PROJECT_TOOLS_TIMEOUT",
            RunnerError::Output => "OAH_PROJECT_TOOLS_OUTPUT",
            RunnerError::Failed(_) => "OAH_PROJECT_TOOLS_FAILED",
            RunnerError::Reply(_) => "OAH_PROJECT_TOOLS_REPLY",
            RunnerError::Refused(refusal) => refusal.code,
        }
    }

    fn message(&self) -> String {
        match self {
            RunnerError::Unavailable => {
                String::from("the project tools are not installed with this app")
            }
            RunnerError::Version => format!(
                "the installed project tools are not the ones of OAH {}",
                crate::VERSION
            ),
            #[cfg(windows)]
            RunnerError::Scratch => String::from(
                "could not use private scratch for the Windows project tools. Run oah doctor --scratch-only",
            ),
            RunnerError::Request => {
                String::from("the project folder or the Git program is not an absolute path")
            }
            RunnerError::Cancelled {
                may_have_changed: false,
            } => String::from("the project tools were stopped before they changed anything"),
            RunnerError::Cancelled {
                may_have_changed: true,
            } => format!("The operation was stopped. {CHECK_AGAIN}"),
            RunnerError::TimedOut {
                may_have_changed: false,
            } => String::from("the project tools did not finish in time and were stopped"),
            RunnerError::TimedOut {
                may_have_changed: true,
            } => format!("The operation timed out and was stopped. {CHECK_AGAIN}"),
            RunnerError::Output => {
                String::from("the project tools printed more than expected and were stopped")
            }
            RunnerError::Failed(Failure::Io(kind)) => {
                format!("the project tools could not be run ({kind})")
            }
            RunnerError::Failed(Failure::Exit(Some(code))) => {
                format!("the project tools ended with exit code {code}")
            }
            RunnerError::Failed(Failure::Exit(None)) => {
                String::from("the project tools were ended by a signal")
            }
            RunnerError::Reply(problem) => {
                format!("the project tools gave an answer OAH cannot use: {problem}")
            }
            RunnerError::Refused(refusal) => refusal.message.into(),
        }
    }
}

impl fmt::Display for RunnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for RunnerError {}

/// The installed project tools: the one program this module may start.
#[derive(Debug, Clone)]
pub struct ProjectTools {
    program: PathBuf,
    deadlines: Deadlines,
}

impl ProjectTools {
    /// The tools at `program`, the path the app built from the folder of its own executable. Reads and starts
    /// nothing: a missing tool is reported by the first call.
    pub fn new(program: impl Into<PathBuf>) -> ProjectTools {
        ProjectTools {
            program: program.into(),
            deadlines: DEADLINES,
        }
    }

    /// Whether a tool is installed at the path this was made with. Starts nothing, so a status card may ask.
    pub fn installed(&self) -> bool {
        self.folder().is_ok()
    }

    /// Runs one Impact Map action for `request.root` and returns the tool's checked answer.
    ///
    /// Progress goes to `ctx.progress` (phase `impact-status` or `impact-refresh`, steps 0 to 2 of 2). The call
    /// ends early when `ctx.cancel` is cancelled; the tool's process tree is stopped before it returns.
    pub fn impact(
        &self,
        ctx: &Ctx<'_>,
        request: &ImpactRequest<'_>,
    ) -> Result<ImpactReply, RunnerError> {
        self.impact_in(ctx.env, ctx.cancel, ctx.progress, request)
    }

    fn impact_in(
        &self,
        env: &Env,
        cancel: &CancelToken,
        progress: &dyn ProgressSink,
        request: &ImpactRequest<'_>,
    ) -> Result<ImpactReply, RunnerError> {
        self.impact_with(env, cancel, progress, request, &[])
            .map(|(reply, _)| reply)
    }

    /// Reads one page of the stored map's rows for one target: a file relative to the project or a `db_*:` entity.
    /// Read only, like a status; the tool's answer is checked like any other, then every value of its page.
    pub fn impact_query(
        &self,
        ctx: &Ctx<'_>,
        request: &QueryRequest<'_>,
    ) -> Result<ImpactQueryReply, RunnerError> {
        let offset = request.offset.to_string();
        let mut extra = vec![
            OsStr::new("--target"),
            OsStr::new(request.target),
            OsStr::new("--offset"),
            OsStr::new(&offset),
        ];
        if let Some(group) = request.group {
            extra.extend([OsStr::new("--group"), OsStr::new(group.word())]);
        }
        let (reply, output) = self.impact_with(
            ctx.env,
            ctx.cancel,
            ctx.progress,
            &ImpactRequest {
                action: ImpactAction::Query,
                root: request.root,
                git: request.git,
            },
            &extra,
        )?;
        let query = read_query(&output, request, reply.refusal.is_some())?;
        Ok(ImpactQueryReply { reply, query })
    }

    #[cfg(any(not(any(target_os = "macos", windows)), all(test, unix)))]
    pub(crate) fn database_graph(
        &self,
        ctx: &Ctx<'_>,
        root: &Path,
    ) -> Result<GraphData, RunnerError> {
        let (reply, output) = self.impact_with(
            ctx.env,
            ctx.cancel,
            ctx.progress,
            &ImpactRequest {
                action: ImpactAction::DatabaseGraph,
                root,
                git: None,
            },
            &[],
        )?;
        if let Some(code) = reply.refusal {
            return Err(RunnerError::Refused(SidecarRefusal::database_graph(&code)));
        }
        match reply.state {
            MapState::Missing | MapState::NoCommit | MapState::NotARepository => {
                Ok(GraphData::unavailable(WindowGraphState::Missing))
            }
            MapState::Fresh | MapState::Stale => {
                #[derive(Deserialize)]
                struct DatabaseAnswer {
                    database_graph: GraphData,
                }
                let data = serde_json::from_slice::<DatabaseAnswer>(&output.stdout)
                    .map_err(|_| ReplyProblem::Malformed)?
                    .database_graph;
                let state_agrees = match data.state {
                    WindowGraphState::Ready => {
                        reply.state == MapState::Fresh && !data.nodes.is_empty()
                    }
                    WindowGraphState::Empty => {
                        reply.state == MapState::Fresh
                            && data.nodes.is_empty()
                            && data.edges.is_empty()
                    }
                    WindowGraphState::Stale => reply.state == MapState::Stale,
                    _ => false,
                };
                if !state_agrees || data.nodes.len() > NODE_LIMIT || data.edges.len() > EDGE_LIMIT {
                    return Err(ReplyProblem::Value.into());
                }
                Ok(data)
            }
            MapState::Unavailable => Err(ReplyProblem::Value.into()),
        }
    }

    fn impact_with(
        &self,
        env: &Env,
        cancel: &CancelToken,
        progress: &dyn ProgressSink,
        request: &ImpactRequest<'_>,
        extra: &[&OsStr],
    ) -> Result<(ImpactReply, Output), RunnerError> {
        let ImpactRequest { action, root, git } = *request;
        if !root.is_absolute() || git.is_some_and(|git| !git.is_absolute()) {
            return Err(RunnerError::Request);
        }
        let folder = self.folder()?;
        let vars = tool_env(env, root, git.is_none());
        let step = |done| {
            progress.progress(Progress {
                phase: action.phase(),
                done,
                total: Some(STEPS),
            });
        };
        let before_start = |cancel: &CancelToken| match cancel.is_cancelled() {
            true => Err(RunnerError::Cancelled {
                may_have_changed: false,
            }),
            false => Ok(()),
        };

        step(0);
        self.check_version(folder, &vars, cancel)?;

        step(1);
        before_start(cancel)?;
        let mut args = vec![
            OsStr::new("impact"),
            OsStr::new(action.word()),
            OsStr::new("--root"),
            root.as_os_str(),
        ];
        if let Some(git) = git {
            args.extend([OsStr::new("--git"), git.as_os_str()]);
        }
        args.extend_from_slice(extra);
        let (deadline, changes, answer_limit) = match action {
            ImpactAction::Status | ImpactAction::Query => {
                (self.deadlines.status, false, ANSWER_LIMIT)
            }
            ImpactAction::Refresh => (self.deadlines.refresh, true, ANSWER_LIMIT),
            ImpactAction::DatabaseGraph => (self.deadlines.status, false, DATABASE_ANSWER_LIMIT),
        };
        let output = self
            .start(folder, &vars, &args, deadline, answer_limit, cancel)
            .map_err(|error| RunnerError::from_run(error, changes))?;
        let reply = read_answer(action, root, &output)?;
        step(STEPS);
        Ok((reply, output))
    }

    /// The folder of the installed tool, or `Unavailable` for any other path. Starts nothing.
    fn folder(&self) -> Result<&Path, RunnerError> {
        let named = self
            .program
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with(RUNNER_NAME));
        match self.program.parent() {
            Some(folder) if named && self.program.is_absolute() && self.program.is_file() => {
                Ok(folder)
            }
            _ => Err(RunnerError::Unavailable),
        }
    }

    fn start(
        &self,
        folder: &Path,
        vars: &[(OsString, OsString)],
        args: &[&OsStr],
        deadline: Duration,
        stdout_limit: usize,
        cancel: &CancelToken,
    ) -> Result<Output, BundledRunError> {
        run_bundled(
            &TreeRun {
                program: &self.program,
                args,
                env: vars,
                cwd: folder,
                deadline,
                stdout_limit,
                stderr_limit: STDERR_LIMIT,
                grace: STOP_GRACE,
            },
            cancel,
            &[],
        )
    }
}

enum BundledRunError {
    Process(TreeError),
    #[cfg(windows)]
    Scratch,
}

fn run_bundled(
    run: &TreeRun<'_>,
    cancel: &CancelToken,
    input: &[u8],
) -> Result<Output, BundledRunError> {
    let execute = |spec: &TreeRun<'_>| {
        let output = if input.is_empty() {
            run_tree(spec, cancel)
        } else {
            run_tree_input(spec, cancel, input)
        };
        output.map_err(BundledRunError::Process)
    };
    #[cfg(windows)]
    {
        let selected = run
            .env
            .iter()
            .find(|(name, _)| name == OVERRIDE)
            .map(|(_, value)| value.as_os_str());
        let scratch = ScratchDirectory::create(selected).map_err(|_| BundledRunError::Scratch)?;
        let mut env = run.env.to_vec();
        env.retain(|(name, _)| name != OVERRIDE && name != "TEMP" && name != "TMP");
        for name in ["TEMP", "TMP"] {
            env.push((
                OsString::from(name),
                scratch.environment_path().as_os_str().to_owned(),
            ));
        }
        execute(&TreeRun { env: &env, ..*run })
    }
    #[cfg(not(windows))]
    execute(run)
}

/// The tool's whole environment for a request about `root`.
fn tool_env(env: &Env, root: &Path, with_path: bool) -> Vec<(OsString, OsString)> {
    let set = |name: &str| env.var(name).filter(|value| !value.is_empty());
    let mut vars: Vec<(OsString, OsString)> = PASSED
        .iter()
        .filter_map(|name| Some((OsString::from(name), set(name)?.to_os_string())))
        .collect();
    #[cfg(windows)]
    if let Some(path) = env.var(OVERRIDE) {
        vars.push((OsString::from(OVERRIDE), path.to_os_string()));
    }
    if with_path && let Some(path) = set("PATH").and_then(|path| path_outside(path, root)) {
        vars.push((OsString::from("PATH"), path));
    }
    if let Some(state) = set("OAH_STATE_DIR").map(Path::new) {
        let state = match state.is_absolute() {
            true => state.to_path_buf(),
            false => env.cwd().join(state),
        };
        vars.push((OsString::from("OAH_STATE_DIR"), state.into_os_string()));
    }
    vars
}

/// `path` with only its absolute entries outside the project, in their order; `None` when none is left. The tool
/// looks for `git` there and checks again what it finds.
pub(super) fn path_outside(path: &OsStr, root: &Path) -> Option<OsString> {
    let real_root = fs::canonicalize(root).ok();
    let inside = |entry: &Path| {
        entry.starts_with(root)
            || match (fs::canonicalize(entry), &real_root) {
                (Ok(real), Some(real_root)) => real.starts_with(real_root),
                // An entry that cannot be resolved holds no program; it is judged by its text alone.
                _ => false,
            }
    };
    let kept: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|entry| entry.is_absolute() && !inside(entry))
        .collect();
    match kept.is_empty() {
        true => None,
        false => std::env::join_paths(kept).ok(),
    }
}

/// The fields this module reads from the tool's answer. Everything else in it is ignored and never passed on.
#[derive(Deserialize)]
struct Answer {
    tool: Option<String>,
    action: Option<String>,
    ok: bool,
    state: MapState,
    performed: Performed,
    changed: u64,
    root: String,
    branch: Option<String>,
    head: Option<String>,
    map: Option<MapSummary>,
    graph: Option<GraphSummary>,
    runner: AnswerRunner,
    error: Option<AnswerError>,
}

#[derive(Deserialize)]
struct AnswerRunner {
    name: String,
    version: String,
}

#[derive(Deserialize)]
struct AnswerError {
    code: String,
}

/// Checks the finished run of `action` for `root` and turns its answer into a reply.
fn read_answer(
    action: ImpactAction,
    root: &Path,
    output: &Output,
) -> Result<ImpactReply, RunnerError> {
    let refused = match output.status.code() {
        Some(0) => false,
        Some(EXIT_REFUSED) => true,
        code => return Err(RunnerError::Failed(Failure::Exit(code))),
    };
    let document: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|_| ReplyProblem::Malformed)?;
    if !document.is_object() {
        return Err(ReplyProblem::Malformed.into());
    }
    if document.get("schema").and_then(serde_json::Value::as_u64) != Some(SCHEMA) {
        return Err(ReplyProblem::Schema.into());
    }
    let answer = Answer::deserialize(document).map_err(|_| ReplyProblem::Malformed)?;
    if answer.tool.as_deref() != Some("impact") || answer.action.as_deref() != Some(action.word()) {
        return Err(ReplyProblem::Request.into());
    }
    if answer.runner.name != RUNNER_NAME || answer.runner.version != crate::VERSION {
        return Err(ReplyProblem::Runner.into());
    }
    if !same_folder(Path::new(&answer.root), root) {
        return Err(ReplyProblem::Root.into());
    }
    let refusal = match (refused, answer.ok, answer.error) {
        (false, true, None) => None,
        (true, false, Some(error)) if is_code(&error.code) => Some(error.code),
        _ => return Err(ReplyProblem::Outcome.into()),
    };
    let changed_by_status = action != ImpactAction::Refresh
        && (answer.performed != Performed::None || answer.changed != 0);
    let commits = answer
        .head
        .iter()
        .chain(answer.map.iter().map(|map| &map.commit));
    if changed_by_status
        || !commits.into_iter().all(|id| is_commit_id(id))
        || !answer.branch.as_deref().is_none_or(is_branch)
    {
        return Err(ReplyProblem::Value.into());
    }
    Ok(ImpactReply {
        action,
        state: answer.state,
        performed: answer.performed,
        changed: answer.changed,
        head: answer.head,
        branch: answer.branch,
        map: answer.map,
        graph: answer.graph,
        refusal,
    })
}

/// Whether the answer's root is the folder that was asked about: the same text (a refusal repeats the argument),
/// or the same folder once links and letter case are resolved (an answer names the folder it found).
fn same_folder(answered: &Path, asked: &Path) -> bool {
    answered == asked
        || matches!(
            (fs::canonicalize(answered), fs::canonicalize(asked)),
            (Ok(answered), Ok(asked)) if answered == asked
        )
}

/// An `OAH_*` code as the tool writes them.
fn is_code(code: &str) -> bool {
    code.len() <= 64
        && code.strip_prefix("OAH_").is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        })
}

/// A full commit id: 40 (SHA-1) or 64 (SHA-256) lowercase hexadecimal digits.
pub(crate) fn is_commit_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64)
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

// ---------------------------------------------------------------------------------------------------------------
// One neighbourhood of the stored map
// ---------------------------------------------------------------------------------------------------------------

/// The rows of one page, at most. The tool prints its own page size, which must not be larger.
pub const QUERY_PAGE_MAX: u64 = 200;
/// The longest query target, row path or entity, in characters.
pub const QUERY_TARGET_MAX: usize = 1024;
const QUERY_TEXT_MAX: usize = 400;
const QUERY_NAMES_MAX: usize = 20;

/// Which rows a page holds: confirmed bindings (pin, exec), links, or uncertain mentions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueryGroup {
    Confirmed,
    Linked,
    Possible,
}

impl QueryGroup {
    fn word(self) -> &'static str {
        match self {
            QueryGroup::Confirmed => "confirmed",
            QueryGroup::Linked => "linked",
            QueryGroup::Possible => "possible",
        }
    }
}

/// One query: `root` as for [`ImpactRequest`], and a target that core checked before.
#[derive(Debug, Clone, Copy)]
pub struct QueryRequest<'a> {
    pub root: &'a Path,
    pub git: Option<&'a Path>,
    pub target: &'a str,
    pub offset: u64,
    pub group: Option<QueryGroup>,
}

/// How strongly a row is bound to the target, in OAH's order: pin and exec are confirmed, link is a deterministic
/// reference, mention is uncertain evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueryBinding {
    Pin,
    Exec,
    Link,
    Mention,
}

/// The map layer a row comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueryLayer {
    Gates,
    Lexical,
    Db,
    Wiki,
    Graph,
    Cochange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueryTargetKind {
    File,
    DbTable,
    DbRoutine,
    DbGrant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueryLayerState {
    Available,
    None,
    Invalid,
    Unavailable,
}

/// One row of a page. `source` is relative to the project; `entity` a `db_*:` name the detail refers to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct QueryRow {
    pub id: String,
    pub binding: QueryBinding,
    pub layer: QueryLayer,
    pub kind: String,
    pub source: String,
    pub line: Option<u64>,
    pub detail: String,
    pub score: u64,
    #[serde(default)]
    pub entity: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
pub struct QueryCounts {
    pub pin: u64,
    pub exec: u64,
    pub link: u64,
    pub mention: u64,
}

/// A name the lexical layer did not search because too many files share it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct QueryAmbiguous {
    pub name: String,
    pub files: u64,
}

/// Why the stored map does not answer as current.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueryMapReason {
    Missing,
    Unreadable,
    OlderFormat,
    /// Another OAH version or other settings made the map; it is not read until it is rebuilt.
    ToolChanged,
    DigestMismatch,
    /// The map was made for another worktree; it is not read.
    OtherWorktree,
    /// The checkout moved on since the map was made; its rows still answer, labelled stale.
    Changed,
}

/// What the answer covers, and what it could not.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct QueryCoverage {
    pub map: MapState,
    #[serde(default)]
    pub map_reason: Option<QueryMapReason>,
    pub graph: GraphState,
    pub gates: QueryLayerState,
    pub gate_count: u64,
    pub db: QueryLayerState,
    pub history: u64,
    pub ambiguous: Vec<QueryAmbiguous>,
    pub ambiguous_total: u64,
    pub excluded_total: u64,
    pub sql_unparsed: u64,
    pub complete: bool,
}

/// One checked page of a neighbourhood.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct QueryResult {
    /// The map's own spelling of the target.
    pub target: String,
    pub kind: QueryTargetKind,
    /// Whether the map knows the target.
    pub known: bool,
    /// Why an entity is not known (`OAH_IMPACT_UNKNOWN_ENTITY`, `OAH_IMPACT_DB_UNAVAILABLE`).
    pub refusal: Option<String>,
    pub file_kind: Option<String>,
    /// Distinct rows in every group, and in the asked group.
    pub total: u64,
    pub matched: u64,
    pub offset: u64,
    pub page: u64,
    pub group: Option<QueryGroup>,
    pub counts: QueryCounts,
    pub layers: BTreeMap<QueryLayer, u64>,
    pub rows: Vec<QueryRow>,
    pub coverage: QueryCoverage,
    /// The exact list the page was cut from (the stored map's digests and every row, live gate and graph rows
    /// included); `None` when no map answered. A later page with another id must not be added to this one's rows.
    #[serde(default)]
    pub map_id: Option<String>,
}

/// A query's reply: the checked answer, and its page when the tool did not refuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactQueryReply {
    pub reply: ImpactReply,
    pub query: Option<QueryResult>,
}

/// Text that may be shown: at most `limit` characters, none of them a control character.
fn shown_text(text: &str, limit: usize) -> bool {
    text.chars().count() <= limit && !text.chars().any(char::is_control)
}

/// A path relative to the project, as the map writes it: never absolute and never above the project.
fn relative_path(path: &str) -> bool {
    let drive = path.as_bytes().get(1) == Some(&b':');
    !path.is_empty()
        && shown_text(path, QUERY_TARGET_MAX)
        && !path.starts_with(['/', '\\'])
        && !drive
        && !path.split(['/', '\\']).any(|part| part == "..")
}

/// A `db_table:`, `db_routine:` or `db_grant:` entity.
fn entity_name(text: &str) -> bool {
    ["db_table:", "db_routine:", "db_grant:"]
        .iter()
        .any(|prefix| {
            text.strip_prefix(prefix)
                .is_some_and(|name| !name.trim().is_empty())
        })
        && shown_text(text, QUERY_TARGET_MAX)
}

/// A file kind word such as `code`, `migration` or `gate`.
fn kind_word(word: &str) -> bool {
    (1..=32).contains(&word.len())
        && word
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
}

fn read_query(
    output: &Output,
    request: &QueryRequest<'_>,
    refused: bool,
) -> Result<Option<QueryResult>, RunnerError> {
    let document: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|_| ReplyProblem::Malformed)?;
    let value = document
        .get("query")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    if value.is_null() {
        return match refused {
            true => Ok(None),
            false => Err(ReplyProblem::Malformed.into()),
        };
    }
    let query = QueryResult::deserialize(value).map_err(|_| ReplyProblem::Malformed)?;
    validate_query(&query, request.offset, request.group)?;
    Ok(Some(query))
}

pub(crate) fn validate_query(
    query: &QueryResult,
    offset: u64,
    group: Option<QueryGroup>,
) -> Result<(), RunnerError> {
    let target_ok = match query.kind {
        QueryTargetKind::File => relative_path(&query.target),
        _ => entity_name(&query.target),
    };
    let rows_ok = query.rows.iter().all(|row| {
        shown_text(&row.id, QUERY_TARGET_MAX + 64)
            && kind_word(&row.kind)
            && relative_path(&row.source)
            && shown_text(&row.detail, QUERY_TEXT_MAX)
            && row.entity.as_deref().is_none_or(entity_name)
    });
    let mut ids = std::collections::BTreeSet::new();
    let unique = query.rows.iter().all(|row| ids.insert(row.id.as_str()));
    let names_ok = query.coverage.ambiguous.len() <= QUERY_NAMES_MAX
        && query
            .coverage
            .ambiguous
            .iter()
            .all(|item| shown_text(&item.name, QUERY_TEXT_MAX));
    let counted = query.counts.pin + query.counts.exec + query.counts.link + query.counts.mention;
    if !target_ok
        || !rows_ok
        || !unique
        || !names_ok
        || query.offset != offset
        || query.group != group
        || query.page == 0
        || query.page > QUERY_PAGE_MAX
        || query.rows.len() as u64 > query.page
        || query.matched > query.total
        || counted != query.total
        || !query.refusal.as_deref().is_none_or(is_code)
        || !query.file_kind.as_deref().is_none_or(kind_word)
        || !query.map_id.as_deref().is_none_or(map_id)
    {
        return Err(ReplyProblem::Value.into());
    }
    Ok(())
}

/// A map identity: `sha256:` and 64 lowercase hex digits.
fn map_id(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// A branch name that can be shown: not empty, not overlong, and without control characters.
fn is_branch(name: &str) -> bool {
    !name.is_empty() && name.len() <= 1024 && !name.chars().any(char::is_control)
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
