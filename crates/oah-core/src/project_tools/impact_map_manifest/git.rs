use std::ffi::{OsStr, OsString};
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

const META_LIMIT: usize = 16 << 10;
const OUTPUT_LIMIT: usize = 16 << 20;
const CONFIG_LIMIT: usize = 1 << 20;
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const NULL: &str = if cfg!(windows) { "nul" } else { "/dev/null" };
const CONFIG: &str = "[core]\nrepositoryFormatVersion=";

pub(super) struct Git<'a> {
    gate: &'a Gate<'a>,
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
    _scratch: tempfile::TempDir,
    scratch: PathBuf,
}

pub(super) struct Observed {
    pub(super) head: String,
    pub(super) index: Vec<u8>,
    pub(super) status: Vec<u8>,
    pub(super) admin_stamp: AdminStamp,
}

#[derive(PartialEq, Eq)]
pub(super) struct AdminStamp {
    bytes: [u8; 32],
    index_modified: Option<SystemTime>,
}

impl<'a> Git<'a> {
    pub(super) fn open(gate: &'a Gate<'a>, env: &Env) -> Result<Self, Error> {
        let selection = gate.worktree;
        let main = selection
            .common_path
            .parent()
            .ok_or(Error::GitUnavailable)?;
        let path = env
            .var("PATH")
            .and_then(|path| path_outside(path, &selection.root))
            .and_then(|path| path_outside(&path, main))
            .ok_or(Error::GitUnavailable)?;
        let program =
            find_git(&env.clone().with("PATH", path)).map_err(|_| Error::GitUnavailable)?;
        let program = fs::canonicalize(program).map_err(|_| Error::GitUnavailable)?;
        let real_main = fs::canonicalize(main).map_err(|_| Error::GitUnavailable)?;
        let real_root = fs::canonicalize(&selection.root).map_err(|_| Error::GitUnavailable)?;
        if program.starts_with(real_main)
            || program.starts_with(real_root)
            || (cfg!(windows)
                && !program
                    .extension()
                    .and_then(OsStr::to_str)
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
        {
            return Err(Error::GitUnavailable);
        }
        for key in ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM"] {
            if env
                .non_empty(key)
                .is_some_and(|value| value != OsStr::new(NULL))
            {
                return Err(Error::UnsafeGitConfig);
            }
        }
        let scratch = tempfile::Builder::new()
            .prefix("oah-impact-read-")
            .tempdir()
            .map_err(|_| Error::Io)?;
        let dir = canonical_folder(scratch.path()).map_err(|_| Error::Io)?;
        if dir.starts_with(&selection.root) || dir.starts_with(main) {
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
        let git = Self {
            gate,
            program,
            env: vars,
            _scratch: scratch,
            scratch: dir,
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
        Ok(git)
    }

    pub(super) fn observe(&self, timeout: Duration) -> Result<Observed, Error> {
        let common = &self.gate.worktree.common;
        let admin = self.gate.worktree.admin()?;
        let index = read_index(&admin)?;
        let config = read(common, "config", CONFIG_LIMIT)?.unwrap_or_default();
        let profile = self.profile(&config)?;
        let head_record = read(&admin, "HEAD", META_LIMIT)?.ok_or(Error::GitFailed)?;
        let head = head(common, &head_record, profile.width)?;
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
        let temp = tempfile::Builder::new()
            .prefix("git-")
            .tempdir_in(&self.scratch)
            .map_err(|_| Error::Io)?;
        let dir = temp.path();
        fs::create_dir(dir.join("objects")).map_err(|_| Error::Io)?;
        fs::create_dir(dir.join("refs")).map_err(|_| Error::Io)?;
        fs::create_dir(dir.join("info")).map_err(|_| Error::Io)?;
        put(dir, "HEAD", Some(b"ref: refs/heads/oah-capture-unborn\n"))?;
        let config_text = if profile.width == 40 {
            format!("{CONFIG}0\n")
        } else {
            format!("{CONFIG}1\n[extensions]\nobjectFormat=sha256\n")
        };
        put(dir, "config", Some(config_text.as_bytes()))?;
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
        self.verify_commit(&head, dir, timeout)?;
        let prefix = self.prefix(dir, &profile);
        let listing = self.repo_command(&prefix, &["ls-files", "-s", "-z"], timeout)?;
        // The unborn HEAD changes the staged column. The released manifest only
        // uses the worktree column and the untracked and unmerged records.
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
        )?;
        admin.check().map_err(input_error)?;
        if let Some(info) = info {
            info.check().map_err(input_error)?;
        }
        let mut digest = Sha256::new();
        for item in [
            Some(config.as_slice()),
            Some(head_record.as_slice()),
            index.as_ref().map(|(bytes, _)| bytes.as_slice()),
            ignore.as_deref(),
            attributes.as_deref(),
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
            admin_stamp: AdminStamp {
                bytes: digest.finalize().into(),
                index_modified: index.map(|(_, modified)| modified),
            },
        })
    }

