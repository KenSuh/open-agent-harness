use super::{Cli, Error, FsxError, FsxErrorKind, State, Status, at, paths, state};
use crate::fsx::skill_publish::{BoundFolder, PublishError};
use rustix::fs::{self as rx, Mode, OFlags};
use std::fs::{self, File, Metadata};
use std::hash::BuildHasher;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

mod link;
mod profile;
mod publish;
mod search;
use link::{create_link, link_matches, remove_ours};
use profile::{Profile, profile};
use publish::publish_profile;

const DIRECTORY: OFlags = OFlags::DIRECTORY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) fn register(cli: &Cli<'_>, install: bool) -> Result<Status, Error> {
    let home = paths::user_home(cli.ctx.env)?;
    if home.to_str().is_none_or(|s| s.contains([':', '\n', '\r'])) {
        return Ok(at(cli.ctx, State::Conflict, &home));
    }
    let local = match BoundFolder::open(&home, ".local") {
        Ok(pin) => pin,
        Err(PublishError::UnsafePath | PublishError::Unsupported) => {
            return Ok(at(cli.ctx, State::Conflict, &home.join(".local")));
        }
        Err(err) => return Err(err.into()),
    };
    let folder =
        File::from(rx::open(&home, DIRECTORY, Mode::empty()).map_err(|e| file_error(&home, e))?);
    let mut target = Home {
        path: &home,
        folder,
        local,
    };
    inspect(cli, &mut target, install)
}

fn file_error(path: &Path, err: impl Into<io::Error>) -> Error {
    FsxError::io(
        FsxErrorKind::Io,
        path,
        "cannot verify CLI registration",
        err.into(),
    )
    .into()
}

struct Home<'a> {
    path: &'a Path,
    folder: File,
    local: BoundFolder,
}

struct Setup {
    link_exists: bool,
    profile: Profile,
}

fn inspect(cli: &Cli<'_>, target: &mut Home<'_>, install: bool) -> Result<Status, Error> {
    if !install {
        return inspect_registration(cli, target, false);
    }
    target
        .folder
        .try_lock()
        .map_err(|err| file_error(target.path, err))?;
    let result = inspect_registration(cli, target, true);
    let release = target
        .folder
        .unlock()
        .map_err(|err| file_error(target.path, err));
    match result {
        Ok(status) => release.map(|()| status),
        Err(error) => Err(cleanup(error, release)),
    }
}

fn inspect_registration(
    cli: &Cli<'_>,
    target: &mut Home<'_>,
    install: bool,
) -> Result<Status, Error> {
    let ctx = cli.ctx;
    let home = target.path;
    let link = home.join(".local/bin/oah");
    let folder = &target.folder;
    target.local.check()?;
    for path in [
        home,
        &paths::oah_home(ctx.env)?,
        cli.path
            .parent()
            .ok_or_else(|| file_error(cli.path, changed()))?,
        cli.path,
        &home.join(".local"),
        &home.join(".local/bin"),
    ] {
        if let Some(meta) = metadata(path).map_err(|e| file_error(path, e))?
            && (!private(&meta) || (path != cli.path && !meta.is_dir()))
        {
            return Ok(at(ctx, State::Conflict, path));
        }
    }
    let exists = match metadata(&link).map_err(|e| file_error(&link, e))? {
        None => false,
        Some(meta)
            if meta.is_symlink()
                && fs::read_link(&link)
                    .map_err(|e| file_error(&link, e))?
                    .as_os_str()
                    == cli.path.as_os_str() =>
        {
            true
        }
        Some(_) => return Ok(at(ctx, State::Conflict, &link)),
    };
    if let Some(other) = search::rival(cli, home, &link)? {
        return Ok(at(ctx, State::Conflict, &other));
    }
    let profile = match profile(cli, home, folder)? {
        Profile::Conflict(name) => return Ok(at(ctx, State::Conflict, &home.join(name))),
        Profile::Manual => {
            let verified = if exists { &link } else { cli.path };
            return Ok(at(ctx, State::NeedsShellSetup, verified));
        }
        Profile::Maintained => return Ok(at(ctx, State::Installed, cli.path)),
        plan @ (Profile::Ready | Profile::Write(..)) => plan,
    };
    let setup = Setup {
        link_exists: exists,
        profile,
    };
    if !exists || matches!(setup.profile, Profile::Write(..)) {
        if !install {
            return Ok(state(State::NotInstalled));
        }
        cli.recheck()?;
        if let Err(error) = apply(cli, target, &setup) {
            return Err(cleanup(error, target.local.discard()));
        }
    }
    Ok(at(ctx, State::Installed, &link))
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn private(meta: &Metadata) -> bool {
    meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o022 == 0
}

fn changed() -> io::Error {
    io::Error::other("CLI registration changed during the update")
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino(), a.mode(), a.uid(), a.gid()) == (b.dev(), b.ino(), b.mode(), b.uid(), b.gid())
}

fn staged_name() -> String {
    let suffix = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
    format!(".oah-path-{suffix:016x}")
}

fn cleanup(error: Error, result: Result<(), impl std::fmt::Display>) -> Error {
    match (error, result) {
        (Error::Fsx(first), Err(other)) => FsxError::new(
            first.kind(),
            first.path(),
            format!("{first}, cleanup failed: {other}"),
        )
        .into(),
        (first, _) => first,
    }
}

fn apply(cli: &Cli<'_>, target: &mut Home<'_>, setup: &Setup) -> Result<(), Error> {
    let home = target.path;
    let folder = &target.folder;
    let local = &mut target.local;
    local.create()?;
    let mut bin = BoundFolder::open(&home.join(".local"), "bin")?;
    let link = home.join(".local/bin/oah");
    let failed = |e| file_error(&link, e);
    let result = (|| {
        bin.create()?;
        let parent = rx::openat(folder, ".local", DIRECTORY, Mode::empty())
            .map_err(io::Error::from)
            .map_err(failed)?;
        let dir = File::from(
            rx::openat(&parent, "bin", DIRECTORY, Mode::empty())
                .map_err(io::Error::from)
                .map_err(failed)?,
        );
        if !private(&dir.metadata().map_err(failed)?)
            || !private(&File::from(parent).metadata().map_err(failed)?)
        {
            return Err(failed(changed()));
        }
        local.check()?;
        bin.check()?;
        let created = if setup.link_exists {
            None
        } else {
            Some(create_link(&dir, cli.path).map_err(failed)?)
        };
        let result = (|| {
            if !link_matches(&dir, "oah", cli.path).map_err(failed)? {
                return Err(failed(changed()));
            }
            cli.recheck()?;
            bin.check()?;
            if let Profile::Write(name, old) = &setup.profile {
                publish_profile(folder, name, old.as_ref())
                    .map_err(|e| file_error(&home.join(name), e))?;
            }
            Ok(())
        })();
        match (result, created) {
            (Err(error), Some(id)) => Err(cleanup(error, remove_ours(&dir, "oah", id))),
            (outcome, _) => outcome,
        }
    })();
    result.map_err(|e| cleanup(e, bin.discard()))
}

#[cfg(test)]
mod tests;
