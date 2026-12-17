use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::lease_document::{LeaseWriteError, design_status, validation};
#[cfg(unix)]
use crate::paths::native_git_path;
use crate::paths::{Env, find_git};
use crate::{proc, scope};

const GIT_LIMIT: usize = 32 * 1024 * 1024;
const GIT_TIMEOUT: Duration = Duration::from_secs(30);
pub(in crate::lease_document) const UNKNOWN: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";
pub(in crate::lease_document) const DIFF: &[&str] = &[
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "--ignore-submodules=none",
    "--name-only",
    "-z",
];
pub(in crate::lease_document) const UNTRACKED: &[&str] =
    &["ls-files", "--others", "--exclude-standard", "-z"];

pub(in crate::lease_document) struct Git<'a> {
    env: &'a Env,
    program: PathBuf,
    observed_untracked: Option<(&'a Path, &'a [u8])>,
}

struct Budget {
    read_time: Duration,
    paths: usize,
}

#[derive(Default)]
struct IndexEntry {
    stage: Vec<Vec<u8>>,
    gitlink: Option<bool>,
}

type Snapshot = BTreeMap<String, String>;

impl<'a> Git<'a> {
    pub(in crate::lease_document) fn new(env: &'a Env) -> Result<Self, LeaseWriteError> {
        let program = find_git(env)
            .map_err(|_| LeaseWriteError::new("OAH_GIT_MISSING", "git was not found on PATH"))?;
        Ok(Self {
            env,
            program,
            observed_untracked: None,
        })
    }

    pub(in crate::lease_document) fn with_untracked(
        mut self,
        root: &'a Path,
        listing: Option<&'a [u8]>,
    ) -> Self {
        self.observed_untracked = listing.map(|listing| (root, listing));
        self
    }

    pub(in crate::lease_document) fn run(
        &self,
        root: &Path,
        args: &[&str],
        limit: usize,
    ) -> Result<proc::Output, LeaseWriteError> {
        let argv = [&["--no-pager", "--literal-pathspecs"][..], args].concat();
        proc::run_args_in(
            self.env,
            &self.program,
            &argv,
            GIT_TIMEOUT,
            limit,
            Some(root),
            None,
        )
        .map_err(|error| {
            LeaseWriteError::new(
                "OAH_GIT_MISSING",
                format!("git {} in {}: {error}", args[0], root.display()),
            )
        })
    }

    pub(in crate::lease_document) fn inventory(
        &self,
        root: &Path,
        args: &[&str],
    ) -> Result<Vec<u8>, LeaseWriteError> {
        let out = self.run(root, args, GIT_LIMIT)?;
        if out.status.success() {
            return Ok(out.stdout);
        }
        Err(LeaseWriteError::new(
            "OAH_GIT_MISSING",
            format!(
                "git failed while listing changes in {}: {}",
                root.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ))
    }

    pub(in crate::lease_document) fn head(
        &self,
        root: &Path,
    ) -> Result<Option<String>, LeaseWriteError> {
        self.name(root, &["rev-parse", "--verify", "--quiet", "HEAD"])
    }

    pub(super) fn branch(&self, root: &Path) -> Result<Option<String>, LeaseWriteError> {
        self.name(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])
    }

    fn name(&self, root: &Path, args: &[&str]) -> Result<Option<String>, LeaseWriteError> {
        let out = self.run(root, args, 64 * 1024)?;
        let name = String::from_utf8_lossy(&out.stdout);
        let name = name.trim();
        Ok((out.status.success() && !name.is_empty()).then(|| name.to_owned()))
    }

    pub(super) fn committed_design(
        &self,
        root: &Path,
        head: Option<&str>,
        source: &str,
    ) -> Result<bool, LeaseWriteError> {
        let Some(head) = head else { return Ok(false) };
        let object = format!("{head}:{source}");
        let out = self.run(root, &["cat-file", "blob", &object], 1024 * 1024)?;
        Ok(out.status.success()
            && design_status::has_design_section(&String::from_utf8_lossy(&out.stdout)))
    }

    pub(super) fn baseline(
        &self,
        root: &Path,
        head: Option<&str>,
        scope: &[String],
    ) -> Result<Snapshot, LeaseWriteError> {
        let (_, snapshot) = self.snapshot_paths(root, None, scope)?;
        let entries = snapshot.ok_or_else(|| LeaseWriteError::new(
            "OAH_LEASE_BASELINE_LIMIT",
            "too many preexisting paths to record safely; commit or set aside existing changes, then retry oah start",
        ))?;
        if self.head(root)?.as_deref() != head {
            return Err(LeaseWriteError::new(
                "OAH_LEASE_WORKTREE_INVALID",
                "HEAD moved while starting the lease; retry oah start",
            ));
        }
        Ok(entries)
    }

