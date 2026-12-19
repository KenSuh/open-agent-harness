use super::{BridgeError, active_checkout, broker, browser, device_file, status};
use crate::fsx::{self, FileLock, Fingerprint, LockOptions};
use crate::paths::Env;
use serde::{Deserialize, Serialize};
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupAction {
    Status,
    Prepare,
    Check,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    Off,
    ChromeMissing,
    ChromeUpdateRequired,
    NeedsChromeDebugging,
    NeedsMacosPermission,
    ChromeDebuggingUnavailable,
    ChromeApprovalRequired,
    GeminiSignInRequired,
    GeminiSignInUnverified,
    Ready,
}

#[derive(Serialize)]
pub struct SetupStatus {
    phase: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guidance: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings_command: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_disk_access_command: Option<&'static str>,
}

impl SetupStatus {
    pub fn needs_attention(&self) -> bool {
        !matches!(self.phase, Phase::Off | Phase::Ready)
    }
}

pub const MACOS_SETTINGS_COMMAND: &str =
    r#"open "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders""#;
pub const MACOS_FULL_DISK_ACCESS_COMMAND: &str =
    r#"open "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles""#;

pub fn setup(env: &Env, action: SetupAction) -> Result<SetupStatus, BridgeError> {
    let phase = setup_phase(env, action, broker::check)?;
    let guidance = guidance_for(phase);
    let settings_command =
        matches!(phase, Phase::NeedsMacosPermission).then_some(MACOS_SETTINGS_COMMAND);
    let full_disk_access_command =
        matches!(phase, Phase::NeedsMacosPermission).then_some(MACOS_FULL_DISK_ACCESS_COMMAND);
    Ok(SetupStatus {
        phase,
        guidance,
        settings_command,
        full_disk_access_command,
    })
}

fn guidance_for(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::NeedsChromeDebugging => {
            Some("Enable remote debugging in chrome://inspect/#remote-debugging, then check again.")
        }
        Phase::NeedsMacosPermission => Some(
            "macOS blocked the host application from reading Chrome’s DevToolsActivePort file. On ad-hoc signed builds (or if the Files & Folders toggle resets), grant Full Disk Access in System Settings > Privacy & Security > Full Disk Access (add the host app with + and turn it on). Otherwise allow Google Chrome under Files & Folders. Quit the host completely (Cmd+Q), reopen it, and check again.",
        ),
        Phase::ChromeDebuggingUnavailable => Some(
            "Chrome’s DevToolsActivePort file or local debugging endpoint could not be reached or read. Check that Chrome is running as the same user with remote debugging enabled (not elevated differently, and not blocked by Windows Controlled Folder Access or Linux sandbox/file permissions), restart Chrome completely if needed, and check again.",
        ),
        Phase::ChromeApprovalRequired => Some(
            "In OAH Desktop select Request Chrome access, or run oah bridge setup --check from a supported local terminal. Choose Allow for OAH’s own connection in Chrome, even if you already approved another DevTools client.",
        ),
        _ => None,
    }
}

pub(super) fn ready(env: &Env) -> Result<bool, BridgeError> {
    setup_phase(env, SetupAction::Status, broker::check).map(|phase| matches!(phase, Phase::Ready))
}

