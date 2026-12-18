// 실제 확인 통로: 세션 환경의 PATH 에서 셸 없이 명령을 찾고 마감 시간 안에 실행하며, 설정한 명령은 PATH 찾기를 대신한다.
//! The production [`Probe`]: `proc`'s shell-free lookup and bounded run on the session's environment, and
//! [`Configured`], which puts a project's `[agents.<id>] command` in place of the `PATH` lookup
//! (v0.4:src/oah/models.py:203-218).

use super::capability::Os;
use super::probe::{Probe, Resolution, Resolved, RunError, RunOutput};
use crate::fsx::open_regular;
use crate::paths::Env;
use crate::proc::resolve::{Rule, resolve, resolve_in};
use crate::proc::tree::{TreeError, TreeRun, run_tree_quiet};
use crate::proc::{self, ProcError};
use crate::tasks::CancelToken;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::Path;
use std::time::Duration;

/// The most a version or status run may print on one stream.
const OUTPUT_LIMIT: usize = 256 * 1024;

/// Looks commands up on the `PATH` of `env` with this system's rule and runs them without a shell.
#[derive(Debug, Clone, Copy)]
pub struct SystemProbe<'a> {
    env: &'a Env,
    directory: Option<&'a Path>,
    output_limit: usize,
}

impl<'a> SystemProbe<'a> {
    pub fn new(env: &'a Env) -> SystemProbe<'a> {
        SystemProbe {
            env,
            directory: None,
            output_limit: OUTPUT_LIMIT,
        }
    }

    pub(crate) fn at_invocation_directory(env: &'a Env) -> SystemProbe<'a> {
        Self::in_directory(env, env.cwd())
    }

    pub(crate) fn in_directory(env: &'a Env, directory: &'a Path) -> SystemProbe<'a> {
        Self {
            directory: Some(directory),
            ..Self::new(env)
        }
    }

    pub(crate) fn with_output_limit(mut self, bytes: usize) -> Self {
        self.output_limit = bytes;
        self
    }

    fn run_program(
        &self,
        program: &Resolved,
        args: &[&str],
        deadline: Duration,
        input: Option<&[u8]>,
    ) -> Result<RunOutput, RunError> {
        let (command, all) = command_args(program, args)?;
        match proc::run_args_in(
            self.env,
            command,
            &all,
            deadline,
            self.output_limit,
            self.directory,
            input,
        ) {
            Ok(output) => Ok(decode_output(output)),
            Err(ProcError::Timeout) => Err(RunError::TimedOut),
            Err(ProcError::Spawn(error)) => Err(RunError::Launch(error.to_string())),
            Err(error) => Err(RunError::Launch(error.to_string())),
        }
    }
}

fn command_args<'a>(
    program: &'a Resolved,
    args: &[&'a str],
) -> Result<(&'a Path, Vec<&'a OsStr>), RunError> {
    let Some((first, fixed)) = program.argv.split_first() else {
        return Err(RunError::Launch(String::from("there is no program to run")));
    };
    let all = fixed
        .iter()
        .map(OsString::as_os_str)
        .chain(args.iter().copied().map(OsStr::new))
        .collect();
    Ok((Path::new(first), all))
}

fn decode_output(output: proc::Output) -> RunOutput {
    RunOutput {
        exit: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

impl Probe for SystemProbe<'_> {
    fn env(&self) -> &Env {
        self.env
    }

    fn os(&self) -> Os {
        Os::host()
    }

    fn resolve(&self, command: &str) -> Resolution {
        resolve(self.env, command, Rule::host())
    }

    fn resolve_in(&self, command: &str, folder: &Path) -> Resolution {
        resolve_in(self.env, folder, command, Rule::host())
    }

    fn run(
        &self,
        program: &Resolved,
        args: &[&str],
        deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        self.run_program(program, args, deadline, None)
    }

    fn run_with_input(
        &self,
        program: &Resolved,
        args: &[&str],
        input: &[u8],
        deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        self.run_program(program, args, deadline, Some(input))
    }

    fn run_installer(
        &self,
        program: &Resolved,
        args: &[&str],
        deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        let (program, args) = command_args(program, args)?;
        let vars: Vec<_> = self
            .env
            .vars()
            .map(|(name, value)| (name.to_os_string(), value.to_os_string()))
            .collect();
        let run = TreeRun {
            program,
            args: &args,
            env: &vars,
            cwd: self.directory.unwrap_or_else(|| self.env.cwd()),
            deadline,
            stdout_limit: self.output_limit,
            stderr_limit: self.output_limit,
            grace: Duration::from_secs(2),
        };
        run_tree_quiet(&run, &CancelToken::new())
            .map(decode_output)
            .map_err(|error| match error {
                TreeError::Timeout => RunError::TimedOut,
                _ => RunError::Launch("the installer process did not complete".to_owned()),
            })
    }

    fn exists(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok()
    }

    fn has_app_bundle(&self, path: &Path) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
        match self.os() {
            Os::Macos => {
                if !meta.is_dir() {
                    return false;
                }
                let plist_path = path.join("Contents").join("Info.plist");
                let Ok(plist_meta) = std::fs::symlink_metadata(&plist_path) else {
                    return false;
                };
                if plist_meta.file_type().is_symlink()
                    || !plist_meta.is_file()
                    || plist_meta.len() == 0
                {
                    return false;
                }
                let Some(plist) = self.read_file(&plist_path) else {
                    return false;
                };
                if !is_cursor_plist(&plist) {
                    return false;
                }
                let binary_path = path.join("Contents").join("MacOS").join("Cursor");
                std::fs::symlink_metadata(&binary_path).is_ok_and(|bin_meta| {
                    !bin_meta.file_type().is_symlink()
                        && bin_meta.is_file()
                        && bin_meta.len() > 0
                })
            }
            Os::Windows => {
                meta.is_file()
                    && meta.len() > 0
                    && path
                        .file_name()
                        .and_then(OsStr::to_str)
                        .is_some_and(|name| name.eq_ignore_ascii_case("Cursor.exe"))
            }
            Os::Linux => false,
        }
    }

    fn read_file(&self, path: &Path) -> Option<String> {
        let (file, metadata) = open_regular(path).ok()?;
        if metadata.len() > OUTPUT_LIMIT as u64 {
            return None;
        }
        let mut contents = String::new();
        (&file)
            .take(OUTPUT_LIMIT as u64 + 1)
            .read_to_string(&mut contents)
            .ok()?;
        if contents.len() > OUTPUT_LIMIT {
            return None;
        }
        Some(contents)
    }
}

/// A probe whose lookup of one agent's command name returns the project's configured command instead. A first
/// element with a `/` or `\` is a path, used as written (relative to the invocation folder); a bare name is looked
/// up on `PATH`. The rest of the command goes before every run's own arguments. Everything else is `inner`'s.
pub struct Configured<'a> {
    pub inner: &'a dyn Probe,
    /// The agent's own command name, which the configured command replaces.
    pub name: &'a str,
    pub command: &'a [String],
}

