use super::FsxErrorKind;
use super::{FsxError, validation};
use crate::paths::Env;
use serde::Serialize;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[cfg(windows)]
pub(crate) use validation::windows_scratch::ScratchDirectory;
#[cfg(windows)]
pub(crate) const OVERRIDE: &str = "OAH_SCRATCH_DIR";

pub(crate) const UNSAFE: &str = "OAH_SCRATCH_UNSAFE";
#[cfg(windows)]
const OPERATIONS: &[&str] = &[
    "Windows Desktop bundled project tools",
    "Desktop Wiki connection probe",
];
#[cfg(target_os = "macos")]
const OPERATIONS: &[&str] = &["Desktop Wiki connection probe"];
#[cfg(all(unix, not(target_os = "macos")))]
const OPERATIONS: &[&str] = &[];

#[cfg(unix)]
pub(crate) struct ScratchDirectory(tempfile::TempDir);

#[cfg(unix)]
impl ScratchDirectory {
    pub(crate) fn environment_path(&self) -> &Path {
        self.0.path()
    }
}

#[cfg(unix)]
fn private_temp(base: &Path, prefix: &str) -> Result<ScratchDirectory, FsxError> {
    use std::os::unix::fs::PermissionsExt;

    let base = validation::prepare_unix_scratch(base)?;
    let dir = tempfile::Builder::new()
        .prefix(prefix)
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(&base)
        .map_err(|error| {
            FsxError::io(
                FsxErrorKind::Io,
                &base,
                "cannot create scratch directory",
                error,
            )
        })?;
    validation::check_unix_scratch(dir.path())?;
    Ok(ScratchDirectory(dir))
}

pub(crate) fn create_eval(env: &Env, prefix: &str) -> Result<ScratchDirectory, FsxError> {
    #[cfg(unix)]
    {
        private_temp(&selected_base(env)?, prefix)
    }
    #[cfg(windows)]
    {
        let local = env
            .var("LOCALAPPDATA")
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| {
                FsxError::new(
                    FsxErrorKind::NotOwned,
                    Path::new(r"%LOCALAPPDATA%\oah\scratch"),
                    "LOCALAPPDATA is not set to an absolute folder",
                )
            })?;
        ScratchDirectory::create_in(
            &local.join("oah").join("scratch"),
            true,
            prefix.trim_end_matches('-'),
        )
    }
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn create_scoped(
    env: &Env,
    allowed: impl FnOnce(&Path) -> bool,
) -> Option<ScratchDirectory> {
    let base = selected_base(env).ok()?;
    if !allowed(&base) {
        return None;
    }
    #[cfg(windows)]
    {
        ScratchDirectory::create(env.var(OVERRIDE)).ok()
    }
    #[cfg(target_os = "macos")]
    {
        private_temp(&base, "wiki-index-version-").ok()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ready,
    Missing,
    Unsafe,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Missing => "missing",
            Self::Unsafe => "unsafe",
        }
    }
}

#[derive(Serialize)]
pub struct Report {
    pub status: Status,
    pub base: String,
    pub checked_path: String,
    pub failed_path: Option<String>,
    pub error: Option<&'static str>,
    pub reason: Option<String>,
    pub hint: Option<&'static str>,
    pub example_operations: &'static [&'static str],
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum Leftovers {
    Read {
        base: String,
        exists: bool,
        count: u64,
        bytes: u64,
        unreadable: u64,
    },
    Unavailable {
        base: String,
        error: &'static str,
        reason: String,
        unreadable: u64,
    },
}

pub(crate) fn leftovers(env: &Env) -> Leftovers {
    let base = match leftovers_base(env) {
        Ok(base) if base.is_absolute() => base,
        Ok(base) => {
            return Leftovers::Unavailable {
                base: base.display().to_string(),
                error: UNSAFE,
                reason: "the selected scratch folder is not an absolute path".into(),
                unreadable: 1,
            };
        }
        Err(error) => {
            return Leftovers::Unavailable {
                base: error.path().display().to_string(),
                error: UNSAFE,
                reason: error.detail().to_owned(),
                unreadable: 1,
            };
        }
    };
    let mut dirs = vec![base.clone()];
    let (mut exists, mut count, mut bytes, mut unreadable) = (true, 0, 0u64, 0);
    while let Some(dir) = dirs.pop() {
        let top = dir == base;
        let entries = fs::symlink_metadata(&dir).and_then(|metadata| {
            if metadata.is_dir() && !is_link(&metadata) {
                fs::read_dir(&dir)
            } else {
                Err(std::io::Error::from(ErrorKind::NotADirectory))
            }
        });
        let entries = match entries {
            Ok(entries) => entries,
            Err(error) if top && error.kind() == ErrorKind::NotFound => {
                exists = false;
                break;
            }
            Err(_) => {
                unreadable += 1;
                continue;
            }
        };
        for entry in entries {
            let found = entry.and_then(|entry| Ok((entry.path(), entry.metadata()?)));
            count += u64::from(top);
            match found {
                Ok((_, metadata)) if is_link(&metadata) => {}
                Ok((path, metadata)) if metadata.is_dir() => dirs.push(path),
                Ok((_, metadata)) if metadata.is_file() => {
                    bytes = bytes.saturating_add(metadata.len());
                }
                Ok(_) => {}
                Err(_) => unreadable += 1,
            }
        }
    }
    Leftovers::Read {
        base: base.display().to_string(),
        exists,
        count,
        bytes,
        unreadable,
    }
}

