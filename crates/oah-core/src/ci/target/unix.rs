use super::{DIRECTORIES, NAME, changed, io_description, storage};
use crate::ci::Error;
use rustix::{
    fs::{self as rx, AtFlags, Mode, OFlags},
    io::Errno,
};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const DIR: OFlags = OFlags::DIRECTORY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn current(directory: &File) -> io::Result<Option<Vec<u8>>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mut file = match rx::openat(directory, NAME, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(Errno::NOENT) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "workflow is not a regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

pub(super) fn publish(
    root: &Path,
    path: &Path,
    before: Option<&[u8]>,
    after: &[u8],
) -> Result<(), Error> {
    let failed = |err: io::Error| storage(path, io_description(&err, Some(path)));
    let native = |err: Errno| failed(err.into());
    let mut directory = File::from(rx::open("/", DIR, Mode::empty()).map_err(native)?);
    for part in root
        .strip_prefix("/")
        .map_err(|err| storage(path, err))?
        .components()
    {
        directory = File::from(
            rx::openat(&directory, part.as_os_str(), DIR, Mode::empty()).map_err(native)?,
        );
    }
    for name in DIRECTORIES {
        let child = match rx::openat(&directory, name, DIR, Mode::empty()) {
            Err(Errno::NOENT) => {
                match rx::mkdirat(&directory, name, Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(err) => return Err(native(err)),
                }
                rx::openat(&directory, name, DIR, Mode::empty())
            }
            other => other,
        };
        directory = File::from(child.map_err(native)?);
    }
    if current(&directory).map_err(failed)?.as_deref() != before {
        return Err(changed(path));
    }
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|err| storage(path, err))?;
    let stage = format!(".{NAME}.{:032x}.tmp", u128::from_ne_bytes(nonce));
    let flags = OFlags::WRONLY | OFlags::EXCL | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let mut file = File::from(
        rx::openat(&directory, &stage, flags, Mode::from_raw_mode(0o666)).map_err(native)?,
    );
    let install = (|| {
        file.write_all(after)
            .and_then(|()| file.sync_all())
            .map_err(failed)?;
        if current(&directory).map_err(failed)?.as_deref() != before {
            return Err(changed(path));
        }
        if before.is_some() {
            rx::renameat(&directory, &stage, &directory, NAME).map_err(native)
        } else {
            match rx::linkat(&directory, &stage, &directory, NAME, AtFlags::empty()) {
                Err(Errno::EXIST) => Err(changed(path)),
                result => result.map_err(native),
            }
        }
    })();
    let cleanup = rx::unlinkat(&directory, &stage, AtFlags::empty());
    install?;
    match cleanup {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(err) => return Err(native(err)),
    }
    directory.sync_all().map_err(failed)?;
    if current(&directory).map_err(failed)?.as_deref() != Some(after) {
        return Err(storage(path, "written, but the file could not be verified"));
    }
    Ok(())
}
