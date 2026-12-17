use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::fsx::skill_publish::{Content, EntryKind, EntryType, Folder};
use crate::paths::{Env, canonical_folder, find_git};
use crate::proc::{
    Output,
    tree::{TreeError, TreeRun, run_tree_input},
};

use super::super::runner::path_outside;
use super::{Error, Gate, input_error, lower_hex, names, records};

mod committed;
pub(super) use committed::Committed;
mod objects;
mod system;
mod user;

const META_LIMIT: usize = 16 << 10;
const OUTPUT_LIMIT: usize = 16 << 20;
const CONFIG_LIMIT: usize = 1 << 20;
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HISTORY: usize = 10_000;
const NULL: &str = if cfg!(windows) { "nul" } else { "/dev/null" };
const CONFIG: &str = "[core]\nrepositoryFormatVersion=";

pub(super) struct Git<'a> {
    gate: &'a Gate<'a>,
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
    user: user::User,
    _scratch: tempfile::TempDir,
    scratch: PathBuf,
    canonical_project_dirs: [PathBuf; 2],
}

pub(super) struct Observed {
    pub(super) head: String,
    pub(super) index: Vec<u8>,
    pub(super) status: Vec<u8>,
    pub(super) admin_stamp: AdminStamp,
    pub(super) history: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct AdminStamp {
    bytes: [u8; 32],
    index_modified: Option<SystemTime>,
}

pub(super) struct Executable {
    pub(super) program: PathBuf,
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    pub(super) path: OsString,
    project_dirs: [PathBuf; 2],
}

impl Executable {
    pub(super) fn find(env: &Env, root: &Path, common: &Path) -> Result<Self, Error> {
        let main = common.parent().ok_or(Error::GitUnavailable)?;
        let path = env
            .var("PATH")
            .and_then(|path| path_outside(path, root))
            .and_then(|path| path_outside(&path, main))
            .ok_or(Error::GitUnavailable)?;
        let program =
            find_git(&env.clone().with("PATH", &path)).map_err(|_| Error::GitUnavailable)?;
        let program = fs::canonicalize(program).map_err(|_| Error::GitUnavailable)?;
        let real_main = fs::canonicalize(main).map_err(|_| Error::GitUnavailable)?;
        let real_root = fs::canonicalize(root).map_err(|_| Error::GitUnavailable)?;
        if program.starts_with(&real_main)
            || program.starts_with(&real_root)
            || (cfg!(windows)
                && !program
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
        {
            return Err(Error::GitUnavailable);
        }
        Ok(Self {
            program,
            #[cfg(any(target_os = "macos", target_os = "linux", windows))]
            path,
            project_dirs: [real_root, real_main],
        })
    }
}

impl<'a> Git<'a> {
    pub(super) fn open(gate: &'a Gate<'a>, env: &Env) -> Result<Self, Error> {
        let selection = gate.worktree;
        let Executable {
            program,
            project_dirs: canonical_project_dirs,
            ..
        } = Executable::find(env, &selection.root, &selection.common_path)?;
        let user = user::User::new(env, &program)?;
        let scratch = tempfile::Builder::new()
            .prefix("oah-impact-read-")
            .tempdir()
            .map_err(|_| Error::Io)?;
        let dir = canonical_folder(scratch.path()).map_err(|_| Error::Io)?;
        if project_contains(&dir, &canonical_project_dirs).map_err(|_| Error::Io)? {
            return Err(Error::UnsafePath);
        }
        let vars = ["SYSTEMROOT", "SYSTEMDRIVE", "WINDIR"]
            .into_iter()
            .filter_map(|name| env.var(name).map(|value| (name.into(), value.to_owned())))
            .chain(
                [
                    ("LC_ALL", "C"),
                    ("GIT_CONFIG_NOSYSTEM", "1"),
                    ("GIT_CONFIG_GLOBAL", NULL),
                    ("GIT_ATTR_NOSYSTEM", "1"),
                    ("GIT_NO_REPLACE_OBJECTS", "1"),
                    ("GIT_OPTIONAL_LOCKS", "0"),
                    ("GIT_TERMINAL_PROMPT", "0"),
                    ("GIT_NO_LAZY_FETCH", "1"),
                    ("GIT_ALLOW_PROTOCOL", ":"),
                ]
                .into_iter()
                .map(|(name, value)| (name.into(), value.into())),
            )
            .chain(
                ["HOME", "XDG_CONFIG_HOME", "TEMP", "TMP", "TMPDIR"]
                    .into_iter()
                    .map(|name| (name.into(), dir.as_os_str().to_owned())),
            )
            .collect();
        let mut git = Self {
            gate,
            program,
            user,
            env: vars,
            _scratch: scratch,
            scratch: dir,
            canonical_project_dirs,
        };
        let version = git.run(&["--version".into()], &[], &[], PROBE_TIMEOUT, META_LIMIT)?;
        let version = std::str::from_utf8(&version)
            .map_err(|_| Error::GitUnavailable)?
            .strip_prefix("git version ")
            .ok_or(Error::GitUnavailable)?;
        let mut parts = version.split('.');
        let major = parts.next().and_then(|part| part.parse::<u32>().ok());
        let minor = parts.next().and_then(|part| part.parse::<u32>().ok());
        if major.zip(minor).is_none_or(|version| version < (2, 31)) {
            return Err(Error::GitUnavailable);
        }
        if cfg!(windows) && !version.contains(".windows.") {
            git.user.refuse_system_projection();
        }
        Ok(git)
    }

