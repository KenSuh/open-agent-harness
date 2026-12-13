use super::super::{Cli, Error, FsxError, FsxErrorKind, State, Status, at, state};
use super::{entries, invalid, registry::registry_error};
use crate::paths::Env;
use std::{fs, io, path::Path};
use windows_sys::Win32::Foundation::{
    ERROR_BAD_NET_NAME, ERROR_BAD_NETPATH, ERROR_BAD_PATHNAME, ERROR_DIRECTORY,
    ERROR_FILENAME_EXCED_RANGE, ERROR_INVALID_DRIVE, ERROR_INVALID_NAME, ERROR_NOT_READY,
};

fn names(env: &Env) -> Result<Vec<String>, Error> {
    let extensions = env
        .var("PATHEXT")
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".as_ref());
    let extensions = extensions
        .to_str()
        .ok_or_else(|| registry_error("PATHEXT", invalid()))?;
    let mut names = vec!["oah.ps1".to_owned()];
    for suffix in extensions.split(';').filter(|s| !s.is_empty()) {
        if !suffix.starts_with('.')
            || suffix.len() < 2
            || suffix.contains(['\\', '/', ':', '"', '<', '>', '|', '*', '?'])
            || suffix.chars().any(char::is_control)
        {
            return Err(registry_error("PATHEXT", invalid()));
        }
        let name = format!("oah{}", suffix.to_ascii_lowercase());
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

fn unusable(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::PermissionDenied
    ) || matches!(
        err.raw_os_error().map(i32::cast_unsigned),
        Some(
            ERROR_BAD_NET_NAME
                | ERROR_BAD_NETPATH
                | ERROR_BAD_PATHNAME
                | ERROR_DIRECTORY
                | ERROR_FILENAME_EXCED_RANGE
                | ERROR_INVALID_DRIVE
                | ERROR_INVALID_NAME
                | ERROR_NOT_READY
        )
    )
}

fn inspect_error(path: &Path, err: io::Error) -> Error {
    FsxError::io(
        FsxErrorKind::Io,
        path,
        "cannot resolve a PATH candidate",
        err,
    )
    .into()
}

pub(super) fn inspect(cli: &Cli<'_>, machine: &str, user: &str) -> Result<Status, Error> {
    let ctx = cli.ctx;
    let names = names(ctx.env)?;
    if !names.iter().any(|s| s == "oah.exe") {
        return Ok(state(State::Unavailable));
    }
    let process = ctx
        .env
        .var("PATH")
        .unwrap_or_default()
        .to_str()
        .ok_or_else(|| registry_error("PATH", invalid()))?;
    let owned = fs::canonicalize(cli.path).map_err(|e| inspect_error(cli.path, e))?;
    let mut registered = false;
    let folder = cli
        .path
        .parent()
        .ok_or_else(|| inspect_error(cli.path, invalid()))?;
    for (text, persistent) in [
        (machine, false),
        (user, true),
        (process, false),
        (
            folder
                .to_str()
                .ok_or_else(|| inspect_error(folder, invalid()))?,
            false,
        ),
    ] {
        for entry in entries(text) {
            let path = Path::new(entry.trim());
            let dir = ctx.env.cwd().join(path);
            for name in &names {
                let candidate = dir.join(name);
                match fs::metadata(&candidate) {
                    Ok(meta) if meta.is_file() => {
                        if name == "oah.exe"
                            && fs::canonicalize(&candidate)
                                .map_err(|e| inspect_error(&candidate, e))?
                                == owned
                        {
                            registered |= persistent && path.is_absolute() && entry == entry.trim();
                        } else {
                            return Ok(at(ctx, State::Conflict, &candidate));
                        }
                    }
                    Ok(_) => {}
                    Err(err) if unusable(&err) => {}
                    Err(err) => return Err(inspect_error(&candidate, err)),
                }
            }
        }
    }
    if registered {
        Ok(at(ctx, State::Installed, cli.path))
    } else {
        Ok(state(State::NotInstalled))
    }
}
