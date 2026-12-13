use super::super::{Cli, Error, FsxError, FsxErrorKind, State, Status, at};
use super::{MAX_UNITS, Value, invalid, search, validate};
use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_EXPAND_SZ,
    REG_OPTION_OPEN_LINK, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};
use windows_sys::w;

mod transaction;
use transaction::replace;

const USER: &str = "Environment";
const MACHINE: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

pub(in super::super) fn register(cli: &Cli<'_>, install: bool) -> Result<(Status, bool), Error> {
    let machine = read(HKEY_LOCAL_MACHINE, MACHINE).map_err(|err| registry_error(MACHINE, err))?;
    register_at(cli, install, USER, machine)
}

pub(in super::super) fn broadcast() -> bool {
    // SAFETY: the static UTF-16 string outlives even a delayed receiver. Timeout is per window.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            w!("Environment") as isize,
            SMTO_ABORTIFHUNG,
            250,
            null_mut(),
        ) != 0
    }
}

pub(super) fn registry_error(key: &str, err: io::Error) -> Error {
    FsxError::io(
        FsxErrorKind::Io,
        Path::new(key),
        "cannot inspect or update the CLI search path",
        err,
    )
    .into()
}

fn register_at(
    cli: &Cli<'_>,
    install: bool,
    key: &str,
    machine: Option<Value>,
) -> Result<(Status, bool), Error> {
    let ctx = cli.ctx;
    let refuse = |err| registry_error(key, err);
    let Some(folder) = cli.path.parent() else {
        return Ok((at(ctx, State::Conflict, cli.path), false));
    };
    let Some(dir) = folder.to_str().filter(|path| validate(path).is_ok()) else {
        return Ok((at(ctx, State::Conflict, folder), false));
    };
    let user = read(HKEY_CURRENT_USER, key).map_err(refuse)?;
    let value = user.clone().unwrap_or_default();
    let machine = machine
        .unwrap_or_default()
        .expanded(ctx.env)
        .map_err(|err| registry_error(MACHINE, err))?;
    let current = value.expanded(ctx.env).map_err(refuse)?;
    if !current.matches('"').count().is_multiple_of(2) {
        return Ok((at(ctx, State::Conflict, Path::new(key)), false));
    }
    let status = search::inspect(cli, &machine, &current)?;
    if status.state != State::NotInstalled {
        return Ok((status, false));
    }
    let Ok(next) = value.append(dir) else {
        return Ok((at(ctx, State::Conflict, Path::new(key)), false));
    };
    let expanded = next.expanded(ctx.env).map_err(refuse)?;
    if machine.encode_utf16().count()
        + expanded.encode_utf16().count()
        + usize::from(!machine.is_empty())
        >= MAX_UNITS
    {
        return Ok((at(ctx, State::Conflict, Path::new(key)), false));
    }
    if !install {
        return Ok((status, false));
    }
    cli.recheck()?;
    replace(key, user.as_ref(), &next).map_err(refuse)?;
    confirm(key, &next, cli)?;
    Ok((at(ctx, State::Installed, cli.path), true))
}

fn confirm(key: &str, next: &Value, cli: &Cli<'_>) -> Result<(), Error> {
    let unverified = |err| {
        FsxError::io(
            FsxErrorKind::Unverified,
            Path::new(key),
            "User PATH was committed but could not be confirmed",
            err,
        )
    };
    if read(HKEY_CURRENT_USER, key).map_err(unverified)?.as_ref() != Some(next) {
        return Err(unverified(io::Error::other("the committed value changed")).into());
    }
    cli.recheck().map_err(|err| {
        let path = if let Error::Fsx(ref e) = err {
            e.path()
        } else {
            cli.path
        };
        FsxError::new(
            FsxErrorKind::Unverified,
            path,
            format!("User PATH was committed, but CLI verification failed: {err}"),
        )
        .into()
    })
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: only successful opens and creations transfer an owned handle to Key.
        unsafe { RegCloseKey(self.0) };
    }
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code.cast_signed()))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn read(hive: HKEY, key: &str) -> io::Result<Option<Value>> {
    match open_key(hive, key)? {
        Some(open) => open.value(),
        None => Ok(None),
    }
}

fn open_key(hive: HKEY, key: &str) -> io::Result<Option<Key>> {
    let mut handle = null_mut();
    // SAFETY: hive is predefined, the terminated name and output slot live through the call.
    let code = unsafe {
        RegOpenKeyExW(
            hive,
            wide(key).as_ptr(),
            REG_OPTION_OPEN_LINK,
            KEY_QUERY_VALUE,
            &mut handle,
        )
    };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(code)?;
    Ok(Some(Key(handle)))
}

impl Key {
    fn value(&self) -> io::Result<Option<Value>> {
        let mut kind = 0;
        let mut size = 0;
        // SAFETY: a size-only query on the open key with valid output slots never reads a data buffer.
        let link = unsafe {
            RegQueryValueExW(
                self.0,
                w!("SymbolicLinkValue"),
                null(),
                &mut kind,
                null_mut(),
                &mut size,
            )
        };
        if link != ERROR_FILE_NOT_FOUND {
            check(link)?;
            return Err(invalid());
        }
        let mut data = vec![0_u16; MAX_UNITS];
        size = u32::try_from(data.len() * 2).map_err(|_| invalid())?;
        // SAFETY: the output capacity in bytes matches the entire live UTF-16 buffer.
        let code = unsafe {
            RegQueryValueExW(
                self.0,
                w!("Path"),
                null(),
                &mut kind,
                data.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(code)?;
        if !matches!(kind, REG_SZ | REG_EXPAND_SZ) || !size.is_multiple_of(2) {
            return Err(invalid());
        }
        Value::decode(&data[..size as usize / 2], kind == REG_EXPAND_SZ).map(Some)
    }

    fn write(&self, value: &Value) -> io::Result<()> {
        let data = wide(&value.raw);
        let size = u32::try_from(data.len() * 2).map_err(|_| invalid())?;
        let kind = if value.expand { REG_EXPAND_SZ } else { REG_SZ };
        // SAFETY: the byte count includes the trailing NUL and the buffer lives until return.
        check(unsafe { RegSetValueExW(self.0, w!("Path"), 0, kind, data.as_ptr().cast(), size) })
    }
}

#[cfg(test)]
mod scenarios;
#[cfg(test)]
mod tests;