    pub(super) fn observe(
        &self,
        timeout: Duration,
        history_limit: Option<usize>,
    ) -> Result<Observed, Error> {
        if history_limit.is_some_and(|limit| limit > MAX_HISTORY) {
            return Err(Error::Limit);
        }
        let common = &self.gate.worktree.common;
        let admin = self.gate.worktree.admin()?;
        let index = read_index(&admin)?;
        let config = read(common, "config", CONFIG_LIMIT)?.unwrap_or_default();
        let system = self.system_files()?;
        let profile = self.profile(&config, &system)?;
        let head_record = read(&admin, "HEAD", META_LIMIT)?.ok_or(Error::GitFailed)?;
        let head = head(common, &head_record, profile.width)?;
        let shallow = read(common, "shallow", CONFIG_LIMIT)?;
        let info = optional_folder(common, "info")?;
        let (ignore, attributes) = match &info {
            Some(info) => (
                read(info, "exclude", CONFIG_LIMIT)?,
                read(info, "attributes", CONFIG_LIMIT)?,
            ),
            None => (None, None),
        };

        // Only fixed settings and held input bytes enter the private admin dir.
        // A live repository config could add a clean/process filter after probing it.
        let temp = self.private_repo(
            profile.width,
            format!("{head}\n").as_bytes(),
            shallow.as_deref(),
        )?;
        let dir = temp.path();
        fs::create_dir(dir.join("info")).map_err(|_| Error::Io)?;
        if let Some((bytes, modified)) = &index {
            let path = dir.join("index");
            fs::write(&path, bytes).map_err(|_| Error::Io)?;
            // Git uses the index timestamp to detect racily clean files.
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .and_then(|file| file.set_modified(*modified))
                .map_err(|_| Error::Io)?;
        }
        put(dir, "info/exclude", ignore.as_deref())?;
        put(dir, "info/attributes", attributes.as_deref())?;
        put(dir, "user-ignore", profile.ignore.as_deref())?;
        let objects = common.folder("objects").map_err(input_error)?;
        self.check_objects(&objects)?;
        let object_env = self.object_env();
        self.verify_commit(&head, dir, timeout, &object_env)?;
        let prefix = self.prefix(
            dir,
            &self.gate.worktree.root,
            &profile.flags,
            profile.ignore.is_some(),
        );
        let listing = self.repo_command(&prefix, &["ls-files", "-s", "-z"], timeout, &[])?;
        self.check_objects(&objects)?;
        let status = self.repo_command(
            &prefix,
            &[
                "status",
                "--porcelain=v2",
                "-z",
                "--untracked-files=all",
                "--no-renames",
                "--ignore-submodules=all",
            ],
            timeout,
            &object_env,
        )?;
        self.check_objects(&objects)?;
        let history = if let Some(limit) = history_limit {
            let output = self.history(&prefix, &head, limit, timeout, &object_env)?;
            self.check_objects(&objects)?;
            output
        } else {
            Vec::new()
        };
        admin.check().map_err(input_error)?;
        if let Some(info) = info {
            info.check().map_err(input_error)?;
        }
        if self.system_files()? != system {
            return Err(Error::ChangedDuringCapture);
        }
        let mut digest = Sha256::new();
        for item in [
            Some(config.as_slice()),
            system.config.as_deref(),
            system.attributes.as_deref(),
            Some(head_record.as_slice()),
            shallow.as_deref(),
            index.as_ref().map(|(bytes, _)| bytes.as_slice()),
            ignore.as_deref(),
            attributes.as_deref(),
            profile.ignore.as_deref(),
            Some(profile.flags.join("\0").as_bytes()),
        ] {
            match item {
                Some(bytes) => {
                    digest.update((bytes.len() as u64).to_be_bytes());
                    digest.update(bytes);
                }
                None => digest.update(u64::MAX.to_be_bytes()),
            }
        }
        Ok(Observed {
            head,
            index: listing,
            status,
            history,
            admin_stamp: AdminStamp {
                bytes: digest.finalize().into(),
                index_modified: index.map(|(_, modified)| modified),
            },
        })
    }

