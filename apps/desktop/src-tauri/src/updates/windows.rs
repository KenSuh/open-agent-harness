use std::fmt::Display;
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use oah_core::{
    ErrorDto,
    paths::{self, Env},
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION},
    Storage::FileSystem::FILE_WRITE_DATA,
};

use crate::bundled::SIDECAR_NAME;

pub(super) fn require_cli_unlocked() -> Result<(), ErrorDto> {
    let executable = std::env::current_exe().map_err(|error| check_failed("bundled", error))?;
    require_unlocked(&executable.with_file_name(SIDECAR_NAME), "bundled")?;

    let env = Env::from_process().map_err(|error| check_failed("maintained", error))?;
    // Stop an idle Supervisor daemon before checking CLI locks so updates proceed cleanly (§3.3, §11.1).
    let _ = oah_core::supervisor::stop_daemon(
        &env,
        false,
        true,
        Some("desktop_update".into()),
        &oah_core::supervisor::ClientOptions::default(),
    );
    let maintained = paths::cli_bin(&env).map_err(|error| check_failed("maintained", error))?;
    require_unlocked(&maintained, "maintained")
}

fn require_unlocked(path: &Path, copy: &str) -> Result<(), ErrorDto> {
    // Windows refuses write-data opens of mapped executables even with sharing enabled.
    let Err(error) = OpenOptions::new().access_mode(FILE_WRITE_DATA).open(path) else {
        return Ok(());
    };
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => Ok(()),
        Some(ERROR_SHARING_VIOLATION) => Err(ErrorDto {
            code: "OAH_APP_UPDATE_CLI_BUSY".into(),
            message: format!("The {copy} OAH CLI (oah.exe) is in use."),
            hint: Some("Close the running OAH CLI, then retry the update.".into()),
        }),
        _ => Err(check_failed(copy, error)),
    }
}

fn check_failed(copy: &str, error: impl Display) -> ErrorDto {
    ErrorDto {
        code: "OAH_APP_UPDATE_CLI_CHECK_FAILED".into(),
        message: format!("OAH could not check the {copy} CLI for file locks ({error})."),
        hint: Some("Check access to the CLI file, then retry the update.".into()),
    }
}
