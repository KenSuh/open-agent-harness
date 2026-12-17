use super::{DesignError, MAX_DIRECTORY_ENTRIES, RecordSource};
use crate::Coded;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

const REGISTRY: &str = ".oah/designs";
const RECORD_LIMIT: usize = 4 * 1024 * 1024;
const PAGE_LIMIT: usize = 32 * 1024 * 1024;
const READ_ATTEMPTS: usize = 20;
const RETRY_DELAY: Duration = Duration::from_millis(20);
#[cfg(windows)]
const CPYTHON_SCANDIR_SUFFIX: &str = r"\*.*";

#[derive(Debug)]
pub enum WorktreeError {
    Design(DesignError),
    PathInvalid(String),
    Busy(PathBuf),
}

impl WorktreeError {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Design(error) => error.exit_code(),
            Self::PathInvalid(_) => 69,
            Self::Busy(_) => 1,
        }
    }

    fn io(path: &Path, operation: &str, error: io::Error) -> Self {
        Self::PathInvalid(format!("cannot {operation} {}: {error}", path.display()))
    }
}

impl From<DesignError> for WorktreeError {
    fn from(error: DesignError) -> Self {
        Self::Design(error)
    }
}

impl Coded for WorktreeError {
    fn code(&self) -> &'static str {
        match self {
            Self::Design(error) => error.code(),
            Self::PathInvalid(_) => "OAH_DESIGN_PATH_INVALID",
            Self::Busy(_) => "OAH_WIKI_BUSY",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Design(error) => error.message(),
            Self::PathInvalid(message) => message.clone(),
            Self::Busy(path) => format!(
                "{} kept changing while oah read it; wait for the other writer, then retry",
                path.display()
            ),
        }
    }
}

impl fmt::Display for WorktreeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for WorktreeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Design(error) => Some(error),
            _ => None,
        }
    }
}

/// Reads repository-relative POSIX paths below `.oah/designs` and the optional pages directory.
#[derive(Debug)]
pub struct WorktreeReader {
    root: PathBuf,
    pages: Option<String>,
    #[cfg(windows)]
    long_paths_enabled: bool,
}

