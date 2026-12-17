use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{BaseEvidence, BaseReport, BaseSettings, Check, CheckLevel, MAX_LISTED, TrackingRef};
use crate::intent::python_repr;
use crate::paths::{Env, find_git};
use crate::proc::tree::{TreeError, TreeRun, run_tree};
use crate::tasks::CancelToken;

const LOCAL_TIMEOUT: Duration = Duration::from_secs(30);
const NETWORK_LIMIT: usize = 1024 * 1024;
const OFFLINE_RETRY: &str = "; fetch once or run oah preflight without --offline, then retry";
const NETWORK_ADVICE: &str =
    "Check the network or your sign-in, or pass --offline to compare with the last fetched state";

/// Check HEAD against the remote's default branch. Online mode may update its tracking ref.
pub fn check_base(env: &Env, root: &Path, settings: &BaseSettings, offline: bool) -> BaseReport {
    let git = Git::new(env, root);
    let mut evidence = BaseEvidence::default();
    let (mut check, compared) = match pick_remote(&git, &settings.remote) {
        Ok(None) => {
            evidence.not_proven.push(
                "that nobody else changed the default branch: this repository has no remote".into(),
            );
            return BaseReport {
                check: base(
                    CheckLevel::Warn,
                    "there is no remote, so base freshness does not apply; that is fine for a local-only repository",
                ),
                evidence,
            };
        }
        Ok(Some(remote)) => {
            let result = compare_base(&git, settings, offline, &remote, &mut evidence);
            evidence.remote = Some(remote);
            result
        }
        Err(reason) => {
            evidence
                .not_proven
                .push("that the base is fresh: no remote was compared".into());
            (base(CheckLevel::Abort, reason), false)
        }
    };
    if offline && !compared {
        check.level = CheckLevel::Abort;
        check.message.push_str(OFFLINE_RETRY);
    }
    BaseReport { check, evidence }
}

fn base(level: CheckLevel, message: impl Into<String>) -> Check {
    Check::new("base", level, message)
}

fn pick_remote(git: &Git<'_>, configured: &str) -> Result<Option<String>, String> {
    let out = git.local(&["remote"]).map_err(|err| {
        format!("git remote failed: {err}; fix the repository, then run oah preflight again")
    })?;
    let out = String::from_utf8_lossy(&out);
    let remotes: Vec<_> = out
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if remotes.is_empty() {
        return Ok(None);
    }
    if !configured.is_empty() {
        return if remotes.contains(&configured) {
            Ok(Some(configured.into()))
        } else {
            Err(format!(
                "the configured remote {} does not exist; set [preflight] remote in .oah/config.toml to an existing remote, then run oah preflight again",
                python_repr(configured)
            ))
        };
    }
    if remotes.contains(&"origin") {
        return Ok(Some("origin".into()));
    }
    if let [remote] = remotes.as_slice() {
        return Ok(Some((*remote).into()));
    }
    Err(format!(
        "there are several remotes ({}) and none is called origin; set [preflight] remote in .oah/config.toml",
        remotes.join(", ")
    ))
}

fn default_branch(
    git: &Git<'_>,
    settings: &BaseSettings,
    offline: bool,
    remote: &str,
) -> Result<Option<String>, String> {
    if !settings.default_branch.is_empty() {
        return Ok(Some(settings.default_branch.clone()));
    }
    if let Ok(out) = git.local(&[
        "symbolic-ref",
        "--quiet",
        "--short",
        &format!("refs/remotes/{remote}/HEAD"),
    ]) && let Some(branch) = String::from_utf8_lossy(&out)
        .trim()
        .strip_prefix(&format!("{remote}/"))
    {
        return Ok(Some(branch.to_owned()));
    }
    if !offline {
        let out = git.network(
            &["ls-remote", "--symref", "--", remote, "HEAD"],
            settings.fetch_timeout,
        )?;
        for line in String::from_utf8_lossy(&out).lines() {
            if let Some(branch) = line
                .strip_prefix("ref: refs/heads/")
                .and_then(|line| line.strip_suffix("\tHEAD"))
            {
                return Ok(Some(branch.into()));
            }
        }
    }
    Ok(["main", "master"]
        .into_iter()
        .find(|branch| git.ref_exists(&format!("refs/remotes/{remote}/{branch}")))
        .map(str::to_owned))
}