    pub(in crate::lease_document) fn dirty_paths(
        &self,
        root: &Path,
    ) -> Result<Vec<String>, LeaseWriteError> {
        let staged = [DIFF, &["--cached", "--"]].concat();
        let unstaged = [DIFF, &["--"]].concat();
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for args in [staged.as_slice(), &unstaged, UNTRACKED] {
            let bytes = match self.observed_untracked {
                Some((observed, listing)) if args == UNTRACKED && root == observed => {
                    Cow::Borrowed(listing)
                }
                _ => Cow::Owned(self.inventory(root, args)?),
            };
            for name in path_names(&bytes) {
                if seen.insert(name.clone()) {
                    paths.push(name);
                }
            }
        }
        Ok(paths)
    }

    pub(in crate::lease_document) fn snapshot_paths(
        &self,
        root: &Path,
        requested: Option<&[String]>,
        scopes: &[String],
    ) -> Result<(Vec<String>, Option<Snapshot>), LeaseWriteError> {
        let mut budget = Budget {
            read_time: Duration::from_secs(5),
            paths: validation::BASELINE_PATHS_LIMIT,
        };
        self.snapshot(root, requested, scopes, &mut budget, 4)
    }

    fn snapshot(
        &self,
        root: &Path,
        requested: Option<&[String]>,
        scopes: &[String],
        budget: &mut Budget,
        depth: usize,
    ) -> Result<(Vec<String>, Option<Snapshot>), LeaseWriteError> {
        let mut candidates = self.dirty_paths(root)?;
        let mut seen: HashSet<_> = candidates.iter().cloned().collect();
        let selected =
            requested.map(|paths| paths.iter().map(String::as_str).collect::<HashSet<_>>());
        let mut index = BTreeMap::<String, IndexEntry>::new();
        let staged = self.inventory(root, &["ls-files", "-v", "--stage", "-z"])?;
        for row in nul(&staged) {
            let Some(tab) = row.iter().position(|byte| *byte == b'\t') else {
                continue;
            };
            let (meta, tail) = row.split_at(tab);
            let name = String::from_utf8_lossy(&tail[1..]);
            let gitlink = meta
                .get(2..)
                .is_some_and(|meta| meta.starts_with(b"160000 "));
            if gitlink && seen.insert(name.to_string()) {
                candidates.push(name.to_string());
            }
            if selected.as_ref().map_or_else(
                || seen.contains(name.as_ref()),
                |paths| paths.contains(name.as_ref()),
            ) {
                let entry = index.entry(name.into_owned()).or_default();
                if gitlink {
                    entry.gitlink = Some(meta.starts_with(b"H ") && meta.ends_with(b" 0"));
                }
                entry.stage.push(meta[2..].to_vec());
            }
        }
        let requested = requested.unwrap_or(&candidates);
        if requested.len() > budget.paths
            || requested.iter().map(String::len).sum::<usize>() > validation::BASELINE_BYTES_LIMIT
        {
            return Ok((candidates, None));
        }
        budget.paths -= requested.len();

        let scope_words: Vec<_> = scopes.iter().map(String::as_str).collect();
        let outside: HashSet<_> =
            scope::outside(&scope_words, requested.iter().map(String::as_str))
                .into_iter()
                .collect();
        let hint_deadline = Instant::now() + GIT_TIMEOUT;
        let mut ordered: Vec<_> = requested
            .iter()
            .map(|name| {
                (
                    !outside.contains(name.as_str()),
                    if Instant::now() < hint_deadline {
                        file_hint(root, name)
                    } else {
                        0
                    },
                    name,
                )
            })
            .collect();
        ordered.sort_unstable();
        let mut snapshot = BTreeMap::new();
        for (_, _, name) in ordered {
            let entry = index.get(name);
            let depth = if entry.and_then(|entry| entry.gitlink) == Some(true) {
                depth
            } else {
                0
            };
            let state = if name.contains('\u{fffd}') {
                None
            } else {
                file_state(self, root, name, budget, depth).ok().flatten()
            };
            let digest = if let Some(state) = state {
                let mut hash = Sha256::new();
                if let Some(entry) = entry.filter(|entry| !entry.stage.is_empty()) {
                    for staged in &entry.stage {
                        hash.update(staged);
                        hash.update(b"\0");
                    }
                } else {
                    hash.update(b"\0");
                }
                hash.update(state);
                let mut encoded = String::with_capacity(64);
                for byte in hash.finalize() {
                    write!(encoded, "{byte:02x}").expect("write to String");
                }
                encoded
            } else {
                UNKNOWN.to_owned()
            };
            snapshot.insert(name.clone(), digest);
        }
        Ok((candidates, Some(snapshot)))
    }

