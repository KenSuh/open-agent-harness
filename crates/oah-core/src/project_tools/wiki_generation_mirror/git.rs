use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::app::Ctx;
use crate::fsx::skill_publish::Folder;
use crate::paths::find_git;
use crate::proc::tree::TreeRun;

use super::super::wiki_source_rules::git_format;
use super::super::wiki_source_snapshot::{git_env, remaining, run_git};
use super::manifest::Note;
use super::{Cause, GitError};

const NULL: &str = if cfg!(windows) { "nul" } else { "/dev/null" };
const AUTHOR: &str = "oah wiki index";
const EMAIL: &str = "wiki-index@oah.invalid";
const OUTPUT_LIMIT: usize = 256 << 10;

pub(super) fn config() -> String {
    format!(
        "[core]\n\tautocrlf = false\n\tsafecrlf = false\n\tfsmonitor = false\n\thooksPath = {NULL}\n\tattributesFile = {NULL}\n[gc]\n\tauto = 0\n[commit]\n\tgpgsign = false\n[maintenance]\n\tauto = false\n"
    )
}

pub(super) struct MirrorGit<'a> {
    ctx: &'a Ctx<'a>,
    mirror: &'a Folder,
    cwd: PathBuf,
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
    deadline: Instant,
}

impl<'a> MirrorGit<'a> {
    pub(super) fn new(
        ctx: &'a Ctx<'a>,
        generation: &Path,
        mirror: &'a Folder,
        deadline: Instant,
    ) -> Result<Self, Cause> {
        let program = find_git(ctx.env).map_err(|_| Cause::Git(GitError::GitUnavailable))?;
        let mut env = git_env(ctx.env);
        env.retain(|(key, _)| {
            !matches!(
                key.to_str(),
                Some("PATH" | "TEMP" | "TMP" | "TMPDIR" | "GIT_CONFIG_GLOBAL")
            )
        });
        let git_dir = program
            .parent()
            .ok_or(Cause::Git(GitError::GitUnavailable))?;
        let mut search = vec![git_dir.to_owned()];
        #[cfg(windows)]
        if let Some(system) = ctx.env.var("SYSTEMROOT").or_else(|| ctx.env.var("WINDIR")) {
            let system = Path::new(system);
            if system.is_absolute() {
                search.extend([system.join("System32"), system.to_owned()]);
            }
        }
        #[cfg(unix)]
        search.extend([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
        let search =
            std::env::join_paths(search).map_err(|_| Cause::Git(GitError::GitUnavailable))?;
        let home = generation.join("home");
        let tmp = generation.join("tmp");
        env.extend([
            ("PATH".into(), search),
            (
                "GIT_CONFIG_GLOBAL".into(),
                generation.join("gitconfig").into_os_string(),
            ),
            ("GIT_CONFIG_SYSTEM".into(), NULL.into()),
            ("GIT_AUTHOR_NAME".into(), AUTHOR.into()),
            ("GIT_AUTHOR_EMAIL".into(), EMAIL.into()),
            ("GIT_COMMITTER_NAME".into(), AUTHOR.into()),
            ("GIT_COMMITTER_EMAIL".into(), EMAIL.into()),
        ]);
        let separator = if cfg!(windows) { b';' } else { b':' };
        if !generation
            .as_os_str()
            .as_encoded_bytes()
            .contains(&separator)
        {
            env.push((
                "GIT_CEILING_DIRECTORIES".into(),
                generation.as_os_str().to_owned(),
            ));
        }
        for name in ["TEMP", "TMP", "TMPDIR"] {
            env.push((name.into(), tmp.as_os_str().to_owned()));
        }
        for (name, path) in [
            ("HOME", home.clone()),
            ("XDG_CONFIG_HOME", home.join(".config")),
            ("XDG_CACHE_HOME", home.join(".cache")),
            ("XDG_DATA_HOME", home.join(".local/share")),
            ("XDG_STATE_HOME", home.join(".local/state")),
        ] {
            env.push((name.into(), path.into_os_string()));
        }
        #[cfg(windows)]
        for (name, path) in [
            ("APPDATA", home.join("AppData/Roaming")),
            ("LOCALAPPDATA", home.join("AppData/Local")),
            ("USERPROFILE", home),
        ] {
            env.push((name.into(), path.into_os_string()));
        }
        Ok(Self {
            ctx,
            mirror,
            cwd: generation.join("mirror"),
            program,
            env,
            deadline,
        })
    }

    pub(super) fn commit(&self, source_commit: &str, notes: &[Note<'_>]) -> Result<String, Cause> {
        self.run(&[
            "init",
            "-q",
            "--initial-branch=main",
            "--object-format=sha1",
            "--template=",
        ])?;
        self.run(&["add", "-A", "--", "."])?;
        self.run(&[
            "commit",
            "-q",
            "--no-verify",
            "-m",
            &format!("wiki snapshot {source_commit}"),
        ])?;

        let head = self.head()?;
        let tree = self.run(&["ls-tree", "-z", "--full-tree", &head])?;
        let mut sorted: Vec<_> = notes.iter().collect();
        sorted.sort_unstable_by_key(|note| note.id.as_str());
        let mut expected = String::new();
        for note in sorted {
            write!(
                &mut expected,
                "100644 blob {}\t{}.md\0",
                note.mirror_oid, note.id
            )
            .map_err(|_| Cause::Git(GitError::GitOutput))?;
        }
        if tree != expected.as_bytes() {
            return Err(Cause::Git(GitError::GitOutput));
        }

        self.run(&[
            "fsck",
            "--strict",
            "--full",
            "--no-progress",
            "--no-reflogs",
            "--no-dangling",
        ])?;
        if self.head()? != head {
            return Err(Cause::Git(GitError::GitOutput));
        }
        Ok(head)
    }

    pub(super) fn head(&self) -> Result<String, Cause> {
        let output = self.run(&["rev-parse", "--verify", "HEAD^{commit}"])?;
        let head = std::str::from_utf8(&output)
            .ok()
            .and_then(|text| text.strip_suffix('\n'))
            .map(|text| text.strip_suffix('\r').unwrap_or(text))
            .filter(|id| git_format(id).is_some())
            .ok_or(Cause::Git(GitError::GitOutput))?;
        Ok(head.to_owned())
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>, Cause> {
        self.mirror.check()?;
        let deadline = remaining(self.ctx.cancel, self.deadline).map_err(Cause::Git)?;
        let hooks = format!("core.hooksPath={NULL}");
        let attributes = format!("core.attributesFile={NULL}");
        let mut argv: Vec<_> = [
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "advice.graftFileDeprecated=false",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.safecrlf=false",
            "-c",
            "core.fsmonitor=false",
            "-c",
            &hooks,
            "-c",
            &attributes,
            "-c",
            "init.templateDir=",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "--git-dir=.git",
            "--work-tree=.",
        ]
        .into_iter()
        .map(OsStr::new)
        .collect();
        argv.extend(args.iter().map(OsStr::new));
        let output = run_git(
            &TreeRun {
                program: &self.program,
                args: &argv,
                env: &self.env,
                cwd: &self.cwd,
                deadline,
                stdout_limit: OUTPUT_LIMIT,
                stderr_limit: OUTPUT_LIMIT,
                grace: Duration::ZERO,
            },
            self.ctx.cancel,
            &[],
        )
        .map_err(Cause::Git)?;
        remaining(self.ctx.cancel, self.deadline).map_err(Cause::Git)?;
        self.mirror.check()?;
        if !output.status.success() || (args.first() == Some(&"fsck") && !output.stderr.is_empty())
        {
            return Err(Cause::Git(GitError::GitFailed));
        }
        Ok(output.stdout)
    }
}
