use super::{AuthorityError, unavailable};
use crate::paths::Env;
use crate::{proc, registry};
use std::path::{Path, PathBuf};
use std::time::Duration;

const GIT_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct Git {
    program: PathBuf,
    root: PathBuf,
    env: Env,
    pub(super) reference: String,
}

impl Git {
    pub(super) fn new(
        env: &Env,
        repository: &Path,
        reference: &str,
    ) -> Result<Self, AuthorityError> {
        let program = registry::host_git(env)
            .ok_or_else(|| unavailable(reference, "OAH_GIT_MISSING: git was not found on PATH"))?;
        Ok(Self {
            program,
            root: env.cwd().join(repository),
            env: read_only_env(env),
            reference: reference.into(),
        })
    }

    pub(super) fn unavailable(&self, problem: impl Into<String>) -> AuthorityError {
        unavailable(&self.reference, problem)
    }

    pub(super) fn run(
        &self,
        args: &[&str],
        limit: usize,
        input: Option<&[u8]>,
    ) -> Result<Vec<u8>, AuthorityError> {
        let mut argv = vec!["--no-pager", "--literal-pathspecs"];
        argv.extend_from_slice(args);
        let operation = args.first().copied().unwrap_or("plumbing");
        let out = proc::run_args_in(
            &self.env,
            &self.program,
            &argv,
            GIT_TIMEOUT,
            limit,
            Some(&self.root),
            input,
        )
        .map_err(|error| self.unavailable(format!("git {operation}: {error}")))?;
        if !out.status.success() {
            let detail = String::from_utf8_lossy(&out.stderr);
            return Err(self.unavailable(format!("git {operation} failed: {}", detail.trim())));
        }
        Ok(out.stdout)
    }
}

fn read_only_env(env: &Env) -> Env {
    let mut clean = env.clone();
    // Repository overrides and file-backed tracing would bypass the read view.
    for (name, _) in env.vars() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            clean.remove(name);
        }
    }
    for (name, value) in [
        ("GIT_NO_REPLACE_OBJECTS", "1"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_ALLOW_PROTOCOL", ""),
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_TRACE2", "0"),
        ("GIT_TRACE2_EVENT", "0"),
        ("GIT_TRACE2_PERF", "0"),
    ] {
        clean.set(name, value);
    }
    clean
}
