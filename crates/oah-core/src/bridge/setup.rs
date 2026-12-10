use super::{BridgeError, active_checkout, broker, browser, device_file, status};
use crate::fsx::{self, FileLock, Fingerprint, LockOptions};
use crate::paths::Env;
use serde::{Deserialize, Serialize};
use std::io::Read;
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
    ChromeApprovalRequired,
    GeminiSignInRequired,
    GeminiSignInUnverified,
    Ready,
}

#[derive(Serialize)]
pub struct SetupStatus {
    phase: Phase,
}

pub fn setup(env: &Env, action: SetupAction) -> Result<SetupStatus, BridgeError> {
    setup_phase(env, action, broker::check).map(|phase| SetupStatus { phase })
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
    let Some(receipt) = endpoint(&endpoint_path) else {
        if !matches!(action, SetupAction::Status) {
            require_generation(env, generation)?;
            browser::open(env, &chrome, browser::DEBUG_PAGE)?;
        }
        return Ok(Phase::NeedsChromeDebugging);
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
            Some(current) if current == receipt => {
                fsx::write_atomic(&verified, ready_receipt.as_bytes())?
            }
            Some(_) => return Ok(Phase::ChromeApprovalRequired),
            None => return Ok(Phase::NeedsChromeDebugging),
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

fn endpoint(path: &Path) -> Option<String> {
    let (file, _) = fsx::open_regular(path).ok()?;
    let mut bytes = Vec::new();
    file.take(1_025).read_to_end(&mut bytes).ok()?;
    let port = chrome_port(&bytes)?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpStream::connect_timeout(&address, Duration::from_millis(150)).ok()?;
    Some(Fingerprint::of(&bytes).to_hex())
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
    use super::chrome_port;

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
            endpoint,
            format!(
                "{}\n/devtools/browser/abc\n",
                listener.local_addr().unwrap().port()
            ),
        )
        .unwrap();
        let no_connection = |_: &Env, _: u64| panic!("Status connected to Chrome");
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