    fn private_repo(
        &self,
        width: usize,
        head: &[u8],
        shallow: Option<&[u8]>,
    ) -> Result<tempfile::TempDir, Error> {
        let temp = tempfile::Builder::new()
            .prefix("git-")
            .tempdir_in(&self.scratch)
            .map_err(|_| Error::Io)?;
        let dir = temp.path();
        fs::create_dir(dir.join("objects")).map_err(|_| Error::Io)?;
        fs::create_dir(dir.join("refs")).map_err(|_| Error::Io)?;
        let config = if width == 40 {
            format!("{CONFIG}0\n")
        } else {
            format!("{CONFIG}1\n[extensions]\nobjectFormat=sha256\n")
        };
        put(dir, "HEAD", Some(head))?;
        put(dir, "config", Some(config.as_bytes()))?;
        put(dir, "shallow", shallow)?;
        Ok(temp)
    }

    fn object_env(&self) -> [(OsString, OsString); 1] {
        [(
            "GIT_OBJECT_DIRECTORY".into(),
            self.gate
                .worktree
                .common_path
                .join("objects")
                .into_os_string(),
        )]
    }

    fn history(
        &self,
        prefix: &[OsString],
        head: &str,
        limit: usize,
        timeout: Duration,
        env: &[(OsString, OsString)],
    ) -> Result<Vec<u8>, Error> {
        if limit > MAX_HISTORY {
            return Err(Error::Limit);
        }
        self.repo_command(
            prefix,
            &[
                "log",
                "--no-renames",
                "--name-only",
                "-z",
                "--format=%x00%H",
                &format!("-n{limit}"),
                head,
                "--",
            ],
            timeout,
            env,
        )
    }

    pub(super) fn local_config(&self) -> Result<Vec<u8>, Error> {
        let config = read(&self.gate.worktree.common, "config", CONFIG_LIMIT)?.unwrap_or_default();
        self.parse_config(&config)
    }

    pub(super) fn symbolic_branch(&self) -> Result<Option<String>, Error> {
        let admin = self.gate.worktree.admin()?;
        let head = read(&admin, "HEAD", META_LIMIT)?.ok_or(Error::GitFailed)?;
        Ok(line(&head)?
            .strip_prefix("ref: refs/heads/")
            .map(str::to_owned))
    }

    pub(super) fn worktree_head(&self, width: usize) -> Result<String, Error> {
        let admin = self.gate.worktree.admin()?;
        let record = read(&admin, "HEAD", META_LIMIT)?.ok_or(Error::GitFailed)?;
        head(&self.gate.worktree.common, &record, width)
    }

