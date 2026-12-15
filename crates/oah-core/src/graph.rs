use crate::paths::{Env, PathsError, PathsErrorKind, git_worktree_root};
use crate::proc::resolve::{Resolution, Rule, resolve};
use crate::proc::tree::{TreeError, TreeRun, run_tree_with_timeout_output};
use crate::tasks::CancelToken;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

const REPORT: &str = "graphify-out/GRAPH_REPORT.md";

#[derive(Clone, Copy)]
pub enum Action {
    Update,
    Query,
    Path,
    Explain,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::Update => "update",
            Self::Query => "query",
            Self::Path => "path",
            Self::Explain => "explain",
        }
    }

    pub fn deadline(self) -> Duration {
        Duration::from_secs(match self {
            Self::Update => 3600,
            Self::Query | Self::Path | Self::Explain => 600,
        })
    }
}

pub struct Graph<'a> {
    env: &'a Env,
    root: PathBuf,
}

pub struct ResultOutput {
    pub exit: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub enum Error {
    Paths(PathsError),
    NotARepo(PathBuf),
    ToolMissing,
    UnsupportedShim { path: PathBuf, reason: String },
    ReportMissing,
    ReadReport(io::Error),
    Execute { action: &'static str, cause: String },
}

impl Error {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::ReportMissing | Self::ReadReport(_) | Self::Execute { .. } => 1,
            Self::Paths(_)
            | Self::NotARepo(_)
            | Self::ToolMissing
            | Self::UnsupportedShim { .. } => 69,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Paths(error) if error.kind() == PathsErrorKind::GitMissing => {
                f.write_str("OAH_GIT_MISSING: git was not found on PATH")
            }
            Self::Paths(error) => error.fmt(f),
            Self::NotARepo(path) => write!(
                f,
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                path.display()
            ),
            Self::ToolMissing => f.write_str(
                "OAH_GRAPH_UNAVAILABLE: graphify is not installed. Install it with `uv tool install graphifyy`, then run `oah graph update` to build the graph. Everything else in oah works without it.",
            ),
            Self::UnsupportedShim { path, reason } => write!(
                f,
                "OAH_UNSUPPORTED_BATCH_SHIM: {}: {reason}. Install the tool's native executable, or configure an explicit command such as [\"node.exe\", \"<path to the script>\"] in .oah/config.toml.",
                path.display()
            ),
            Self::ReportMissing => write!(
                f,
                "OAH_GRAPH_NO_REPORT: {REPORT} does not exist yet. Run `oah graph update` to build the graph, then retry."
            ),
            Self::ReadReport(error) => write!(f, "OAH_GRAPH_NO_REPORT: cannot read {REPORT}: {error}"),
            Self::Execute { action, cause } => write!(f, "OAH_GRAPH_EXEC: graphify {action} failed: {cause}"),
        }
    }
}

impl std::error::Error for Error {}

impl<'a> Graph<'a> {
    pub fn open(env: &'a Env) -> Result<Self, Error> {
        let not_a_repo = || Error::NotARepo(env.cwd().to_path_buf());
        let root = match git_worktree_root(env, env.cwd()) {
            Ok(Some(root)) => root,
            Ok(None) => return Err(not_a_repo()),
            Err(error) if error.kind() == PathsErrorKind::GitProbeFailed => {
                return Err(not_a_repo());
            }
            Err(error) => return Err(Error::Paths(error)),
        };
        Ok(Self { env, root })
    }

    pub fn report(&self) -> Result<Vec<u8>, Error> {
        match std::fs::read(self.root.join(REPORT)) {
            Ok(bytes) => Ok(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.graphify_argv()?;
                Err(Error::ReportMissing)
            }
            Err(error) => Err(Error::ReadReport(error)),
        }
    }

    pub fn run(
        &self,
        action: Action,
        extra: &[OsString],
        deadline: Duration,
    ) -> Result<ResultOutput, Error> {
        let argv = self.graphify_argv()?;
        let [program, prefix @ ..] = argv.as_slice() else {
            return Err(Error::Execute {
                action: action.name(),
                cause: "no executable was resolved".to_owned(),
            });
        };
        let mut args: Vec<_> = prefix.iter().map(OsString::as_os_str).collect();
        args.push(OsStr::new(action.name()));
        if matches!(action, Action::Update) && extra.is_empty() {
            args.push(OsStr::new("."));
        } else {
            args.extend(extra.iter().map(OsString::as_os_str));
        }
        let run = TreeRun {
            program: Path::new(program),
            args: &args,
            env: &self
                .env
                .vars()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect::<Vec<_>>(),
            cwd: &self.root,
            deadline,
            stdout_limit: usize::MAX,
            stderr_limit: usize::MAX,
            grace: Duration::ZERO,
        };
        let mut timeout_output = [Vec::new(), Vec::new()];
        match run_tree_with_timeout_output(&run, &CancelToken::new(), &mut timeout_output) {
            Ok(output) => Ok(ResultOutput {
                exit: Some(exit_status(output.status)),
                stdout: output.stdout,
                stderr: output.stderr,
            }),
            Err(TreeError::Timeout) => {
                let [stdout, stderr] = timeout_output;
                Ok(ResultOutput {
                    exit: None,
                    stdout,
                    stderr,
                })
            }
            Err(error) => Err(Error::Execute {
                action: action.name(),
                cause: match error {
                    TreeError::Spawn(error) | TreeError::Wait(error) => error.to_string(),
                    TreeError::NotAbsolute => "the executable path is not absolute".to_owned(),
                    TreeError::Cancelled => "the process was cancelled".to_owned(),
                    TreeError::TooLarge => "the process printed more than expected".to_owned(),
                    TreeError::Timeout => unreachable!("timeout preserves output"),
                },
            }),
        }
    }

    fn graphify_argv(&self) -> Result<Vec<OsString>, Error> {
        match resolve(self.env, "graphify", Rule::host()) {
            Resolution::Found(found) => Ok(found.argv),
            Resolution::Missing => Err(Error::ToolMissing),
            Resolution::UnsupportedShim { path, reason } => {
                Err(Error::UnsupportedShim { path, reason })
            }
        }
    }
}

fn exit_status(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|signal| -signal))
            .unwrap_or(69)
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(69)
    }
}
