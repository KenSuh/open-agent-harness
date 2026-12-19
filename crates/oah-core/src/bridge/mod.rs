mod broker;
mod browser;
mod chrome;
mod dependencies;
mod profile;
mod requests;
mod session;
mod setup;
mod workers;

pub use broker::register_desktop;
pub use broker::serve_local;
pub use requests::{Prompt, ask};
pub use session::{interactive, interactive_setup};
pub use setup::{
    MACOS_FULL_DISK_ACCESS_COMMAND, MACOS_SETTINGS_COMMAND, SetupAction, SetupStatus, setup,
};
pub use workers::{
    WorkerAccess, WorkerStatus, run_worker, worker_access, worker_access_from_desktop,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionAccess {
    Interactive,
    Worker,
    Unverified,
}

pub const SESSION_GUIDANCE: &str = "This MCP session is unverified. From the project in a supported local terminal, run `oah bridge workers allow`, then start a new Antigravity session with `oah bridge run agy` (or use `claude` or `codex` for that agent). A running IDE session does not inherit the permission.";

pub fn session_access(env: &paths::Env) -> SessionAccess {
    if workers::authorized(env) {
        SessionAccess::Worker
    } else if interactive(env) {
        SessionAccess::Interactive
    } else {
        SessionAccess::Unverified
    }
}

pub fn path_cli_difference(env: &paths::Env) -> Option<(PathBuf, PathBuf)> {
    use crate::proc::resolve::{self, Resolution, Rule};

    let native = paths::cli_bin(env).ok()?;
    let resolved_native = std::fs::canonicalize(&native).ok()?;
    let Resolution::Found(found) = resolve::resolve(env, "oah", Rule::host()) else {
        return None;
    };
    let resolved_path = std::fs::canonicalize(&found.source).ok()?;
    (resolved_path != resolved_native).then_some((found.source, native))
}

use crate::fsx::{self, FileLock, LockOptions};
use crate::{Coded, Error, ErrorDto, paths};
use paths::Env;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum BridgeError {
    Refused(&'static str, String),
    Files(Error),
}

impl BridgeError {
    fn invalid(message: impl Into<String>) -> Self {
        Self::Refused("OAH_BRIDGE_INVALID", message.into())
    }

    fn state(message: impl Into<String>) -> Self {
        Self::Refused("OAH_BRIDGE_STATE", message.into())
    }

    fn io(error: io::Error) -> Self {
        Self::state(error.to_string())
    }

    pub fn dto(&self, env: &Env) -> ErrorDto {
        match self {
            Self::Files(error) => error.to_dto(env),
            Self::Refused(code, message) => ErrorDto {
                code: (*code).into(),
                message: crate::dto::display_text(env, message),
                hint: None,
            },
        }
    }
}

impl From<paths::PathsError> for BridgeError {
    fn from(error: paths::PathsError) -> Self {
        Self::Files(error.into())
    }
}

impl From<fsx::FsxError> for BridgeError {
    fn from(error: fsx::FsxError) -> Self {
        Self::Files(error.into())
    }
}

impl Coded for BridgeError {
    fn code(&self) -> &'static str {
        match self {
            Self::Refused(code, _) => code,
            Self::Files(error) => error.code(),
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Refused(_, message) => message.clone(),
            Self::Files(error) => error.message(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    enabled: bool,
    checkout: Option<PathBuf>,
    registered: Option<profile::Registration>,
    #[serde(default)]
    generation: u64,
    #[serde(default)]
    worker_projects: Vec<workers::Scope>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetBridge {
    pub enabled: bool,
    pub checkout: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct BridgeStatus {
    pub enabled: bool,
    pub checkout: Option<PathBuf>,
}

fn device_file(env: &Env) -> Result<PathBuf, BridgeError> {
    Ok(paths::oah_home(env)?.join("gemini-bridge.json"))
}

fn read_device(file: &Path) -> Result<Device, BridgeError> {
    match fsx::read_regular_optional(file)? {
        Some((bytes, _)) => serde_json::from_slice(&bytes)
            .map_err(|_| BridgeError::state("The Gemini Bridge settings are unreadable.")),
        None => Ok(Device::default()),
    }
}

fn save_device(file: &Path, value: &Device) -> Result<(), BridgeError> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|_| BridgeError::state("Cannot encode the Gemini Bridge settings."))?;
    fsx::write_atomic(file, &bytes)?;
    Ok(())
}

pub fn status(env: &Env) -> Result<BridgeStatus, BridgeError> {
    let state = read_device(&device_file(env)?)?;
    Ok(BridgeStatus {
        enabled: state.enabled,
        checkout: state.checkout,
    })
}

pub fn configure(env: &Env, cli: &Path, change: SetBridge) -> Result<BridgeStatus, BridgeError> {
    let file = device_file(env)?;
    let home = file.parent().expect("device file has parent");
    std::fs::create_dir_all(home).map_err(BridgeError::io)?;
    let _lock = FileLock::acquire(&file, LockOptions::default())?;
    let mut state = read_device(&file)?;
    state.generation = state.generation.wrapping_add(1);
    if change.enabled {
        let checkout = match change.checkout {
            Some(path) => chrome::compatible_checkout(&path)?,
            None => match state
                .checkout
                .as_deref()
                .and_then(|path| chrome::compatible_checkout(path).ok())
                .or_else(|| chrome::discover_checkout(env))
            {
                Some(path) => path,
                None => dependencies::install_adapter(env)?,
            },
        };
        dependencies::ensure_node(env)?;
        let registration = state
            .registered
            .clone()
            .map_or_else(|| profile::Registration::resolve(env, cli), Ok)?;
        let edits = registration.plan(true)?;
        state.enabled = false;
        state.checkout = Some(checkout);
        state.registered = Some(registration);
        save_device(&file, &state)?;
        profile::apply(&edits)?;
        state.enabled = true;
    } else {
        state.enabled = false;
        save_device(&file, &state)?;
        if let Some(registration) = state.registered.as_ref() {
            profile::apply(&registration.plan(false)?)?;
            state.registered = None;
        }
    }
    save_device(&file, &state)?;
    Ok(BridgeStatus {
        enabled: state.enabled,
        checkout: state.checkout,
    })
}

fn active_checkout(env: &Env) -> Result<(PathBuf, u64), BridgeError> {
    let state = read_device(&device_file(env)?)?;
    if !state.enabled {
        return Err(BridgeError::Refused(
            "OAH_BRIDGE_OFF",
            "Gemini Bridge is off.".into(),
        ));
    }
    state
        .checkout
        .map(|checkout| (checkout, state.generation))
        .ok_or_else(|| BridgeError::state("The enabled bridge has no checkout."))
}
