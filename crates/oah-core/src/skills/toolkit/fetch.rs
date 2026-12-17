//! Fetch a toolkit source into scratch and read its commit directly from the Git object store.

use crate::error::Coded;
use crate::fsx::scratch::{ScratchDirectory, create_eval};
use crate::intent::python_repr;
use crate::paths::Env;
use crate::proc::Output;
use crate::proc::resolve::{Resolution, Rule, resolve};
use crate::proc::tree::{TreeError, TreeRun, run_tree, run_tree_stdout};
use crate::tasks::CancelToken;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const FETCH_TIMEOUT: Duration = Duration::from_secs(600);

const GIT_DIR: &str = ".git";
const NULL: &str = if cfg!(windows) { "nul" } else { "/dev/null" };
const META_LIMIT: usize = 4096;
const TREE_LIMIT: usize = 16 << 20;
const BLOB_LIMIT: usize = 128 << 20;
const STDERR_LIMIT: usize = 1 << 20;
const FETCH_FAILED: &str = "OAH_SKILLS_FETCH_FAILED";
const CATALOG_INVALID: &str = "OAH_TOOLKIT_CATALOG_INVALID";

const GIT_ENV: &[&str] = &[
    "PATH",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_COLLATE",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_MONETARY",
    "LC_NUMERIC",
    "LC_TIME",
    "SYSTEMROOT",
    "WINDIR",
    "SYSTEMDRIVE",
    "COMSPEC",
    "PATHEXT",
    "TEMP",
    "TMP",
];
const PROXIES: &[&str] = &["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"];
const GIT_CONFIG: &[&str] = &[
    "credential.helper=",
    "core.askPass=",
    "core.autocrlf=false",
    "init.templateDir=",
    "http.extraHeader=",
    "protocol.allow=never",
    "protocol.https.allow=always",
];

#[derive(Debug, PartialEq, Eq)]
pub struct FetchError(&'static str, String);

impl FetchError {
    fn failed(message: impl Into<String>) -> Self {
        Self(FETCH_FAILED, message.into())
    }
}

impl Coded for FetchError {
    fn code(&self) -> &'static str {
        self.0
    }

    fn message(&self) -> String {
        self.1.clone()
    }
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.0, self.1)
    }
}

impl std::error::Error for FetchError {}

/// The timeout applies only to git fetch. An absolute deadline also caps preparation and later tree reads.
#[derive(Debug, Clone, Copy)]
pub struct FetchOptions {
    pub timeout: Duration,
    pub follow_redirects: bool,
    pub deadline: Option<Instant>,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            timeout: FETCH_TIMEOUT,
            follow_redirects: true,
            deadline: None,
        }
    }
}

/// One entry from Git's tree. Recursive listings leave the object ID empty for non-blobs.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub mode: String,
    pub oid: String,
    pub path: String,
}

/// An immutable commit in caller-owned scratch, which must remain available while the tree is used.
pub struct Tree {
    git: Git,
    commit: String,
}

impl fmt::Debug for Tree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tree")
            .field("commit", &self.commit)
            .finish_non_exhaustive()
    }
}

impl Tree {
    pub fn commit(&self) -> &str {
        &self.commit
    }

    pub fn check_deadline(&self) -> Result<(), FetchError> {
        check_deadline(self.git.deadline)
    }

    /// List entries at or below a repository path. An empty path lists the entire tree.
    pub fn entries(&self, path: &str) -> Result<Vec<Entry>, FetchError> {
        self.list(path, true)
    }

    /// List the immediate children of a directory, with IDs for directories and gitlinks as well as blobs.
    pub fn children(&self, folder: &str) -> Result<Vec<Entry>, FetchError> {
        self.list(folder, false)
    }