impl Probe for Configured<'_> {
    fn env(&self) -> &Env {
        self.inner.env()
    }

    fn os(&self) -> Os {
        self.inner.os()
    }

    fn resolve_in(&self, command: &str, folder: &Path) -> Resolution {
        if command == self.name && !self.command.is_empty() {
            Resolution::Missing
        } else {
            self.inner.resolve_in(command, folder)
        }
    }

    fn resolve(&self, command: &str) -> Resolution {
        let Some((first, rest)) = self.command.split_first().filter(|_| command == self.name)
        else {
            return self.inner.resolve(command);
        };
        let resolution = if first.contains(['/', '\\']) {
            literal(self.env(), first)
        } else {
            self.inner.resolve(first)
        };
        match resolution {
            Resolution::Found(mut program) => {
                program.argv.extend(rest.iter().map(OsString::from));
                Resolution::Found(program)
            }
            other => other,
        }
    }

    fn run(
        &self,
        program: &Resolved,
        args: &[&str],
        deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        self.inner.run(program, args, deadline)
    }

    fn run_installer(
        &self,
        program: &Resolved,
        args: &[&str],
        deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        self.inner.run_installer(program, args, deadline)
    }

    fn run_with_input(
        &self,
        program: &Resolved,
        args: &[&str],
        input: &[u8],
        deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        self.inner.run_with_input(program, args, input, deadline)
    }

    fn exists(&self, path: &Path) -> bool {
        self.inner.exists(path)
    }

    fn has_app_bundle(&self, path: &Path) -> bool {
        self.inner.has_app_bundle(path)
    }

    fn read_file(&self, path: &Path) -> Option<String> {
        self.inner.read_file(path)
    }
}

pub(super) fn is_cursor_plist(plist: &str) -> bool {
    let lower = plist.to_ascii_lowercase();
    lower.contains("com.todesktop.230313mzl4w4u92")
        || plist_string_value(plist, "CFBundleName")
            .is_some_and(|name| name.eq_ignore_ascii_case("cursor"))
        || plist_string_value(plist, "CFBundleIdentifier")
            .is_some_and(|id| id.to_ascii_lowercase().contains("cursor"))
}

pub(super) fn plist_string_value<'a>(plist: &'a str, key: &str) -> Option<&'a str> {
    let tag = format!("<key>{key}</key>");
    let after_key = plist.split_once(&tag)?.1;
    let after_open = after_key.split_once("<string>")?.1;
    let value = after_open.split_once("</string>")?.0.trim();
    (!value.is_empty()).then_some(value)
}

/// A configured path, made absolute against the invocation folder. A batch file is never launched, even when
/// configured, on any system (v0.4:src/oah/engines/proc.py `run_command`).
fn literal(env: &Env, first: &str) -> Resolution {
    let path = env.cwd().join(first);
    let lower = first.to_lowercase();
    if lower.ends_with(".bat") || lower.ends_with(".cmd") {
        return Resolution::UnsupportedShim {
            path,
            reason: String::from("batch files are never launched directly"),
        };
    }
    Resolution::Found(Resolved {
        argv: vec![path.clone().into_os_string()],
        source: path,
    })
}

#[cfg(test)]
#[path = "system_tests.rs"]
mod tests;