    #[cfg(unix)]
    fn gitlink(&self, root: &Path, budget: &mut Budget, depth: usize) -> Option<Vec<u8>> {
        let args = ["rev-parse", "--show-toplevel", "--verify", "HEAD"];
        let revision = self.inventory(root, &args).ok()?;
        let text = revision.trim_ascii_end();
        let split = text.iter().rposition(|&byte| byte == b'\n')?;
        let checkout = native_git_path(&text[..split]).ok()?.canonicalize().ok()?;
        if checkout != root.canonicalize().ok()? {
            return None;
        }
        let head = &text[split + 1..];
        if !matches!(head.len(), 40 | 64) || !head.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let (_, paths) = self.snapshot(root, None, &[], budget, depth - 1).ok()?;
        let paths = paths?;
        if paths.values().any(|value| value == UNKNOWN)
            || revision != self.inventory(root, &args).ok()?
        {
            return None;
        }
        let paths = serde_json::to_string(&paths).ok()?;
        let mut ascii = String::with_capacity(paths.len());
        for ch in paths.chars() {
            use std::fmt::Write;
            if ch.is_ascii() && ch != '\u{7f}' {
                ascii.push(ch);
            } else {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    write!(ascii, "\\u{unit:04x}").ok()?;
                }
            }
        }
        Some([b"gitlink\0", head, b"\0", ascii.as_bytes()].concat())
    }
}

pub(in crate::lease_document) fn path_names(bytes: &[u8]) -> impl Iterator<Item = String> {
    nul(bytes).map(|name| String::from_utf8_lossy(name).into_owned())
}

fn nul(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
}

fn path_parts(path: &str) -> io::Result<Vec<&str>> {
    if path
        .split('/')
        .any(|name| matches!(name, "" | "." | "..") || cfg!(windows) && name.contains(['\\', ':']))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(path.split('/').collect())
}

fn hash_contents(
    file: &mut File,
    size: u64,
    executable: u64,
    budget: &mut Budget,
) -> io::Result<Option<Vec<u8>>> {
    let mut content = Sha256::new();
    let mut remaining = size;
    let mut buffer = vec![0; size.min(1024 * 1024) as usize];
    let deadline = Instant::now() + budget.read_time;
    let result = (|| {
        while remaining > 0 && Instant::now() < deadline {
            let cap = remaining.min(buffer.len() as u64) as usize;
            let read = file.read(&mut buffer[..cap])?;
            if read == 0 {
                break;
            }
            content.update(&buffer[..read]);
            remaining -= read as u64;
        }
        Ok((remaining == 0).then(|| {
            [
                b"file\0",
                executable.to_string().as_bytes(),
                b"\0",
                content.finalize().as_slice(),
            ]
            .concat()
        }))
    })();
    budget.read_time = deadline.saturating_duration_since(Instant::now());
    result
}

#[cfg(unix)]
mod platform {
    use rustix::fs::{
        AtFlags, Dir, FileType, Mode, OFlags, Stat, fstat, open, openat, readlinkat, statat,
    };

    use super::*;