fn setup_phase(
    env: &Env,
    action: SetupAction,
    check: impl FnOnce(&Env, u64) -> Result<Phase, BridgeError>,
) -> Result<Phase, BridgeError> {
    if !status(env)?.enabled {
        return Ok(Phase::Off);
    }
    let device = device_file(env)?;
    let verified = device.with_file_name("gemini-chrome-session");
    let _lock = if matches!(action, SetupAction::Status) {
        None
    } else {
        Some(FileLock::acquire(
            &device.with_file_name("gemini-chrome-setup"),
            LockOptions::default(),
        )?)
    };
    if matches!(action, SetupAction::Check) {
        fsx::write_atomic(&verified, b"")?;
    }
    let (_, generation) = active_checkout(env)?;
    let Some(chrome) = browser::installed(env) else {
        if !matches!(action, SetupAction::Prepare) {
            return Ok(Phase::ChromeMissing);
        }
        let chrome = browser::install(env)?;
        require_generation(env, generation)?;
        browser::open(env, &chrome, browser::GEMINI_PAGE)?;
        return Ok(Phase::GeminiSignInRequired);
    };
    if browser::outdated(env, &chrome) {
        if matches!(action, SetupAction::Prepare) {
            require_generation(env, generation)?;
            browser::open(env, &chrome, "chrome://settings/help")?;
        }
        return Ok(Phase::ChromeUpdateRequired);
    }
    let endpoint_path = browser::endpoint_file(env)?;
    let receipt = match endpoint(&endpoint_path) {
        Ok(receipt) => receipt,
        Err(phase) => {
            if matches!(
                phase,
                Phase::NeedsChromeDebugging | Phase::ChromeDebuggingUnavailable
            ) && !matches!(action, SetupAction::Status)
            {
                require_generation(env, generation)?;
                browser::open(env, &chrome, browser::DEBUG_PAGE)?;
            }
            return Ok(phase);
        }
    };
    let ready_receipt = format!("{generation}:{receipt}");
    if !matches!(action, SetupAction::Check) {
        return Ok(if verified_endpoint(&verified, &ready_receipt) {
            Phase::Ready
        } else {
            Phase::ChromeApprovalRequired
        });
    }
    let phase = check(env, generation)?;
    require_generation(env, generation)?;
    if matches!(phase, Phase::Ready) {
        match endpoint(&endpoint_path) {
            Ok(current) if current == receipt => {
                fsx::write_atomic(&verified, ready_receipt.as_bytes())?
            }
            Ok(_) => return Ok(Phase::ChromeApprovalRequired),
            Err(phase) => return Ok(phase),
        };
    }
    Ok(phase)
}

fn require_generation(env: &Env, generation: u64) -> Result<(), BridgeError> {
    if active_checkout(env)?.1 != generation {
        return Err(BridgeError::state(
            "Gemini Bridge was reconfigured during setup.",
        ));
    }
    Ok(())
}

fn endpoint_error(error: io::Error) -> Phase {
    match error.kind() {
        io::ErrorKind::NotFound => Phase::NeedsChromeDebugging,
        io::ErrorKind::PermissionDenied if cfg!(target_os = "macos") => Phase::NeedsMacosPermission,
        _ => Phase::ChromeDebuggingUnavailable,
    }
}

fn endpoint(path: &Path) -> Result<String, Phase> {
    let (file, _) = fsx::open_regular(path).map_err(|error| match error {
        fsx::RegularOpenError::Inspect(error) | fsx::RegularOpenError::Open(error) => {
            endpoint_error(error)
        }
    })?;
    let mut bytes = Vec::new();
    file.take(1_025)
        .read_to_end(&mut bytes)
        .map_err(endpoint_error)?;
    let port = chrome_port(&bytes).ok_or(Phase::ChromeDebuggingUnavailable)?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpStream::connect_timeout(&address, Duration::from_millis(150))
        .map_err(|_| Phase::ChromeDebuggingUnavailable)?;
    Ok(Fingerprint::of(&bytes).to_hex())
}

fn chrome_port(bytes: &[u8]) -> Option<u16> {
    if bytes.len() > 1024 {
        return None;
    }
    let mut lines = std::str::from_utf8(bytes).ok()?.lines();
    let port = lines
        .next()?
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port > 0)?;
    let identifier = lines.next()?.trim().strip_prefix("/devtools/browser/")?;
    (!identifier.is_empty()
        && identifier
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        && lines.all(|line| line.trim().is_empty()))
    .then_some(port)
}

fn verified_endpoint(path: &Path, expected: &str) -> bool {
    let Ok((file, _)) = fsx::open_regular(path) else {
        return false;
    };
    let mut actual = Vec::new();
    file.take(expected.len() as u64 + 1)
        .read_to_end(&mut actual)
        .is_ok()
        && actual == expected.as_bytes()
}

#[cfg(test)]
mod tests {
    use super::{Phase, chrome_port, endpoint};

