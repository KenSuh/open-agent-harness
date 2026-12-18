// Antigravity 어댑터: PATH 의 agy 나 문서에 적힌 기본 폴더의 agy 로 실행 없이 설치를 보고, 로그인 확인은 agy login --help 로 --status 지원을 확인한 뒤 agy login --status 종료 코드만 읽는다.
//! Antigravity (§4.2, [S11]): installed when `agy` resolves on `PATH` or in its documented default folder, with
//! the same lookup rules. Passive detection runs nothing, so there is no version line. Sign-in checks confirm
//! `--status` in `agy login --help` before running `agy login --status` (exit 0 signed in, exit 1 signed out),
//! dropping stdout and stderr so no account text is kept.

use super::adapters::{AgentAdapter, profile};
use super::capability::Os;
use super::cli::DEADLINE;
use super::detection::{Detection, SignIn, Status};
use super::probe::{Probe, Resolution, RunError};
use super::problem::{AgentError, Failure};
use super::steps::strip_ansi;
use crate::config::AgentId;
use crate::dto::display_path;
use crate::paths::{Env, user_home};
use std::path::PathBuf;

const COMMAND: &str = "agy";
const LOGIN_HELP_ARGS: &[&str] = &["login", "--help"];
const LOGIN_STATUS_ARGS: &[&str] = &["login", "--status"];

pub(crate) struct Antigravity;

/// The documented folder of `agy` outside `PATH` [S11]: `<home>/.local/bin`; on Windows `%LOCALAPPDATA%\agy\bin`.
pub(crate) fn default_folder(env: &Env, os: Os) -> Option<PathBuf> {
    match os {
        Os::Windows => env
            .var("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join("agy").join("bin")),
        Os::Macos | Os::Linux => user_home(env)
            .ok()
            .map(|home| home.join(".local").join("bin")),
    }
}

pub(crate) fn resolve(probe: &dyn Probe) -> Resolution {
    match super::resolve_agent_command(probe, COMMAND) {
        Resolution::Missing => match default_folder(probe.env(), probe.os()) {
            Some(folder) => probe.resolve_in(COMMAND, &folder),
            None => Resolution::Missing,
        },
        other => other,
    }
}

fn failed(args: &[&str], failure: Failure) -> AgentError {
    AgentError::ProbeFailed {
        command: format!("{COMMAND} {}", args.join(" ")),
        failure,
    }
}

fn supports_login_status(stdout: &str, stderr: &str) -> bool {
    let stdout = strip_ansi(stdout);
    let stderr = strip_ansi(stderr);
    stdout
        .lines()
        .chain(stderr.lines())
        .any(line_lists_status_flag)
}

fn line_lists_status_flag(line: &str) -> bool {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('-') {
        return false;
    }
    for token in trimmed.split_whitespace() {
        if !token.starts_with('-') {
            break;
        }
        if token.split(',').any(|flag| flag == "--status") {
            return true;
        }
        if !token.ends_with(',') {
            break;
        }
    }
    false
}

impl AgentAdapter for Antigravity {
    fn id(&self) -> AgentId {
        AgentId::Antigravity
    }

    fn detect(&self, probe: &dyn Probe) -> Detection {
        let env = probe.env();
        match resolve(probe) {
            Resolution::Missing => Detection::missing(self.id()),
            Resolution::UnsupportedShim { path, reason } => {
                let source = Some(display_path(env, &path));
                Detection::failed(
                    self.id(),
                    None,
                    source,
                    AgentError::UnsupportedShim { path, reason },
                )
            }
            Resolution::Found(program) => Detection::found(
                self.id(),
                Status::Ok,
                None,
                display_path(env, &program.source),
            ),
        }
    }

    fn sign_in(&self, probe: &dyn Probe, detection: &Detection) -> Result<SignIn, AgentError> {
        if detection.status != Status::Ok {
            return Ok(SignIn::Unknown);
        }
        let Resolution::Found(program) = resolve(probe) else {
            return Ok(SignIn::Unknown);
        };
        let help = match probe.run(&program, LOGIN_HELP_ARGS, DEADLINE) {
            Ok(output) => output,
            Err(RunError::Launch(reason)) => {
                return Err(failed(LOGIN_HELP_ARGS, Failure::Launch(reason)));
            }
            Err(RunError::TimedOut) => {
                return Err(failed(LOGIN_HELP_ARGS, Failure::TimedOut(DEADLINE)));
            }
        };
        match help.exit {
            Some(0) if supports_login_status(&help.stdout, &help.stderr) => {}
            Some(_) => return Ok(SignIn::Unknown),
            None => return Err(failed(LOGIN_HELP_ARGS, Failure::Exit(None))),
        }
        match probe.run(&program, LOGIN_STATUS_ARGS, DEADLINE) {
            Ok(output) => match output.exit {
                Some(0) => match super::steps::verify_affirmative_sign_in(
                    output.exit,
                    &output.stdout,
                    &output.stderr,
                ) {
                    super::steps::SignInEvidence::SignedIn => Ok(SignIn::SignedIn),
                    super::steps::SignInEvidence::SignedOut => Ok(SignIn::SignedOut {
                        login: profile(self.id()).login,
                    }),
                    super::steps::SignInEvidence::Unknown => Ok(SignIn::Unknown),
                },
                Some(1) => Ok(SignIn::SignedOut {
                    login: profile(self.id()).login,
                }),
                exit => Err(failed(LOGIN_STATUS_ARGS, Failure::Exit(exit))),
            },
            Err(RunError::Launch(reason)) => {
                Err(failed(LOGIN_STATUS_ARGS, Failure::Launch(reason)))
            }
            Err(RunError::TimedOut) => Err(failed(LOGIN_STATUS_ARGS, Failure::TimedOut(DEADLINE))),
        }
    }
}