fn compare_base(
    git: &Git<'_>,
    settings: &BaseSettings,
    offline: bool,
    remote: &str,
    evidence: &mut BaseEvidence,
) -> (Check, bool) {
    let branch = match default_branch(git, settings, offline, remote) {
        Ok(Some(branch)) => branch,
        Ok(None) => {
            evidence.not_proven.push(
                "that the base is fresh: the remote has no default branch to compare with".into(),
            );
            return (
                base(
                    CheckLevel::Warn,
                    format!(
                        "{remote} has no default branch yet; push a first commit or set [preflight] default_branch"
                    ),
                ),
                false,
            );
        }
        Err(err) => {
            return (
                base(
                    CheckLevel::Abort,
                    format!("cannot reach {remote} ({}). {NETWORK_ADVICE}", answer(&err)),
                ),
                false,
            );
        }
    };
    let short = format!("{remote}/{branch}");
    let full = format!("refs/remotes/{short}");
    evidence.tracking_ref = Some(TrackingRef {
        full: full.clone(),
        short: short.clone(),
    });
    if offline {
        evidence.not_proven.push(format!(
            "that the base is fresh: {remote} was not fetched (--offline)"
        ));
    } else if let Err(err) = git.network(
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--",
            remote,
            &format!("+refs/heads/{branch}:{full}"),
        ],
        settings.fetch_timeout,
    ) {
        return (
            base(
                CheckLevel::Abort,
                format!("cannot fetch {short} ({}). {NETWORK_ADVICE}", answer(&err)),
            ),
            false,
        );
    }
    if !git.ref_exists(&full) {
        evidence.tracking_ref = None;
        evidence
            .not_proven
            .push("that the base is fresh: the default branch was never fetched".into());
        return (
            base(
                CheckLevel::Warn,
                format!("{short} is not known locally; run git fetch {remote}"),
            ),
            false,
        );
    }
    if git
        .local(&["rev-parse", "--verify", "--quiet", "HEAD"])
        .is_err()
    {
        return (
            base(
                CheckLevel::Warn,
                "this branch has no commits yet, so there is nothing to compare",
            ),
            false,
        );
    }
    let behind = git
        .local(&["rev-list", "--count", &format!("HEAD..{full}")])
        .and_then(|out| {
            String::from_utf8_lossy(&out)
                .trim()
                .parse::<u64>()
                .map_err(|_| "git returned an invalid commit count".into())
        });
    match behind {
        Err(err) => (
            base(
                CheckLevel::Abort,
                format!("git could not compare HEAD with {short}: {err}"),
            ),
            false,
        ),
        Ok(0) if offline => (
            base(
                CheckLevel::Warn,
                format!(
                    "offline: HEAD is up to date with the last fetched {short}, which may be old"
                ),
            ),
            true,
        ),
        Ok(0) => (
            base(CheckLevel::Ok, format!("HEAD is up to date with {short}")),
            true,
        ),
        Ok(behind) => {
            let source = if offline { "last fetched " } else { "" };
            let plural = if behind == 1 { "commit" } else { "commits" };
            let message = format!(
                "HEAD is {behind} {plural} behind {source}{short}. Update first: git rebase {short}"
            );
            (base(CheckLevel::Abort, message), true)
        }
    }
}

fn answer(err: &str) -> &str {
    if err.is_empty() { "no answer" } else { err }
}

pub fn check_dirty(env: &Env, root: &Path) -> Check {
    let out = Git::new(env, root).local(&[
        "-c",
        "core.fsmonitor=false",
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=normal",
    ]);
    match out {
        Ok(out) => dirty_status(&out),
        Err(err) => Check::new(
            "dirty",
            CheckLevel::Warn,
            format!("git status failed: {err}"),
        ),
    }
}

fn dirty_status(out: &[u8]) -> Check {
    let mut entries = out.split(|&byte| byte == 0);
    let mut count = 0;
    let mut shown = Vec::new();
    while let Some(field) = entries.next() {
        if let [index, worktree, b' ', path @ ..] = field
            && !path.is_empty()
        {
            count += 1;
            if shown.len() < MAX_LISTED {
                shown.push(String::from_utf8_lossy(path).into_owned());
            }
            if matches!(index, b'R' | b'C') || matches!(worktree, b'R' | b'C') {
                // Porcelain -z puts the old path after the destination without an XY prefix.
                entries.next();
            }
        }
    }
    if count == 0 {
        return Check::new("dirty", CheckLevel::Ok, "the working tree is clean");
    }
    if count > MAX_LISTED {
        shown.push(format!("and {} more", count - MAX_LISTED));
    }
    let plural = if count == 1 { "change" } else { "changes" };
    Check {
        name: "dirty",
        level: CheckLevel::Warn,
        message: format!(
            "{count} uncommitted {plural}; commit or stash them, or continue knowing they are there"
        ),
        details: shown,
    }
}

pub(super) struct Git<'a> {
    program: Result<PathBuf, crate::paths::PathsError>,
    env: &'a Env,
    root: &'a Path,
}