fn leftovers_base(env: &Env) -> Result<PathBuf, super::FsxError> {
    #[cfg(windows)]
    {
        if let Some(path) = env.var(OVERRIDE) {
            return validation::windows_scratch::selected_base(Some(path));
        }
        let local = env.var("LOCALAPPDATA").unwrap_or_default();
        let path = Path::new(local);
        let base = Path::new(r"%LOCALAPPDATA%\oah\scratch");
        if local.is_empty() || !path.is_absolute() {
            return Err(FsxError::new(
                super::FsxErrorKind::NotOwned,
                base,
                "LOCALAPPDATA is not set to an absolute folder",
            ));
        }
        return Ok(path.join("oah").join("scratch"));
    }
    #[cfg(not(windows))]
    {
        selected_base(env)
    }
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

/// Inspects the selected location even when it is missing. Selection and opening never write to disk.
pub fn diagnose(env: &Env, candidate: Option<&Path>) -> Report {
    let base = match candidate
        .map(Path::to_path_buf)
        .map_or_else(|| selected_base(env), Ok)
    {
        Ok(base) => base,
        Err(err) => return report(err.path(), Err(&err)),
    };
    #[cfg(windows)]
    let checked = validation::windows_scratch::check(&base);
    #[cfg(unix)]
    let checked = validation::check_unix_scratch(&base);
    report(&base, checked.as_deref())
}

fn report(base: &Path, checked: Result<&Path, &FsxError>) -> Report {
    let (status, checked_path, failed_path, error, reason, hint) = match checked {
        Ok(path) => (Status::Ready, path, None, None, None, None),
        Err(err)
            if err
                .io_error()
                .is_some_and(|err| err.kind() == ErrorKind::NotFound) =>
        {
            (
                Status::Missing,
                err.path(),
                None,
                None,
                Some(
                    "the folder does not exist, so its private permissions cannot be checked"
                        .into(),
                ),
                None,
            )
        }
        Err(err) => (
            Status::Unsafe,
            err.path(),
            Some(err.path().display().to_string()),
            Some(UNSAFE),
            Some(err.detail().to_owned()),
            Some(hint(base, err.path())),
        ),
    };
    Report {
        status,
        base: base.display().to_string(),
        checked_path: checked_path.display().to_string(),
        failed_path,
        error,
        reason,
        hint,
        example_operations: OPERATIONS,
    }
}

#[cfg(windows)]
fn selected_base(env: &Env) -> Result<PathBuf, FsxError> {
    validation::windows_scratch::selected_base(env.var(OVERRIDE))
}

#[cfg(unix)]
fn selected_base(env: &Env) -> Result<PathBuf, FsxError> {
    if !cfg!(target_os = "macos")
        && let Some(cache) = env
            .var("XDG_CACHE_HOME")
            .map(Path::new)
            .filter(|path| path.is_absolute())
    {
        return Ok(cache.join("oah/scratch"));
    }
    let home = crate::paths::user_home(env)
        .map_err(|err| FsxError::new(FsxErrorKind::NotOwned, Path::new("~"), err.to_string()))?;
    let cache = if cfg!(target_os = "macos") {
        "Library/Caches"
    } else {
        ".cache"
    };
    Ok(home.join(cache).join("oah/scratch"))
}

#[cfg(windows)]
fn hint(base: &Path, failed: &Path) -> &'static str {
    if validation::windows_scratch::is_refused_ancestor(base, failed) {
        "Choose a dedicated directory outside the refused ancestor, then verify it with oah doctor --scratch-path."
    } else {
        "Verify a dedicated, owner-only directory with oah doctor --scratch-path before selecting it with OAH_SCRATCH_DIR."
    }
}

#[cfg(unix)]
fn hint(_base: &Path, _failed: &Path) -> &'static str {
    "Check ownership and access along the path. The scratch base must be owned by you with mode 0700."
}