    fn parse_config(&self, config: &[u8]) -> Result<Vec<u8>, Error> {
        if config.is_empty() {
            return Ok(Vec::new());
        }
        let args = ["config", "--file", "-", "--no-includes", "-z", "--list"].map(OsString::from);
        self.run(&args, &[], config, PROBE_TIMEOUT, CONFIG_LIMIT)
            .map_err(|error| {
                if error == Error::GitFailed {
                    Error::UnsafeGitConfig
                } else {
                    error
                }
            })
    }

    fn apply_config(&self, profile: &mut Profile, config: &[u8], local: bool) -> Result<(), Error> {
        let parsed = self.parse_config(config)?;
        for entry in records(&parsed)? {
            let (key, value) = config_pair(entry);
            match key {
                "extensions.objectformat" if local && value == "sha256" => profile.width = 64,
                "extensions.objectformat" if local && value == "sha1" => profile.width = 40,
                "extensions.relativeworktrees"
                    if local
                        && (git_false(value)
                            || matches!(
                                value.to_ascii_lowercase().as_str(),
                                "true" | "yes" | "on" | "1"
                            )) => {}
                "core.repositoryformatversion" if matches!(value, "0" | "1") => {}
                "core.bare"
                | "core.splitindex"
                | "core.sparsecheckout"
                | "core.sparsecheckoutcone"
                | "index.sparse"
                    if git_false(value) => {}
                "core.excludesfile" if user::null(value) => profile.excludes = None,
                "core.excludesfile" if !local => profile.excludes = Some(self.exclude_path(value)?),
                "core.attributesfile" if user::null(value) => profile.attributes = false,
                "core.filemode"
                | "core.ignorecase"
                | "core.symlinks"
                | "core.autocrlf"
                | "core.eol"
                | "core.safecrlf"
                | "core.precomposeunicode"
                | "core.checkstat"
                | "core.trustctime"
                | "core.ignorestat" => profile.push_flag(key, value)?,
                "core.repositoryformatversion"
                | "core.bare"
                | "core.worktree"
                | "core.splitindex"
                | "core.sparsecheckout"
                | "core.sparsecheckoutcone"
                | "index.sparse"
                | "core.excludesfile"
                | "core.attributesfile"
                | "include.path" => return Err(Error::UnsafeGitConfig),
                key if key.starts_with("includeif.") || key.starts_with("extensions.") => {
                    return Err(Error::UnsafeGitConfig);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn prefix(&self, dir: &Path, worktree: &Path, flags: &[String], ignore: bool) -> Vec<OsString> {
        let mut args = ["--no-pager", "--no-optional-locks", "--literal-pathspecs"]
            .map(OsString::from)
            .to_vec();
        for flag in [
            "core.quotepath=false",
            "core.fsmonitor=false",
            "core.untrackedcache=false",
            "core.commitGraph=false",
            "core.multiPackIndex=false",
            "maintenance.auto=false",
            "protocol.allow=never",
            "status.submoduleSummary=false",
            "submodule.recurse=false",
        ]
        .into_iter()
        .chain(flags.iter().map(String::as_str))
        {
            args.extend(["-c".into(), flag.into()]);
        }
        if ignore {
            let mut flag = OsString::from("core.excludesFile=");
            flag.push(dir.join("user-ignore"));
            args.extend(["-c".into(), flag]);
        }
        args.extend([
            "--git-dir".into(),
            dir.as_os_str().to_owned(),
            "--work-tree".into(),
            worktree.as_os_str().to_owned(),
        ]);
        args
    }

    fn repo_command(
        &self,
        prefix: &[OsString],
        command: &[&str],
        timeout: Duration,
        extra_env: &[(OsString, OsString)],
    ) -> Result<Vec<u8>, Error> {
        let mut args = prefix.to_vec();
        args.extend(command.iter().map(OsString::from));
        self.run(&args, extra_env, &[], timeout, OUTPUT_LIMIT)
    }

    fn verify_commit(
        &self,
        head: &str,
        dir: &Path,
        timeout: Duration,
        env: &[(OsString, OsString)],
    ) -> Result<(), Error> {
        let args = [
            "-c".into(),
            "core.multiPackIndex=false".into(),
            "--git-dir".into(),
            dir.as_os_str().to_owned(),
            "cat-file".into(),
            "-t".into(),
            head.into(),
        ];
        let kind = self.run(&args, env, &[], timeout, META_LIMIT)?;
        if kind
            .strip_suffix(b"\r\n")
            .or_else(|| kind.strip_suffix(b"\n"))
            != Some(b"commit")
        {
            return Err(Error::GitOutput);
        }
        Ok(())
    }

    fn run(
        &self,
        args: &[OsString],
        extra_env: &[(OsString, OsString)],
        stdin: &[u8],
        timeout: Duration,
        stdout_limit: usize,
    ) -> Result<Vec<u8>, Error> {
        let output = self.run_output(args, extra_env, stdin, timeout, stdout_limit)?;
        if output.status.success() && output.stderr.is_empty() {
            Ok(output.stdout)
        } else {
            Err(Error::GitFailed)
        }
    }

    fn run_output(
        &self,
        args: &[OsString],
        extra_env: &[(OsString, OsString)],
        stdin: &[u8],
        timeout: Duration,
        stdout_limit: usize,
    ) -> Result<Output, Error> {
        self.gate.check()?;
        let env = self
            .env
            .iter()
            .chain(extra_env)
            .cloned()
            .collect::<Vec<_>>();
        let args = args.iter().map(OsString::as_os_str).collect::<Vec<_>>();
        let output = run_tree_input(
            &TreeRun {
                program: &self.program,
                args: &args,
                env: &env,
                cwd: &self.scratch,
                deadline: timeout.min(self.gate.remaining()?),
                stdout_limit,
                stderr_limit: META_LIMIT,
                grace: Duration::ZERO,
            },
            self.gate.cancel,
            stdin,
        )
        .map_err(|error| match error {
            TreeError::NotAbsolute | TreeError::Spawn(_) => Error::GitUnavailable,
            TreeError::Wait(_) => Error::GitFailed,
            TreeError::TooLarge => Error::Limit,
            TreeError::Timeout => Error::TimedOut,
            TreeError::Cancelled => Error::Cancelled,
        })?;
        self.gate.check()?;
        Ok(output)
    }
}

fn project_contains(path: &Path, canonical_project_dirs: &[PathBuf; 2]) -> std::io::Result<bool> {
    let canonical = fs::canonicalize(path)?;
    Ok(canonical_project_dirs
        .iter()
        .any(|dir| canonical.starts_with(dir)))
}

#[cfg(test)]
#[test]
fn project_containment_uses_the_same_canonical_representation() {
    #[cfg(windows)]
    let fixture = tempfile::tempdir_in(std::env::var_os("USERPROFILE").unwrap()).unwrap();
    #[cfg(not(windows))]
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("worktree");
    let child = root.join("child");
    let main = fixture.path().join("main");
    let sibling = fixture.path().join("worktree sibling");
    fs::create_dir_all(&child).unwrap();
    fs::create_dir(&main).unwrap();
    fs::create_dir(&sibling).unwrap();

    let canonical_project_dirs = [
        fs::canonicalize(&root).unwrap(),
        fs::canonicalize(&main).unwrap(),
    ];
    for dir in [&root, &child, &main] {
        let canonical = fs::canonicalize(dir).unwrap();
        let for_git = canonical_folder(dir).unwrap();
        #[cfg(windows)]
        assert_ne!(for_git, canonical);
        assert!(project_contains(&for_git, &canonical_project_dirs).unwrap());
        assert!(project_contains(&canonical, &canonical_project_dirs).unwrap());
    }
    assert!(!project_contains(&sibling, &canonical_project_dirs).unwrap());
    assert!(project_contains(&child.join("missing"), &canonical_project_dirs).is_err());
}

struct Profile {
    width: usize,
    flags: Vec<String>,
    excludes: Option<PathBuf>,
    attributes: bool,
    ignore: Option<Vec<u8>>,
}

impl Profile {
    fn push_flag(&mut self, key: &str, value: &str) -> Result<(), Error> {
        if self.flags.len() >= 64 || value.len() > 64 {
            return Err(Error::Limit);
        }
        self.flags.push(format!("{key}={value}"));
        Ok(())
    }
}

fn config_pair(entry: &str) -> (&str, &str) {
    entry.split_once('\n').unwrap_or((entry, "true"))
}

fn git_false(value: &str) -> bool {
    value.is_empty()
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "false" | "no" | "off" | "0"
        )
}

fn head(common: &Folder, raw: &[u8], width: usize) -> Result<String, Error> {
    let text = line(raw)?;
    let Some(reference) = text.strip_prefix("ref: ") else {
        return checked_oid(text, width);
    };
    if !reference.starts_with("refs/") || reference.split('/').any(|name| name.ends_with(".lock")) {
        return Err(Error::GitOutput);
    }
    let mut parts = names(reference)?.peekable();
    let mut dir = Some(common.clone());
    while let (Some(part), Some(parent)) = (parts.next(), dir.take()) {
        if parts.peek().is_none() {
            if let Some(loose) = read(&parent, part, META_LIMIT)? {
                return checked_oid(line(&loose)?, width);
            }
        } else {
            dir = optional_folder(&parent, part)?;
        }
    }
    if let Some(packed) = read(common, "packed-refs", OUTPUT_LIMIT)? {
        let text = std::str::from_utf8(&packed).map_err(|_| Error::GitOutput)?;
        let mut found = None;
        for row in text.lines().filter(|row| !row.starts_with(['#', '^'])) {
            let (oid, name) = row.split_once(' ').ok_or(Error::GitOutput)?;
            if name == reference {
                if found.is_some() {
                    return Err(Error::GitOutput);
                }
                found = Some(checked_oid(oid, width)?);
            }
        }
        if let Some(found) = found {
            return Ok(found);
        }
    }
    Err(Error::NoCommit)
}

fn checked_oid(oid: &str, width: usize) -> Result<String, Error> {
    if !lower_hex(oid, width) || oid.bytes().all(|byte| byte == b'0') {
        return Err(Error::GitOutput);
    }
    Ok(oid.to_owned())
}

fn line(bytes: &[u8]) -> Result<&str, Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::GitOutput)?;
    let line = text.strip_suffix('\n').ok_or(Error::GitOutput)?;
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.is_empty() || line.contains(['\n', '\r', '\0']) {
        return Err(Error::GitOutput);
    }
    Ok(line)
}

fn optional_folder(parent: &Folder, name: &str) -> Result<Option<Folder>, Error> {
    match parent.working_entry_type(name).map_err(input_error)? {
        None => Ok(None),
        Some(EntryType::Folder) => parent.working_folder(name).map(Some).map_err(input_error),
        _ => Err(Error::UnsafePath),
    }
}

fn read(folder: &Folder, name: &str, limit: usize) -> Result<Option<Vec<u8>>, Error> {
    folder.check().map_err(input_error)?;
    let data = match folder.working_entry_type(name).map_err(input_error)? {
        None => None,
        Some(EntryType::File) => match folder
            .read_working_file(name, limit as u64)
            .map_err(input_error)?
        {
            Content::Bytes(bytes) => Some(bytes),
            Content::TooLarge => return Err(Error::Limit),
        },
        _ => return Err(Error::UnsafePath),
    };
    folder.check().map_err(input_error)?;
    Ok(data)
}

fn read_index(folder: &Folder) -> Result<Option<(Vec<u8>, SystemTime)>, Error> {
    let data = match folder.entry_type("index").map_err(input_error)? {
        None => None,
        Some(EntryType::File) => {
            let (content, modified) = folder
                .read_with_modified("index", OUTPUT_LIMIT as u64)
                .map_err(input_error)?;
            let Content::Bytes(bytes) = content else {
                return Err(Error::Limit);
            };
            Some((bytes, modified))
        }
        _ => return Err(Error::UnsafePath),
    };
    folder.check().map_err(input_error)?;
    Ok(data)
}

fn put(dir: &Path, name: &str, data: Option<&[u8]>) -> Result<(), Error> {
    if let Some(bytes) = data {
        fs::write(dir.join(name), bytes).map_err(|_| Error::Io)?;
    }
    Ok(())
}
