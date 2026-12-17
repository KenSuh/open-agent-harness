use super::{AuthorityError, unavailable};
use crate::paths::Env;
use crate::{proc, registry};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const GLOBAL_ARGS: [&str; 2] = ["--no-pager", "--literal-pathspecs"];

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
        let mut argv = Vec::from(GLOBAL_ARGS);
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
        );
        self.checked_output(operation, out)
    }

    pub(super) fn cat_batch<'a>(
        &self,
        mode: &str,
        oids: impl Iterator<Item = &'a str>,
        limit: usize,
        deadline: Instant,
    ) -> Result<Vec<u8>, AuthorityError> {
        let mut input = Vec::new();
        for oid in oids {
            input.extend_from_slice(oid.as_bytes());
            input.push(b'\n');
        }
        if input.is_empty() {
            return Ok(Vec::new());
        }
        let time_left = deadline.saturating_duration_since(Instant::now());
        if time_left.is_zero() {
            return self.checked_output("cat-file", Err(proc::ProcError::Timeout));
        }
        let [pager, pathspecs] = GLOBAL_ARGS;
        let out = proc::run_buffered_input(
            &self.env,
            &proc::Run {
                program: &self.program,
                args: &[pager, pathspecs, "cat-file", mode, "--buffer"],
                deadline: time_left,
                limit,
            },
            &self.root,
            input,
        );
        self.checked_output("cat-file", out)
    }

    fn checked_output(
        &self,
        operation: &str,
        result: Result<proc::Output, proc::ProcError>,
    ) -> Result<Vec<u8>, AuthorityError> {
        let out = result.map_err(|error| self.unavailable(format!("git {operation}: {error}")))?;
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