    fn list(&self, path: &str, recursive: bool) -> Result<Vec<Entry>, FetchError> {
        let prefix = format!("{}/", path.trim_end_matches('/'));
        let mut args = vec!["ls-tree", "-z", "--full-tree"];
        if recursive {
            args.push("-r");
        }
        args.push(self.commit());
        if !path.is_empty() {
            args.extend(["--", if recursive { path } else { &prefix }]);
        }
        let target = if !path.is_empty() {
            path
        } else if recursive {
            "the tree"
        } else {
            "the top folder"
        };
        let bytes = self
            .git
            .local(&args, &format!("listing {target}"), TREE_LIMIT)?;
        let mut entries = Vec::new();
        for record in bytes.split(|byte| *byte == 0) {
            self.check_deadline()?;
            if record.is_empty() {
                continue;
            }
            let text = String::from_utf8_lossy(record);
            let invalid = || FetchError::failed("git listed an unreadable entry");
            let (meta, name) = text.split_once('\t').ok_or_else(invalid)?;
            let mut fields = meta.split_ascii_whitespace();
            let (Some(mode), Some(kind), Some(oid), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(invalid());
            };
            if !object_id(oid) {
                return Err(invalid());
            }
            if recursive && !path.is_empty() && name != path && !name.starts_with(&prefix) {
                continue;
            }
            entries.push(Entry {
                mode: mode.into(),
                oid: if recursive && kind != "blob" { "" } else { oid }.into(),
                path: name.into(),
            });
        }
        Ok(entries)
    }

    /// Read a blob by full object ID, preserving binary bytes and line endings.
    pub fn read(&self, blob: &str) -> Result<Vec<u8>, FetchError> {
        self.blob("blob", blob, "reading", BLOB_LIMIT)
    }

    pub(crate) fn read_bounded(&self, blob: &str, limit: usize) -> Result<Vec<u8>, FetchError> {
        self.blob("blob", blob, "reading", BLOB_LIMIT.min(limit))
    }

    /// Read the byte size by full object ID without loading the blob.
    pub fn size(&self, blob: &str) -> Result<u64, FetchError> {
        let output = self.blob("-s", blob, "sizing", META_LIMIT)?;
        let size = String::from_utf8_lossy(&output);
        size.trim()
            .parse()
            .map_err(|_| FetchError::failed(format!("git printed no size for blob {blob}")))
    }

    fn blob(
        &self,
        subcommand: &str,
        blob: &str,
        verb: &str,
        limit: usize,
    ) -> Result<Vec<u8>, FetchError> {
        if !object_id(blob) {
            return Err(FetchError::failed(format!(
                "{} is not a git object id",
                python_repr(blob)
            )));
        }
        self.git.local(
            &["cat-file", subcommand, blob],
            &format!("{verb} blob {blob}"),
            limit,
        )
    }
}

fn object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Allow plain HTTPS, hostless file URLs, and absolute local folders.
pub fn validate_repository(repository: &str) -> Result<(), FetchError> {
    let invalid = |message| FetchError(CATALOG_INVALID, format!("repository: {message}"));
    if repository.is_empty() {
        return Err(invalid("must be a non-empty string".into()));
    }
    if let Some((scheme, tail)) = repository.split_once("://") {
        let authority = tail.split(['/', '?', '#']).next().unwrap_or_default();
        let (address, fragment) = tail.split_once('#').unwrap_or((tail, ""));
        let query = address.split_once('?').map_or("", |(_, query)| query);
        if query.is_empty() && fragment.is_empty() && !repository.chars().any(char::is_control) {
            if scheme.eq_ignore_ascii_case("file") && authority.is_empty() {
                return Ok(());
            }
            // Inspect the raw authority so an explicit default port cannot disappear in URL parsing.
            let port = if let Some(bracket) = authority.strip_prefix('[') {
                bracket.split_once(']').map(|(_, suffix)| suffix)
            } else {
                Some(authority.find(':').map_or("", |index| &authority[index..]))
            };
            if scheme.eq_ignore_ascii_case("https")
                && !authority.contains(['@', '\\'])
                && matches!(port, Some("" | ":"))
                && url::Url::parse(repository).is_ok_and(|url| url.host_str().is_some())
                && !authority.is_empty()
            {
                return Ok(());
            }
        }
        Err(invalid(format!(
            "{} must be a plain https URL with no user name, token, query or fragment; credentials never belong in the allowlist",
            python_repr(repository)
        )))
    } else if Path::new(repository).is_absolute() && !repository.contains('\0') {
        Ok(())
    } else {
        Err(invalid(format!(
            "{} must be an https URL or an absolute local folder",
            python_repr(repository)
        )))
    }
}