impl<'a> Git<'a> {
    pub(super) fn new(env: &'a Env, root: &'a Path) -> Self {
        Self {
            program: find_git(env),
            env,
            root,
        }
    }

    fn ref_exists(&self, reference: &str) -> bool {
        self.local(&["show-ref", "--verify", "--quiet", reference])
            .is_ok()
            && self
                .local(&[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{reference}^{{commit}}"),
                ])
                .is_ok()
    }

    pub(super) fn local(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let env = self
            .env
            .clone()
            .with("GIT_NO_LAZY_FETCH", "1")
            .with("GIT_ALLOW_PROTOCOL", "")
            .with("GIT_OPTIONAL_LOCKS", "0");
        self.run(&env, args, LOCAL_TIMEOUT, usize::MAX)
    }

    fn network(&self, args: &[&str], timeout: Duration) -> Result<Vec<u8>, String> {
        let env = network_env(self.env);
        self.run(&env, args, timeout, NETWORK_LIMIT)
    }

    fn run(
        &self,
        env: &Env,
        args: &[&str],
        timeout: Duration,
        stdout_limit: usize,
    ) -> Result<Vec<u8>, String> {
        let program = self
            .program
            .as_ref()
            .map_err(|err| err.message().to_owned())?;
        if Instant::now().checked_add(timeout).is_none() {
            return Err("the Git timeout exceeds the supported duration".into());
        }
        let timed_out = || format!("timed out after {:?} s", timeout.as_secs_f64());
        if timeout.is_zero() {
            return Err(timed_out());
        }
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        let env: Vec<_> = env
            .vars()
            .map(|(key, val)| (key.to_owned(), val.to_owned()))
            .collect();
        let run = TreeRun {
            program,
            args: &args,
            env: &env,
            cwd: self.root,
            deadline: timeout,
            stdout_limit,
            stderr_limit: NETWORK_LIMIT,
            grace: Duration::ZERO,
        };
        match run_tree(&run, &CancelToken::new()) {
            Ok(out) if out.status.success() => Ok(out.stdout),
            Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().into()),
            Err(TreeError::Timeout) => Err(timed_out()),
            Err(TreeError::Spawn(err) | TreeError::Wait(err)) => Err(err.to_string()),
            Err(TreeError::TooLarge) => Err("git printed more than expected".into()),
            Err(TreeError::NotAbsolute) => Err("the Git executable path is not absolute".into()),
            Err(TreeError::Cancelled) => Err("git was cancelled".into()),
        }
    }
}

fn network_env(env: &Env) -> Env {
    env.clone()
        .with("GIT_TERMINAL_PROMPT", "0")
        .with("GCM_INTERACTIVE", "never")
        .with("GIT_ASKPASS", "")
        .with("SSH_ASKPASS", "")
        .with("SSH_ASKPASS_REQUIRE", "never")
        .with("GIT_SSH_VARIANT", "ssh")
        .with(
            "GIT_SSH_COMMAND",
            "ssh -oBatchMode=yes -oNumberOfPasswordPrompts=0 -oStrictHostKeyChecking=yes",
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_porcelain_skips_both_rename_and_copy_sources() {
        let check = dirty_status(
            b"R  new name\0?? old rename\0C  copy\0?? old copy\0 R unstaged\0?? old unstaged\0?? after\0",
        );
        assert_eq!(check.details, ["new name", "copy", "unstaged", "after"]);
        assert!(check.message.starts_with("4 uncommitted changes;"));
    }

    #[test]
    fn preflight_network_disables_inherited_prompt_settings() {
        let env = Env::new(std::env::current_dir().unwrap())
            .unwrap()
            .with("GIT_TERMINAL_PROMPT", "1")
            .with("GCM_INTERACTIVE", "always")
            .with("GIT_ASKPASS", "some-prompt")
            .with("SSH_ASKPASS", "some-prompt")
            .with("SSH_ASKPASS_REQUIRE", "force");
        let env = network_env(&env);
        assert_eq!(env.var("GIT_TERMINAL_PROMPT"), Some(OsStr::new("0")));
        assert_eq!(env.var("GCM_INTERACTIVE"), Some(OsStr::new("never")));
        assert_eq!(env.var("GIT_ASKPASS"), Some(OsStr::new("")));
        assert_eq!(env.var("SSH_ASKPASS"), Some(OsStr::new("")));
        assert_eq!(env.var("SSH_ASKPASS_REQUIRE"), Some(OsStr::new("never")));
        assert!(
            env.var("GIT_SSH_COMMAND")
                .unwrap()
                .to_string_lossy()
                .contains("-oBatchMode=yes")
        );
    }
}
