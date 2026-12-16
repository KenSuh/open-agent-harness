mod checkout;

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::Error;
use crate::paths::{self, Env};
use crate::proc::{self, Output};
use crate::review_records::shape::valid_sha;

const GIT_ERROR: Error = Error("OAH_FIX_GIT_FAILED");
const REVIEW_GIT_ERROR: Error = Error("OAH_REVIEW_GIT_FAILED");
const LOG_FORMAT: &str = "--format=%H%x1f%(trailers:key=Agent-Engine,valueonly,separator=%x1e)%x1f%(trailers:key=Co-authored-by,valueonly,separator=%x1e)%x1d";
const LIMIT: usize = 8 * 1024 * 1024;

pub(super) struct Git<'a> {
    env: &'a Env,
    root: &'a Path,
    executable: PathBuf,
}

impl<'a> Git<'a> {
    pub(super) fn new(env: &'a Env, root: &'a Path) -> Result<Self, Error> {
        let executable = paths::find_git(env).map_err(|error| Error(error.code()))?;
        Ok(Self {
            env,
            root,
            executable,
        })
    }

    fn run(&self, args: &[&str]) -> Result<Output, Error> {
        let mut argv = vec![
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
        ];
        argv.extend_from_slice(args);
        proc::run_args_in(
            self.env,
            &self.executable,
            &argv,
            Duration::from_secs(30),
            LIMIT,
            Some(self.root),
            None,
        )
        .map_err(|_| GIT_ERROR)
    }

    fn checked(&self, args: &[&str]) -> Result<Vec<u8>, Error> {
        let out = self.run(args)?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(GIT_ERROR)
        }
    }

    pub(super) fn head(&self) -> Result<String, Error> {
        let bytes = self.checked(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?;
        std::str::from_utf8(bytes.trim_ascii())
            .ok()
            .filter(|head| valid_sha(head))
            .map(str::to_owned)
            .ok_or(GIT_ERROR)
    }

    pub(super) fn ancestor(&self, before: &str, after: &str) -> bool {
        self.run(&["merge-base", "--is-ancestor", before, after])
            .is_ok_and(|output| output.status.success())
    }

    pub(super) fn packet(&self, rev: &str, path: &str) -> Option<String> {
        let blob = self
            .checked(&["cat-file", "blob", &format!("{rev}:{path}")])
            .ok()?;
        crate::intent::committed_text(&blob)
    }

    pub(super) fn clean(&self, head: &str) -> Result<bool, Error> {
        checkout::clean(self, head)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn untracked_matches(&self, digests: &[serde_json::Value]) -> Result<bool, Error> {
        use crate::fsx::Fingerprint;

        if digests.is_empty() {
            return Ok(false);
        }
        let paths = self.checked(&["ls-files", "--others", "--exclude-standard", "-z"])?;
        Ok(paths
            .split(|&b| b == 0)
            .filter(|path| !path.is_empty())
            .any(|path| {
                let digest = Fingerprint::of(path).to_hex();
                digests.iter().any(|saved| saved == &digest)
            }))
    }

    pub(super) fn authored(
        &self,
        before: &str,
        head: &str,
        engine: &str,
    ) -> Result<Vec<(String, &'static str)>, Error> {
        let log = self
            .checked(&[
                "log",
                "--no-show-signature",
                LOG_FORMAT,
                &format!("{before}..{head}"),
                "--",
            ])
            .map_err(|_| REVIEW_GIT_ERROR)?;
        let text = String::from_utf8_lossy(&log);
        let mut commits = Vec::new();
        for record in text
            .split('\x1d')
            .map(|item| item.trim_matches(['\r', '\n']))
            .filter(|item| !item.is_empty())
        {
            let mut fields = record.split('\x1f');
            let sha = fields
                .next()
                .filter(|sha| valid_sha(sha))
                .ok_or(REVIEW_GIT_ERROR)?;
            let engine = classify(
                fields.next().unwrap_or_default(),
                fields.next().unwrap_or_default(),
            )
            .ok_or(Error("OAH_FIX_TRAILER_MISSING"))?;
            commits.push((sha.into(), engine));
        }
        if !commits.iter().any(|(_, author)| *author == engine) {
            return Err(Error("OAH_FIX_ENGINE_MISMATCH"));
        }
        Ok(commits)
    }
}

fn classify(agents: &str, coauthors: &str) -> Option<&'static str> {
    let mut values = agents
        .split('\x1e')
        .map(|item| item.trim_matches(crate::intent::python_space))
        .filter(|item| !item.is_empty());
    if let Some(first) = values.next() {
        return ["claude", "codex", "human"]
            .into_iter()
            .find(|engine| first.eq_ignore_ascii_case(engine))
            .filter(|engine| values.all(|item| item.eq_ignore_ascii_case(engine)));
    }
    coauthors
        .split('\x1e')
        .any(|item| {
            let author = item.trim_matches(crate::intent::python_space);
            author
                .get(..6)
                .is_some_and(|p| p.eq_ignore_ascii_case("claude"))
                && !author[6..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
        })
        .then_some("claude")
}