    #[test]
    fn endpoint_distinguishes_missing_and_unusable_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("DevToolsActivePort");
        assert!(matches!(endpoint(&path), Err(Phase::NeedsChromeDebugging)));
        std::fs::write(&path, b"malformed\n").unwrap();
        assert!(matches!(
            endpoint(&path),
            Err(Phase::ChromeDebuggingUnavailable)
        ));
    }

    #[test]
    fn chrome_debugging_unavailable_guidance_covers_non_macos_causes() {
        let guidance = super::guidance_for(Phase::ChromeDebuggingUnavailable)
            .expect("chrome_debugging_unavailable has guidance");
        assert!(guidance.contains("same user"));
        assert!(guidance.contains("Controlled Folder Access"));
        assert!(guidance.contains("Linux sandbox/file permissions"));
        assert!(guidance.contains("restart Chrome completely"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_endpoint_reports_both_permission_errnos() {
        for errno in [libc::EPERM, libc::EACCES] {
            assert!(matches!(
                super::endpoint_error(std::io::Error::from_raw_os_error(errno)),
                Phase::NeedsMacosPermission
            ));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn failed_recheck_revokes_readiness_for_the_same_chrome_endpoint() {
        use super::{Phase, SetupAction, browser, setup_phase};
        use crate::paths::Env;
        use std::fs;
        use std::net::TcpListener;

        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let env = Env::new(root)
            .unwrap()
            .with("HOME", root)
            .with("OAH_HOME", root)
            .with("PATH", root);
        let chrome = root.join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
        fs::create_dir_all(chrome.parent().unwrap()).unwrap();
        fs::write(chrome, b"").unwrap();
        let configure = |enabled, generation| {
            fs::write(
                root.join("gemini-bridge.json"),
                serde_json::to_vec(&serde_json::json!({
                    "enabled": enabled, "checkout": root, "registered": null, "generation": generation,
                }))
                .unwrap(),
            )
            .unwrap();
        };
        configure(true, 1);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = browser::endpoint_file(&env).unwrap();
        fs::create_dir_all(endpoint.parent().unwrap()).unwrap();
        fs::write(
            &endpoint,
            format!(
                "{}\n/devtools/browser/abc\n",
                listener.local_addr().unwrap().port()
            ),
        )
        .unwrap();
        let no_connection = |_: &Env, _: u64| panic!("Status connected to Chrome");
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&endpoint, fs::Permissions::from_mode(0o000)).unwrap();
        let denied = super::setup(&env, SetupAction::Status).unwrap();
        assert!(matches!(denied.phase, Phase::NeedsMacosPermission));
        assert_eq!(denied.settings_command, Some(super::MACOS_SETTINGS_COMMAND));
        assert_eq!(
            denied.full_disk_access_command,
            Some(super::MACOS_FULL_DISK_ACCESS_COMMAND)
        );
        let guidance = denied.guidance.unwrap();
        assert!(guidance.contains("Full Disk Access"));
        assert!(guidance.contains("Files & Folders"));
        assert!(guidance.contains("Cmd+Q"));
        fs::set_permissions(&endpoint, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            setup_phase(&env, SetupAction::Check, |_, _| Ok(Phase::Ready)),
            Ok(Phase::Ready)
        ));
        assert!(matches!(
            setup_phase(&env, SetupAction::Status, no_connection),
            Ok(Phase::Ready)
        ));

        configure(false, 2);
        assert!(matches!(
            setup_phase(&env, SetupAction::Status, no_connection),
            Ok(Phase::Off)
        ));
        configure(true, 3);
        assert!(matches!(
            setup_phase(&env, SetupAction::Prepare, no_connection),
            Ok(Phase::ChromeApprovalRequired)
        ));

        assert!(matches!(
            setup_phase(&env, SetupAction::Check, |_, _| Ok(
                Phase::ChromeApprovalRequired
            )),
            Ok(Phase::ChromeApprovalRequired)
        ));
        assert!(matches!(
            setup_phase(&env, SetupAction::Status, no_connection),
            Ok(Phase::ChromeApprovalRequired)
        ));
    }

    #[test]
    fn stable_chrome_port_file_is_bounded_and_local() {
        assert_eq!(
            chrome_port(b"9222\r\n/devtools/browser/8c5-f4e\r\n"),
            Some(9222)
        );
        for bytes in [
            b"0\n/devtools/browser/abc".as_slice(),
            b"65536\n/devtools/browser/abc",
            b"9222\nhttps://example.com/abc",
            b"9222\n/devtools/page/abc",
            b"9222\n/devtools/browser/abc?extra",
            b"9222\n/devtools/browser/abc\nextra",
        ] {
            assert_eq!(chrome_port(bytes), None);
        }
    }
}