impl WorktreeReader {
    /// Pass the verified worktree root and the repository-relative wiki directory from
    /// `WikiSettings.for_root(root).dir`, when available.
    pub fn new(root: impl Into<PathBuf>, wiki_dir: Option<&str>) -> Result<Self, WorktreeError> {
        let pages = match wiki_dir {
            Some(path) if path.starts_with('/') || parts(path).any(invalid_component) => {
                return Err(WorktreeError::PathInvalid(format!(
                    "{path} is not a repository-relative wiki directory"
                )));
            }
            Some(path) => Some(parts(path).chain(["designs"]).collect::<Vec<_>>().join("/")),
            None => None,
        };
        Ok(Self {
            root: root.into(),
            pages,
            #[cfg(windows)]
            long_paths_enabled: windows_long_paths_enabled(),
        })
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    /// Reads a file under the configured pages directory with the released page limit.
    /// The released public caller skips page lookup when the wiki is unavailable.
    pub fn read_page(&self, rel: &str) -> Result<Option<Vec<u8>>, WorktreeError> {
        self.read_file(rel, true, PAGE_LIMIT)
    }

    pub(crate) fn write_path(&self, rel: &str, page: bool) -> Result<PathBuf, WorktreeError> {
        let path = self.guarded_path(rel, page)?;
        #[cfg(windows)]
        if !self.long_paths_enabled {
            let len = path.to_string_lossy().chars().count();
            if len + 25 > 259 {
                return Err(WorktreeError::PathInvalid(format!(
                    "{} is {len} characters; with the temporary file oah writes beside it, it passes the 259-character Windows path limit. Move the repository to a shorter folder, use shorter project and design IDs, or enable long paths in Windows",
                    path.display()
                )));
            }
        }
        Ok(path)
    }

    /// Lists immediate names in sorted order. An absent entry or a plain non-directory is `None`.
    /// Names outside UTF-8 are shown lossily because record paths are strings.
    pub fn list_names(&self, rel: &str) -> Result<Option<Vec<String>>, WorktreeError> {
        self.acquire(rel, false, |path| self.list_once(path))
    }

    fn list_once(&self, path: &Path) -> Result<Option<Vec<String>>, WorktreeError> {
        let Some(info) = inspect(path)? else {
            return Ok(None);
        };
        if is_link(&info) {
            return Err(WorktreeError::PathInvalid(format!(
                "{} is a link or junction; replace it with a plain folder",
                path.display()
            )));
        }
        if !info.is_dir() {
            return Ok(None);
        }

        #[cfg(windows)]
        if exceeds_legacy_path_limit(path, self.long_paths_enabled, CPYTHON_SCANDIR_SUFFIX.len())
            .map_err(|error| WorktreeError::io(path, "list", error))?
        {
            return Err(legacy_list_error(path));
        }

        let mut names = Vec::new();
        let entries = fs::read_dir(path).map_err(|error| WorktreeError::io(path, "list", error))?;
        for entry in entries {
            let entry = entry.map_err(|error| WorktreeError::io(path, "list", error))?;
            if names.len() == MAX_DIRECTORY_ENTRIES {
                return Err(WorktreeError::PathInvalid(format!(
                    "{} has more than {MAX_DIRECTORY_ENTRIES} entries",
                    path.display()
                )));
            }
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort_unstable();
        Ok(Some(names))
    }

    fn read_file(
        &self,
        rel: &str,
        pages_only: bool,
        limit: usize,
    ) -> Result<Option<Vec<u8>>, WorktreeError> {
        self.acquire(rel, pages_only, |path| {
            retry_read(path, || read_once(path, limit))
        })
    }

    fn acquire<T>(
        &self,
        rel: &str,
        pages_only: bool,
        acquire: impl FnOnce(&Path) -> Result<Option<T>, WorktreeError>,
    ) -> Result<Option<T>, WorktreeError> {
        let path = self.guarded_path(rel, pages_only)?;
        #[cfg(windows)]
        if exceeds_legacy_path_limit(&path, self.long_paths_enabled, 0)
            .map_err(|error| WorktreeError::io(&path, "inspect", error))?
        {
            return Ok(None);
        }
        let data = acquire(&path)?;
        self.guarded_path(rel, pages_only)?;
        Ok(data)
    }

    fn guarded_path(&self, rel: &str, pages_only: bool) -> Result<PathBuf, WorktreeError> {
        let components: Vec<_> = parts(rel).collect();
        let guards = [(!pages_only).then_some(REGISTRY), self.pages.as_deref()];
        let guard = guards.into_iter().flatten().find(|guard| {
            let prefix = parts(guard);
            components
                .iter()
                .copied()
                .take(prefix.clone().count())
                .eq(prefix)
        });
        let Some(guard) = guard.filter(|_| !rel.starts_with('/')) else {
            let message = match (pages_only, self.pages.as_deref()) {
                (true, Some(pages)) => format!("{rel} is not below {pages}"),
                _ => format!("{rel} is not a design path"),
            };
            return Err(WorktreeError::PathInvalid(message));
        };
        if components.iter().copied().any(invalid_component) {
            return Err(WorktreeError::PathInvalid(format!(
                "{rel} is not below {guard}"
            )));
        }

        let target = self.root.join(components.iter().collect::<PathBuf>());
        let inside = resolve(&self.root)
            .zip(resolve(&target))
            .is_some_and(|(root, resolved)| resolved.starts_with(root));
        if !inside {
            return Err(WorktreeError::PathInvalid(format!(
                "{rel} resolves outside the repository; replace the link on its way with a plain folder, then retry"
            )));
        }

        let start = parts(guard).count() - 1;
        let mut current = self
            .root
            .join(components[..start].iter().collect::<PathBuf>());
        for (index, part) in components.iter().enumerate().skip(start) {
            current.push(part);
            let Some(info) = inspect(&current)? else {
                break;
            };
            if is_link(&info) {
                let name = components[..=index].join("/");
                return Err(WorktreeError::PathInvalid(format!(
                    "{name} is a link or junction; oah writes design files only through plain folders. \
                     Replace it with a folder, then retry"
                )));
            }
        }
        Ok(target)
    }
}

impl RecordSource for WorktreeReader {
    type Error = WorktreeError;

    fn read(&self, rel: &str) -> Result<Option<Vec<u8>>, WorktreeError> {
        self.read_file(rel, false, RECORD_LIMIT)
    }

    fn list_dir(&self, rel: &str) -> Result<Vec<String>, WorktreeError> {
        Ok(self.list_names(rel)?.unwrap_or_default())
    }
}

#[cfg(windows)]
fn windows_long_paths_enabled() -> bool {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW,
    };

    let key: Vec<_> = r"SYSTEM\CurrentControlSet\Control\FileSystem"
        .encode_utf16()
        .chain([0])
        .collect();
    let name: Vec<_> = "LongPathsEnabled".encode_utf16().chain([0]).collect();
    let mut value = 0u32;
    let mut len = size_of::<u32>() as u32;
    // SAFETY: Both names are NUL-terminated and value and len are writable DWORDs.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut len,
        )
    };
    status == ERROR_SUCCESS && value == 1
}

