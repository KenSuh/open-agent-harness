use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::paths::Env;
use crate::proc::tree::{TreeError, TreeRun, run_tree};

use super::super::{Error, Gate, git, input_error, lower_hex, records};
use super::cache::Generation;
use super::valid_ref;

const PROTOCOLS: &str = "file:git:http:https:ssh";

pub(super) struct Remote<'a> {
    pub name: &'a str,
    pub url: Option<&'a str>,
    pub format: &'a str,
}

pub(super) fn remote<'a>(
    config: &'a [u8],
    branch: Option<&str>,
) -> Result<Option<Remote<'a>>, Error> {
    let entries = records(config)?
        .map(|entry| entry.split_once('\n').unwrap_or((entry, "")))
        .collect::<Vec<_>>();
    let configured = |name: &str| {
        valid_ref(name)
            && entries.iter().any(|(key, _)| {
                key.strip_prefix("remote.")
                    .and_then(|key| key.rsplit_once('.'))
                    .is_some_and(|(subsection, _)| subsection == name)
            })
    };
    let upstream = branch.and_then(|branch| {
        let key = format!("branch.{branch}.remote");
        entries
            .iter()
            .rev()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| *value)
    });
    let Some(name) = upstream
        .filter(|name| configured(name))
        .or_else(|| configured("origin").then_some("origin"))
    else {
        return Ok(None);
    };
    let key = format!("remote.{name}.url");
    let url = entries
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| *value);
    let format = entries
        .iter()
        .rev()
        .find(|(name, _)| *name == "extensions.objectformat")
        .map_or("sha1", |(_, value)| *value);
    Ok(Some(Remote { name, url, format }))
}

pub(super) struct Network<'a> {
    gate: &'a Gate<'a>,
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
    timeout: Duration,
}

