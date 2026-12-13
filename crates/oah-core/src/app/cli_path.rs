use super::Ctx;
use crate::dto::{CliPathState as State, CliPathStatusDto as Status, Empty};
use crate::error::Error;
#[cfg(any(target_os = "macos", windows))]
use {
    super::cli_copy,
    crate::dto::CliState,
    crate::fsx::{
        self, Fingerprint, FsxError, FsxErrorKind, RegularOpenError,
        skill_publish::{BoundFolder, PublishError},
    },
    crate::paths,
    std::{
        io::{self, Read},
        path::Path,
    },
};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(windows, test))]
mod windows;

pub fn cli_path_status(ctx: &Ctx<'_>, _: Empty) -> Result<Status, Error> {
    registration(ctx, false)
}

pub fn cli_path_install(ctx: &Ctx<'_>, _: Empty) -> Result<Status, Error> {
    registration(ctx, true)
}

fn state(state: State) -> Status {
    Status { state, path: None }
}

#[cfg(any(target_os = "macos", windows))]
fn at(ctx: &Ctx<'_>, state: State, path: &Path) -> Status {
    Status {
        state,
        path: Some(crate::dto::display_path(ctx.env, path)),
    }
}

#[cfg(any(target_os = "macos", windows))]
struct Cli<'a> {
    ctx: &'a Ctx<'a>,
    path: &'a Path,
    bundled: &'a Path,
    checked: &'a [u8],
}

#[cfg(any(target_os = "macos", windows))]
impl Cli<'_> {
    fn matches(&self, path: &Path) -> Result<bool, Error> {
        let fail = |err| FsxError::io(FsxErrorKind::Io, path, "cannot verify CLI bytes", err);
        let (file, meta) = match fsx::open_regular(path) {
            Ok(pair) => pair,
            Err(RegularOpenError::Inspect(err) | RegularOpenError::Open(err)) => {
                return match err.kind() {
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData => Ok(false),
                    _ => Err(fail(err).into()),
                };
            }
        };
        if meta.len() != self.checked.len() as u64
            || (path == self.path && cli_copy::may_execute(&meta).is_err())
        {
            return Ok(false);
        }
        let mut bytes = Vec::new();
        file.take(meta.len() + 1)
            .read_to_end(&mut bytes)
            .map_err(fail)?;
        Ok(bytes == self.checked)
    }

    fn recheck(&self) -> Result<(), Error> {
        for path in [self.bundled, self.path] {
            if !self.matches(path)? {
                return Err(FsxError::new(
                    FsxErrorKind::Unverified,
                    path,
                    "CLI changed during registration",
                )
                .into());
            }
        }
        Ok(())
    }
}

fn registration(ctx: &Ctx<'_>, install: bool) -> Result<Status, Error> {
    let held = super::lock(&ctx.session.cli);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (held, install);
        Ok(state(State::Unavailable))
    }
    #[cfg(any(target_os = "macos", windows))]
    register(ctx, held, install)
}

#[cfg(any(target_os = "macos", windows))]
type CliGuard<'a> = std::sync::MutexGuard<'a, Option<cli_copy::StartedCli>>;

#[cfg(any(target_os = "macos", windows))]
fn register(ctx: &Ctx<'_>, held: CliGuard<'_>, install: bool) -> Result<Status, Error> {
    let Some(start) = held.as_ref() else {
        return Ok(state(State::Unavailable));
    };
    if !matches!(start.copy.state, CliState::Copied | CliState::Unchanged)
        || start.copy.version.as_deref() != Some(crate::VERSION)
        || !start.bundled.is_absolute()
        || !cfg!(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(windows, target_arch = "x86_64")
        ))
    {
        return Ok(state(State::Unavailable));
    }
    let Some((expected, len)) = start.verified else {
        return Ok(state(State::Unavailable));
    };
    let root = paths::oah_home(ctx.env)?;
    let path = paths::cli_bin(ctx.env)?;
    let bin = match BoundFolder::open(&root, "bin") {
        Ok(bin) => bin,
        Err(PublishError::UnsafePath | PublishError::Unsupported) => {
            return Ok(at(ctx, State::Conflict, &root));
        }
        Err(PublishError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(state(State::Unavailable));
        }
        Err(error) => return Err(error.into()),
    };
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(state(State::Unavailable)),
        Err(err) => {
            return Err(FsxError::io(FsxErrorKind::Io, &path, "cannot inspect CLI", err).into());
        }
    };
    if !meta.is_file() || meta.len() != len || cli_copy::may_execute(&meta).is_err() {
        return Ok(state(State::Unavailable));
    }
    let name = if cfg!(windows) { "oah.exe" } else { "oah" };
    let executable = match bin.read(name) {
        Ok(Some(file)) if Fingerprint::of(file.bytes()) == expected => file,
        Ok(_) => return Ok(state(State::Unavailable)),
        Err(PublishError::UnsafePath) => return Ok(at(ctx, State::Conflict, &path)),
        Err(err) => return Err(err.into()),
    };
    let cli = Cli {
        ctx,
        path: &path,
        bundled: &start.bundled,
        checked: executable.bytes(),
    };
    if !cli.matches(cli.bundled)? {
        return Ok(state(State::Unavailable));
    }
    #[cfg(target_os = "macos")]
    let result = macos::register(&cli, install)?;
    #[cfg(windows)]
    let (result, changed) = windows::registry::register(&cli, install)?;
    bin.check().map_err(|err| {
        #[cfg(windows)]
        if changed {
            return FsxError::new(
                FsxErrorKind::Unverified,
                &path,
                format!("User PATH was committed but the CLI folder could not be verified: {err}"),
            );
        }
        FsxError::new(FsxErrorKind::Unverified, &path, err.to_string())
    })?;
    #[cfg(windows)]
    if changed {
        notify(held, &path, windows::registry::broadcast)?;
    }
    Ok(result)
}

#[cfg(windows)]
fn notify(held: CliGuard<'_>, path: &Path, send: impl FnOnce() -> bool) -> Result<(), Error> {
    drop(held);
    if !send() {
        return Err(FsxError::new(FsxErrorKind::Unverified, path,
            "User PATH saved, but the environment notification failed. Sign out and back in to refresh it.").into());
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
mod tests;