#[cfg(windows)]
fn exceeds_legacy_path_limit(
    path: &Path,
    long_paths_enabled: bool,
    suffix_units: usize,
) -> io::Result<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::MAX_PATH;

    // Rust inserts verbatim prefixes itself. Apply the ordinary path limit of longPathAware CPython.
    if (long_paths_enabled && path.is_absolute())
        || matches!(path.components().next(), Some(Component::Prefix(p)) if p.kind().is_verbatim())
    {
        return Ok(false);
    }
    let absolute = std::path::absolute(path)?;
    Ok(absolute.as_os_str().encode_wide().count() + suffix_units >= MAX_PATH as usize)
}

#[cfg(windows)]
fn legacy_list_error(path: &Path) -> WorktreeError {
    use windows_sys::Win32::Foundation::ERROR_PATH_NOT_FOUND;

    let code = ERROR_PATH_NOT_FOUND as i32;
    let detail = io::Error::from_raw_os_error(code).to_string();
    let message = detail
        .strip_suffix(&format!(" (os error {code})"))
        .unwrap_or(&detail)
        .trim_end_matches(|c| c <= ' ' || c == '.');
    let path = path.to_string_lossy().replace('/', "\\");
    let quoted = crate::intent::python_repr(&path);
    WorktreeError::PathInvalid(format!(
        "cannot list {path}: [WinError {code}] {message}: {quoted}"
    ))
}

fn parts(path: &str) -> impl Iterator<Item = &str> + Clone {
    path.split('/')
        .filter(|part| !part.is_empty() && *part != ".")
}

fn invalid_component(part: &str) -> bool {
    part == ".."
        || part.contains('\0')
        || (cfg!(windows) && (part.contains(['\\', ':']) || part.ends_with([' ', '.'])))
}

/// Resolve the longest existing prefix and keep the missing suffix. Read a dangling link's target
/// so an absent name reached through an escaping alias is still outside the worktree.
fn resolve(path: &Path) -> Option<PathBuf> {
    let mut path = std::path::absolute(path).ok()?;
    let mut suffix = Vec::<OsString>::new();
    let mut links = 0;
    loop {
        if let Ok(mut resolved) = path.canonicalize() {
            for part in suffix.iter().rev() {
                if part == ".." {
                    resolved.pop();
                } else {
                    resolved.push(part);
                }
            }
            return Some(resolved);
        }
        if let Ok(target) = path.read_link() {
            links += 1;
            if links > 40 {
                return None;
            }
            path.pop();
            path.push(target);
        } else {
            match path.components().next_back()? {
                part @ (Component::Normal(_) | Component::ParentDir) => {
                    suffix.push(part.as_os_str().to_owned());
                    path.pop();
                }
                _ => return None,
            }
        }
    }
}

fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn inspect(path: &Path) -> Result<Option<Metadata>, WorktreeError> {
    match fs::symlink_metadata(path) {
        Ok(info) => Ok(Some(info)),
        Err(error) if missing(&error) => Ok(None),
        Err(error) => Err(WorktreeError::io(path, "inspect", error)),
    }
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

enum ReadAttempt {
    Complete(Option<Vec<u8>>),
    Changed,
}

fn retry_read(
    path: &Path,
    mut attempt: impl FnMut() -> Result<ReadAttempt, WorktreeError>,
) -> Result<Option<Vec<u8>>, WorktreeError> {
    for _ in 0..READ_ATTEMPTS {
        match attempt()? {
            ReadAttempt::Complete(data) => return Ok(data),
            ReadAttempt::Changed => std::thread::sleep(RETRY_DELAY),
        }
    }
    Err(WorktreeError::Busy(path.to_owned()))
}

fn read_once(path: &Path, limit: usize) -> Result<ReadAttempt, WorktreeError> {
    let before = match FileState::named(path) {
        Ok(state) => state,
        Err(error) if missing(&error) => return Ok(ReadAttempt::Complete(None)),
        Err(error) => return Err(WorktreeError::io(path, "inspect", error)),
    };
    let label = path.display();
    if is_link(&before.metadata) {
        return Err(WorktreeError::PathInvalid(format!(
            "{label} is a link; oah reads design files only as plain files. Replace it with the real file, then retry"
        )));
    }
    if !before.metadata.is_file() {
        return Err(WorktreeError::PathInvalid(format!(
            "{label} is not a regular file"
        )));
    }
    let len = before.metadata.len();
    if len > limit as u64 {
        return Err(WorktreeError::PathInvalid(format!(
            "{label} is {len} bytes, over the {limit}-byte limit"
        )));
    }
    read_observed(path, &before)
}

fn read_observed(path: &Path, before: &FileState) -> Result<ReadAttempt, WorktreeError> {
    let file = match open_no_follow(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ReadAttempt::Changed),
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
            return Err(WorktreeError::PathInvalid(format!(
                "{} became a link while it was read",
                path.display()
            )));
        }
        Err(error) => return Err(WorktreeError::io(path, "read", error)),
    };
    let opened =
        FileState::opened(&file).map_err(|error| WorktreeError::io(path, "read", error))?;
    if !before.matches_regular(&opened) {
        return Ok(ReadAttempt::Changed);
    }
    read_contents(path, before, file)
}

fn read_contents(
    path: &Path,
    before: &FileState,
    mut file: File,
) -> Result<ReadAttempt, WorktreeError> {
    let expected = before.metadata.len();
    let mut data = Vec::with_capacity(expected as usize + 1);
    (&mut file)
        .take(expected + 1)
        .read_to_end(&mut data)
        .map_err(|error| WorktreeError::io(path, "read", error))?;
    let after = FileState::opened(&file).map_err(|error| WorktreeError::io(path, "read", error))?;
    drop(file);

    if data.len() as u64 != expected
        || !before.matches_regular(&after)
        || !FileState::named(path).is_ok_and(|again| before.matches_regular(&again))
    {
        return Ok(ReadAttempt::Changed);
    }
    Ok(ReadAttempt::Complete(Some(data)))
}

#[cfg(unix)]
fn open_no_follow(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open};

    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    Ok(File::from(open(path, flags, Mode::empty())?))
}

#[cfg(windows)]
fn open_no_follow(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

    fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(not(any(unix, windows)))]
fn open_no_follow(_path: &Path) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

struct FileState {
    metadata: Metadata,
    identity: (u64, u64),
}

impl FileState {
    fn matches_regular(&self, other: &Self) -> bool {
        other.metadata.is_file()
            && !is_link(&other.metadata)
            && self.metadata.len() == other.metadata.len()
            && matches!((self.metadata.modified(), other.metadata.modified()), (Ok(a), Ok(b)) if a == b)
            && (self.identity.1 == 0 || other.identity.1 == 0 || self.identity == other.identity)
    }

    #[cfg(not(windows))]
    fn named(path: &Path) -> io::Result<Self> {
        fs::symlink_metadata(path).map(Self::from_metadata)
    }

    #[cfg(not(windows))]
    fn opened(file: &File) -> io::Result<Self> {
        file.metadata().map(Self::from_metadata)
    }

    #[cfg(not(windows))]
    fn from_metadata(metadata: Metadata) -> Self {
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            (metadata.dev(), metadata.ino())
        };
        #[cfg(not(unix))]
        let identity = (0, 0);
        Self { metadata, identity }
    }

    #[cfg(windows)]
    fn named(path: &Path) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };

        match fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        {
            Ok(file) => Self::opened(&file),
            Err(error)
                if [ERROR_ACCESS_DENIED as i32, ERROR_SHARING_VIOLATION as i32]
                    .into_iter()
                    .any(|code| error.raw_os_error() == Some(code)) =>
            {
                // Rust's lstat can fall back to directory-entry metadata without a file index.
                let metadata = fs::symlink_metadata(path)?;
                Ok(Self {
                    metadata,
                    identity: (0, 0),
                })
            }
            Err(error) => Err(error),
        }
    }

    #[cfg(windows)]
    fn opened(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        let info = winapi_util::file::information(file)?;
        Ok(Self {
            metadata,
            identity: (info.volume_serial_number(), info.file_index()),
        })
    }
}

#[cfg(test)]
mod tests;