    fn profile(&self, config: &[u8]) -> Result<Profile, Error> {
        let mut profile = Profile {
            width: 40,
            flags: Vec::new(),
        };
        if config.is_empty() {
            return Ok(profile);
        }
        let args = ["config", "--file", "-", "--no-includes", "-z", "--list"].map(OsString::from);
        let parsed = self
            .run(&args, &[], config, PROBE_TIMEOUT, CONFIG_LIMIT)
            .map_err(|error| {
                if error == Error::GitFailed {
                    Error::UnsafeGitConfig
                } else {
                    error
                }
            })?;
        for entry in records(&parsed)? {
            let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
            match key {
                "extensions.objectformat" if value == "sha256" => profile.width = 64,
                "extensions.objectformat" if value == "sha1" => profile.width = 40,
                "core.repositoryformatversion" if matches!(value, "0" | "1") => {}
                "core.bare"
                | "core.splitindex"
                | "core.sparsecheckout"
                | "core.sparsecheckoutcone"
                | "index.sparse"
                    if git_false(value) => {}
                "core.excludesfile" | "core.attributesfile" if value == NULL => {}
                "core.filemode"
                | "core.ignorecase"
                | "core.symlinks"
                | "core.autocrlf"
                | "core.eol"
                | "core.safecrlf"
                | "core.precomposeunicode"
                | "core.checkstat"
                | "core.trustctime"
                | "core.ignorestat" => {
                    if profile.flags.len() >= 64 || value.len() > 64 {
                        return Err(Error::Limit);
                    }
                    profile.flags.push(format!("{key}={value}"));
                }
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
        Ok(profile)
    }

    fn prefix(&self, dir: &Path, profile: &Profile) -> Vec<OsString> {
        let mut args = ["--no-pager", "--no-optional-locks", "--literal-pathspecs"]
            .map(OsString::from)
            .to_vec();
        for flag in [
            "core.quotepath=false",
            "core.fsmonitor=false",
            "core.untrackedcache=false",
            "core.commitGraph=false",
            "maintenance.auto=false",
            "protocol.allow=never",
            "status.submoduleSummary=false",
            "submodule.recurse=false",
        ]
        .into_iter()
        .chain(profile.flags.iter().map(String::as_str))
        {
            args.extend(["-c".into(), flag.into()]);
        }
        args.extend([
            "--git-dir".into(),
            dir.as_os_str().to_owned(),
            "--work-tree".into(),
            self.gate.worktree.root.as_os_str().to_owned(),
        ]);
        args
    }

    fn repo_command(
        &self,
        prefix: &[OsString],
        command: &[&str],
        timeout: Duration,
    ) -> Result<Vec<u8>, Error> {
        let mut args = prefix.to_vec();
        args.extend(command.iter().map(OsString::from));
        self.run(&args, &[], &[], timeout, OUTPUT_LIMIT)
    }

    fn verify_commit(&self, head: &str, dir: &Path, timeout: Duration) -> Result<(), Error> {
        let objects_path = self.gate.worktree.common_path.join("objects");
        let objects = self
            .gate
            .worktree
            .common
            .folder("objects")
            .map_err(input_error)?;
        check_objects(&objects, head)?;
        let args = [
            "-c".into(),
            "core.multiPackIndex=false".into(),
            "--git-dir".into(),
            dir.as_os_str().to_owned(),
            "cat-file".into(),
            "-t".into(),
            head.into(),
        ];
        let env = [("GIT_OBJECT_DIRECTORY".into(), objects_path.into_os_string())];
        let kind = self.run(&args, &env, &[], timeout, META_LIMIT)?;
        objects.check().map_err(input_error)?;
        check_objects(&objects, head)?;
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
        self.gate.check()?;
        let env = self
            .env
            .iter()
            .chain(extra_env)
            .cloned()
            .collect::<Vec<_>>();
        let args = args.iter().map(OsString::as_os_str).collect::<Vec<_>>();
        let Output {
            status,
            stdout,
            stderr,
        } = run_tree_input(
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
        if status.success() && stderr.is_empty() {
            Ok(stdout)
        } else {
            Err(Error::GitFailed)
        }
    }
}

struct Profile {
    width: usize,
    flags: Vec<String>,
}

fn git_false(value: &str) -> bool {
    value.is_empty()
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "false" | "no" | "off" | "0"
        )
}

fn check_objects(objects: &Folder, head: &str) -> Result<(), Error> {
    if let Some(info) = optional_folder(objects, "info")? {
        for name in ["alternates", "http-alternates"] {
            if info.entry_type(name).map_err(input_error)?.is_some() {
                return Err(Error::UnsafeGitConfig);
            }
        }
        info.check().map_err(input_error)?;
    }
    if let Some(pack) = optional_folder(objects, "pack")? {
        let listing = pack.list(10_000).map_err(input_error)?;
        if listing.truncated {
            return Err(Error::Limit);
        }
        for entry in listing.entries {
            if entry.kind != EntryKind::File || entry.name.ends_with(".promisor") {
                return Err(Error::UnsafeGitConfig);
            }
        }
        pack.check().map_err(input_error)?;
    }
    let (subdir, loose) = head.split_at(2);
    if let Some(dir) = optional_folder(objects, subdir)?
        && !matches!(
            dir.entry_type(loose).map_err(input_error)?,
            None | Some(EntryType::File)
        )
    {
        return Err(Error::UnsafePath);
    }
    objects.check().map_err(input_error)?;
    Ok(())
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
    match parent.entry_type(name).map_err(input_error)? {
        None => Ok(None),
        Some(EntryType::Folder) => parent.folder(name).map(Some).map_err(input_error),
        _ => Err(Error::UnsafePath),
    }
}

fn read(folder: &Folder, name: &str, limit: usize) -> Result<Option<Vec<u8>>, Error> {
    folder.check().map_err(input_error)?;
    let data = match folder.entry_type(name).map_err(input_error)? {
        None => None,
        Some(EntryType::File) => match folder.read(name, limit as u64).map_err(input_error)? {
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