    const DIR: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);
    const ENTRY: AtFlags = AtFlags::SYMLINK_NOFOLLOW;

    fn parent<'a>(root: &Path, name: &'a str) -> io::Result<(File, &'a str)> {
        let names = path_parts(name)?;
        let (leaf, parents) = names.split_last().expect("nonempty path");
        let mut folder = File::from(open(root, DIR, Mode::empty())?);
        for part in parents {
            folder = File::from(openat(&folder, *part, DIR, Mode::empty())?);
        }
        Ok((folder, leaf))
    }

    fn kind(stat: &Stat) -> FileType {
        FileType::from_raw_mode(stat.st_mode)
    }

    fn same(a: &Stat, b: &Stat) -> bool {
        a.st_dev == b.st_dev
            && a.st_ino == b.st_ino
            && a.st_mode == b.st_mode
            && a.st_size == b.st_size
            && a.st_mtime == b.st_mtime
            && a.st_mtime_nsec == b.st_mtime_nsec
            && a.st_ctime == b.st_ctime
            && a.st_ctime_nsec == b.st_ctime_nsec
    }

    pub(super) fn file_hint(root: &Path, name: &str) -> u64 {
        let stat = parent(root, name)
            .ok()
            .and_then(|(dir, leaf)| statat(&dir, leaf, ENTRY).ok());
        match stat.as_ref().map(kind) {
            Some(FileType::Directory) => u64::MAX,
            Some(FileType::RegularFile) => stat.unwrap().st_size.max(0) as u64,
            _ => 0,
        }
    }

    pub(super) fn file_state(
        git: &Git<'_>,
        root: &Path,
        name: &str,
        budget: &mut Budget,
        depth: usize,
    ) -> io::Result<Option<Vec<u8>>> {
        let observe = || -> io::Result<_> {
            let (dir, leaf) = parent(root, name)?;
            let stat = statat(&dir, leaf, ENTRY)?;
            Ok((dir, leaf, stat))
        };
        let (dir, leaf, before) = match observe() {
            Ok(found) => found,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Some(b"missing".to_vec()));
            }
            Err(error) => return Err(error),
        };
        let state = match kind(&before) {
            FileType::Symlink => {
                let link = readlinkat(&dir, leaf, Vec::new())?;
                Some([b"link\0", link.as_bytes()].concat())
            }
            FileType::Directory if depth > 0 => {
                let checkout = openat(&dir, leaf, DIR, Mode::empty())?;
                if !same(&before, &fstat(&checkout)?) {
                    return Ok(None);
                }
                match statat(&checkout, ".git", ENTRY) {
                    Err(rustix::io::Errno::NOENT) => {
                        let mut entries = Dir::read_from(&checkout)?;
                        let mut empty = true;
                        for entry in &mut entries {
                            if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
                                empty = false;
                                break;
                            }
                        }
                        empty.then(|| b"gitlink-empty".to_vec())
                    }
                    Ok(marker)
                        if matches!(kind(&marker), FileType::Directory | FileType::RegularFile) =>
                    {
                        let state = git.gitlink(&root.join(name), budget, depth);
                        state.filter(|_| {
                            statat(&checkout, ".git", ENTRY)
                                .is_ok_and(|after| same(&marker, &after))
                        })
                    }
                    _ => None,
                }
            }
            FileType::RegularFile => {
                let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
                let mut file = File::from(openat(&dir, leaf, flags, Mode::empty())?);
                if !same(&before, &fstat(&file)?) {
                    return Ok(None);
                }
                let state = hash_contents(
                    &mut file,
                    before.st_size as u64,
                    u64::from(before.st_mode & 0o111),
                    budget,
                )?;
                state.filter(|_| fstat(&file).is_ok_and(|after| same(&before, &after)))
            }
            _ => None,
        };
        Ok(state.filter(|_| observe().is_ok_and(|(_, _, after)| same(&before, &after))))
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };

    use super::*;
    use crate::fsx::{self, skill_publish::Folder};

    fn matches_path_ctime(file: &File, creation_time: u64) -> bool {
        let mut info = FILE_BASIC_INFO::default();
        // SAFETY: the file handle is live and the initialized buffer has the layout and size for FileBasicInfo.
        let read = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&raw mut info).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        // CPython 3.14 reports creation time as path st_ctime and change time as handle st_ctime.
        read != 0 && info.ChangeTime > 0 && u64::try_from(info.ChangeTime) == Ok(creation_time)
    }

    pub(super) fn file_hint(root: &Path, name: &str) -> u64 {
        if path_parts(name).is_err() {
            return 0;
        }
        root.join(name)
            .symlink_metadata()
            .ok()
            .map_or(0, |meta| meta.len())
    }

    pub(super) fn file_state(
        _: &Git<'_>,
        root: &Path,
        name: &str,
        budget: &mut Budget,
        _: usize,
    ) -> io::Result<Option<Vec<u8>>> {
        path_parts(name)?;
        let path = root.join(name);
        let parent = Folder::open_checked(path.parent().expect("path in worktree"));
        let before = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Some(b"missing".to_vec()));
            }
            Err(error) => return Err(error),
        };
        let Ok(parent) = parent else { return Ok(None) };
        if !before.is_file() || before.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(None);
        }
        let Ok((mut file, opened)) = fsx::open_regular(&path) else {
            return Ok(None);
        };
        let stamp = |meta: &std::fs::Metadata| {
            (
                meta.len(),
                meta.last_write_time(),
                meta.creation_time(),
                meta.file_attributes(),
            )
        };
        let creation_time = before.creation_time();
        if stamp(&opened) != stamp(&before) || !matches_path_ctime(&file, creation_time) {
            return Ok(None);
        }
        let id = winapi_util::file::information(&file)?;
        let state = hash_contents(&mut file, opened.len(), 0, budget)?;
        let Ok((named, after)) = fsx::open_regular(&path) else {
            return Ok(None);
        };
        let named_id = winapi_util::file::information(&named)?;
        Ok(state.filter(|_| {
            parent.check().is_ok()
                && stamp(&before) == stamp(&after)
                && file
                    .metadata()
                    .is_ok_and(|meta| stamp(&meta) == stamp(&before))
                && id.file_index() != 0
                && id.file_index() == named_id.file_index()
                && id.volume_serial_number() == named_id.volume_serial_number()
                && matches_path_ctime(&file, creation_time)
                && matches_path_ctime(&named, creation_time)
        }))
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::*;
    pub(super) fn file_hint(_: &Path, _: &str) -> u64 {
        0
    }
    pub(super) fn file_state(
        _: &Git<'_>,
        _: &Path,
        _: &str,
        _: &mut Budget,
        _: usize,
    ) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

use platform::{file_hint, file_state};