/// Shallow-fetch a branch, tag, or commit into an empty scratch directory. No checkout is created.
pub fn fetch(
    env: &Env,
    repository: &str,
    reference: &str,
    scratch: &Path,
    options: FetchOptions,
) -> Result<Tree, FetchError> {
    let git = fetch_repo(
        env,
        repository,
        reference,
        scratch,
        options,
        GitPolicy::Toolkit,
    )?;
    let commit = git.rev_parse("FETCH_HEAD^{commit}", "reading FETCH_HEAD")?;
    Ok(Tree { git, commit })
}

pub(crate) fn fetch_source(
    env: &Env,
    repository: &str,
    reference: &str,
    scratch: &Path,
    options: FetchOptions,
) -> Result<(String, String, Tree), FetchError> {
    let git = fetch_repo(
        env,
        repository,
        reference,
        scratch,
        options,
        GitPolicy::Source,
    )?;
    let object = git.rev_parse("FETCH_HEAD", "reading the fetched ref")?;
    let commit = git.rev_parse(&format!("{object}^{{commit}}"), "peeling the fetched ref")?;
    let tree_id = git.rev_parse(&format!("{commit}^{{tree}}"), "reading the fetched tree")?;
    Ok((object, tree_id, Tree { git, commit }))
}

fn fetch_repo(
    env: &Env,
    repository: &str,
    reference: &str,
    scratch: &Path,
    options: FetchOptions,
    policy: GitPolicy,
) -> Result<Git, FetchError> {
    validate_repository(repository)?;
    check_deadline(options.deadline)?;
    let scratch = env.cwd().join(scratch);
    let nonempty = || {
        FetchError::failed("scratch directory is not empty; retry with a fresh temporary directory")
    };
    let scratch_error =
        |error| FetchError::failed(format!("cannot prepare scratch directory: {error}"));
    match scratch
        .read_dir()
        .and_then(|mut entries| entries.next().transpose())
    {
        Ok(Some(_)) => return Err(nonempty()),
        Ok(None) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(scratch_error(error)),
    }
    let git = Git::new(env, scratch.clone(), options.deadline, policy)?;
    fs::create_dir_all(&scratch).map_err(scratch_error)?;
    // Reserve the Git directory so a second fetch cannot share this scratch repository.
    fs::create_dir(scratch.join(GIT_DIR)).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            nonempty()
        } else {
            scratch_error(error)
        }
    })?;
    git.local(&["init", "-q", "--template="], "git init", META_LIMIT)?;
    let remote = match policy {
        GitPolicy::Toolkit => {
            git.local(
                &["remote", "add", "origin", repository],
                "git remote add",
                META_LIMIT,
            )?;
            "origin"
        }
        GitPolicy::Source => repository,
    };
    let redirects: &[&str] = if matches!(policy, GitPolicy::Toolkit) && !options.follow_redirects {
        &["http.followRedirects=false"]
    } else {
        &[]
    };
    git.run(
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--depth",
            "1",
            "--no-recurse-submodules",
            "--",
            remote,
            reference,
        ],
        redirects,
        &format!("fetching {reference} from {repository}"),
        options.timeout,
        META_LIMIT,
    )?;
    Ok(git)
}

pub(crate) fn advertise_source(
    env: &Env,
    scratch: &Path,
    args: &[&str],
    deadline: Instant,
    limit: usize,
) -> Result<Output, TreeError> {
    let git = Git::new(env, scratch.to_owned(), Some(deadline), GitPolicy::Source)
        .map_err(|_| TreeError::Spawn(io::Error::other("cannot prepare source Git")))?;
    git.output(
        &git.env,
        args,
        &[],
        deadline.saturating_duration_since(Instant::now()),
        limit,
    )
}