impl<'a> Network<'a> {
    pub fn new(gate: &'a Gate<'a>, env: &Env, timeout: Duration) -> Result<Self, Error> {
        let git = git::Executable::find(env, &gate.worktree.root, &gate.worktree.common_path)?;
        let mut run = Env::new(env.cwd()).map_err(|_| Error::Io)?;
        for (key, value) in env.vars() {
            let upper = key.to_string_lossy().to_ascii_uppercase();
            if !upper.starts_with("GIT_")
                || matches!(
                    upper.as_str(),
                    "GIT_CONFIG_SYSTEM" | "GIT_CONFIG_GLOBAL" | "GIT_CONFIG_NOSYSTEM"
                )
            {
                run.set(key, value);
            }
        }
        let protocols = env.var("GIT_ALLOW_PROTOCOL").map(|allowed| {
            let allowed = allowed.to_string_lossy();
            PROTOCOLS
                .split(':')
                .filter(|name| allowed.split(':').any(|item| &item == name))
                .collect::<Vec<_>>()
                .join(":")
        });
        run.set("PATH", git.path);
        run.set(
            "GIT_ALLOW_PROTOCOL",
            protocols.as_deref().unwrap_or(PROTOCOLS),
        );
        for (key, value) in [
            ("LC_ALL", "C"),
            ("GIT_NO_REPLACE_OBJECTS", "1"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GCM_INTERACTIVE", "never"),
            ("GIT_ASKPASS", ""),
            ("SSH_ASKPASS", ""),
            ("SSH_ASKPASS_REQUIRE", "never"),
            ("GIT_SSH_VARIANT", "ssh"),
            (
                "GIT_SSH_COMMAND",
                "ssh -oBatchMode=yes -oNumberOfPasswordPrompts=0 -oStrictHostKeyChecking=yes",
            ),
            ("GIT_TRACE", "0"),
            ("GIT_TRACE2", "0"),
            ("GIT_TRACE2_EVENT", "0"),
            ("GIT_TRACE2_PERF", "0"),
        ] {
            run.set(key, value);
        }
        let env = run
            .vars()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect();
        Ok(Self {
            gate,
            program: git.program,
            env,
            timeout,
        })
    }

    pub fn prepare(
        &self,
        mirror: &Generation,
        remote: &Remote<'_>,
        url: &str,
    ) -> Result<OsString, Error> {
        self.run(
            mirror,
            [
                "init",
                "--bare",
                "--quiet",
                "--template=",
                &format!("--object-format={}", remote.format),
            ],
        )?;
        let resolved = self.run(mirror, ["ls-remote", "--get-url", "--end-of-options", url])?;
        let resolved = resolved.trim();
        if resolved.is_empty() || resolved.contains(['\r', '\n', '\0']) {
            return Err(Error::GitOutput);
        }
        let path = Path::new(resolved);
        if path.is_absolute()
            || resolved
                .split(['/', '\\'])
                .next()
                .is_some_and(|head| head.contains(':'))
        {
            return Ok(resolved.into());
        }
        if let Ok(rest) = path.strip_prefix("~")
            && let Some(home) = self
                .env
                .iter()
                .find_map(|(key, home)| (key == "HOME").then_some(home))
        {
            return Ok(Path::new(home).join(rest).into_os_string());
        }
        Ok(self.gate.worktree.root.join(path).into_os_string())
    }

    pub fn discover(&self, mirror: &Generation, url: &OsStr) -> Result<Option<String>, Error> {
        let output = self.run(
            mirror,
            [
                "ls-remote".as_ref(),
                "--symref".as_ref(),
                "--end-of-options".as_ref(),
                url,
                "HEAD".as_ref(),
            ],
        )?;
        Ok(output.lines().find_map(|line| {
            let branch = line
                .strip_prefix("ref: refs/heads/")?
                .strip_suffix("\tHEAD")?;
            valid_ref(branch).then(|| branch.to_owned())
        }))
    }

    pub fn fetch(
        &self,
        mirror: &Generation,
        url: &OsStr,
        branch: &str,
        reference: &str,
    ) -> Result<String, Error> {
        let refspec = format!("+refs/heads/{branch}:{reference}");
        self.run(
            mirror,
            [
                "fetch".as_ref(),
                "--quiet".as_ref(),
                "--no-tags".as_ref(),
                "--no-recurse-submodules".as_ref(),
                "--no-write-fetch-head".as_ref(),
                "--no-prune".as_ref(),
                "--end-of-options".as_ref(),
                url,
                refspec.as_ref(),
            ],
        )?;
        let sha = self.run(
            mirror,
            [
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{reference}^{{commit}}"),
            ],
        )?;
        let sha = sha.trim();
        if !matches!(sha.len(), 40 | 64) || !lower_hex(sha, sha.len()) {
            return Err(Error::GitOutput);
        }
        Ok(sha.to_owned())
    }

    fn run(
        &self,
        mirror: &Generation,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<String, Error> {
        self.gate.check()?;
        mirror.folder.check().map_err(input_error)?;
        let mut argv = vec![OsStr::new("--git-dir"), mirror.path.as_os_str()];
        argv.extend(
            [
                "-c",
                "core.askPass=",
                "-c",
                "core.logAllRefUpdates=false",
                "-c",
                "core.hooksPath=",
                "-c",
                "gc.auto=0",
                "-c",
                "maintenance.auto=false",
            ]
            .map(OsStr::new),
        );
        let args = args.into_iter().collect::<Vec<_>>();
        argv.extend(args.iter().map(AsRef::as_ref));
        let output = run_tree(
            &TreeRun {
                program: &self.program,
                args: &argv,
                env: &self.env,
                cwd: &mirror.path,
                deadline: self.timeout.min(self.gate.remaining()?),
                stdout_limit: 1 << 20,
                stderr_limit: 1 << 20,
                grace: Duration::ZERO,
            },
            self.gate.cancel,
        )
        .map_err(|error| match error {
            TreeError::Cancelled => Error::Cancelled,
            TreeError::Timeout => Error::TimedOut,
            _ => Error::GitFailed,
        })?;
        mirror.folder.check().map_err(input_error)?;
        if !output.status.success() {
            return Err(Error::GitFailed);
        }
        String::from_utf8(output.stdout).map_err(|_| Error::GitOutput)
    }
}