fn check_deadline(deadline: Option<Instant>) -> Result<(), FetchError> {
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        Err(FetchError::failed(
            "toolkit fetch deadline expired; check your network connection and retry",
        ))
    } else {
        Ok(())
    }
}

pub(super) fn git_env(env: &Env) -> Result<Env, FetchError> {
    let mut clean = env.clone();
    for (name, value) in env.vars() {
        let key = name.to_string_lossy().to_ascii_uppercase();
        if PROXIES.contains(&key.as_str()) {
            let value = value.to_string_lossy();
            let tail = value
                .split_once("://")
                .map_or(value.as_ref(), |(_, tail)| tail);
            let authority = tail.split(['/', '?', '#']).next().unwrap_or_default();
            let malformed = authority.contains(['[', ']'])
                && url::Url::parse(&format!("http://{authority}")).is_err();
            if value.contains('@') || malformed {
                return Err(FetchError::failed(format!(
                    "{} is not a credential-free proxy; use a proxy without embedded credentials and retry",
                    name.to_string_lossy()
                )));
            }
        } else if !GIT_ENV.contains(&key.as_str()) {
            clean.remove(name);
        }
    }
    for (key, value) in [
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_ASKPASS", ""),
        ("SSH_ASKPASS", ""),
        ("GCM_INTERACTIVE", "never"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", NULL),
        ("GIT_CONFIG_SYSTEM", NULL),
        ("GIT_NO_REPLACE_OBJECTS", "1"),
        ("GIT_NO_LAZY_FETCH", "1"),
    ] {
        clean.set(key, value);
    }
    Ok(clean)
}

#[derive(Clone, Copy)]
enum GitPolicy {
    Toolkit,
    Source,
}

struct Git {
    scratch: PathBuf,
    command: Vec<OsString>,
    env: Env,
    deadline: Option<Instant>,
    policy: GitPolicy,
    _home: Option<ScratchDirectory>,
}

impl Git {
    fn new(
        env: &Env,
        scratch: PathBuf,
        deadline: Option<Instant>,
        policy: GitPolicy,
    ) -> Result<Self, FetchError> {
        let isolated = git_env(env)?;
        let Resolution::Found(command) = resolve(&isolated, "git", Rule::host()) else {
            return Err(FetchError(
                "OAH_GIT_MISSING",
                "git was not found on PATH".into(),
            ));
        };
        #[cfg(unix)]
        if matches!(policy, GitPolicy::Source) {
            crate::proc::resolve::check_executable_format(&command.source)
                .map_err(|_| FetchError::failed("unsupported Git executable"))?;
        }
        let (env, home) = match policy {
            GitPolicy::Toolkit => (env.clone(), None),
            GitPolicy::Source => {
                let (isolated, home) = git_home(env, isolated)?;
                (isolated, Some(home))
            }
        };
        Ok(Self {
            scratch,
            command: command.argv,
            env,
            deadline,
            policy,
            _home: home,
        })
    }

    fn rev_parse(&self, revision: &str, what: &str) -> Result<String, FetchError> {
        let bytes = self.local(&["rev-parse", "--verify", revision], what, META_LIMIT)?;
        let oid = String::from_utf8_lossy(&bytes).trim().to_owned();
        if !object_id(&oid) {
            return Err(FetchError::failed(format!(
                "git printed no object id for {revision}"
            )));
        }
        Ok(oid)
    }

    fn local(&self, args: &[&str], what: &str, limit: usize) -> Result<Vec<u8>, FetchError> {
        self.run(args, &[], what, FETCH_TIMEOUT, limit)
    }

    fn run(
        &self,
        args: &[&str],
        extra_config: &[&str],
        what: &str,
        timeout: Duration,
        limit: usize,
    ) -> Result<Vec<u8>, FetchError> {
        self.check_deadline()?;
        let toolkit_home;
        let env = match self.policy {
            GitPolicy::Toolkit => {
                toolkit_home = git_home(&self.env, git_env(&self.env)?)?;
                &toolkit_home.0
            }
            GitPolicy::Source => &self.env,
        };
        let output = self.output(env, args, extra_config, timeout, limit);
        self.check_deadline()?;
        let timed_out = || {
            FetchError::failed(format!(
                "{what} timed out; check your network connection and retry"
            ))
        };
        match output {
            Ok(output) if output.status.success() => Ok(output.stdout),
            Ok(output) => {
                let stderr = if args.starts_with(&["cat-file", "blob"]) {
                    output
                        .stderr
                        .into_iter()
                        .map(char::from)
                        .collect::<String>()
                } else {
                    String::from_utf8_lossy(&output.stderr).into_owned()
                };
                let detail: String = stderr.trim().chars().take(300).collect();
                Err(FetchError::failed(format!(
                    "{what} failed: {detail}; check the network and that the repository is public, then retry"
                )))
            }
            Err(TreeError::Timeout) => Err(timed_out()),
            Err(TreeError::TooLarge) => Err(FetchError::failed(format!(
                "{what} returned too much output"
            ))),
            Err(TreeError::Spawn(error) | TreeError::Wait(error)) => {
                Err(FetchError::failed(format!("{what} failed: {error}")))
            }
            Err(TreeError::Cancelled | TreeError::NotAbsolute) => {
                Err(FetchError::failed(format!("{what} could not run")))
            }
        }
    }

    fn output(
        &self,
        env: &Env,
        args: &[&str],
        extra_config: &[&str],
        timeout: Duration,
        limit: usize,
    ) -> Result<Output, TreeError> {
        let vars: Vec<_> = env
            .vars()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let hooks = format!("core.hooksPath={NULL}");
        let attrs = format!("core.attributesFile={NULL}");
        let policy_config: &[&str] = match self.policy {
            GitPolicy::Toolkit => &["protocol.file.allow=always"],
            GitPolicy::Source => &["protocol.file.allow=never", "http.followRedirects=false"],
        };
        let mut argv: Vec<&OsStr> = self.command[1..].iter().map(OsString::as_os_str).collect();
        for value in GIT_CONFIG
            .iter()
            .copied()
            .chain([hooks.as_str(), attrs.as_str()])
            .chain(policy_config.iter().copied())
            .chain(extra_config.iter().copied())
        {
            argv.extend([OsStr::new("-c"), OsStr::new(value)]);
        }
        // Keep Git's argument relative to scratch so Windows extended paths stay in the native cwd.
        argv.extend([OsStr::new("--git-dir"), OsStr::new(GIT_DIR)]);
        argv.extend(args.iter().map(OsStr::new));
        let deadline = self.deadline.map_or(timeout, |deadline| {
            timeout.min(deadline.saturating_duration_since(Instant::now()))
        });
        if deadline.is_zero() {
            return Err(TreeError::Timeout);
        }
        let run = TreeRun {
            program: Path::new(&self.command[0]),
            args: &argv,
            env: &vars,
            cwd: &self.scratch,
            deadline,
            stdout_limit: limit,
            stderr_limit: STDERR_LIMIT,
            grace: Duration::ZERO,
        };
        let cancel = CancelToken::new();
        match self.policy {
            GitPolicy::Toolkit => run_tree(&run, &cancel),
            GitPolicy::Source => run_tree_stdout(&run, &cancel),
        }
    }

    fn check_deadline(&self) -> Result<(), FetchError> {
        check_deadline(self.deadline)
    }
}

fn git_home(env: &Env, mut isolated: Env) -> Result<(Env, ScratchDirectory), FetchError> {
    let home = create_eval(env, "oah-git-home-")
        .map_err(|error| FetchError::failed(format!("cannot create isolated Git home: {error}")))?;
    for key in ["HOME", "USERPROFILE", "XDG_CONFIG_HOME", "CURL_HOME"] {
        isolated.set(key, home.environment_path());
    }
    Ok((isolated, home))
}

#[cfg(test)]
mod tests;
