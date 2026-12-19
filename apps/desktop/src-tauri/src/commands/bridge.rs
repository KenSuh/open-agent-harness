use super::Shell;
use crate::MAIN_WINDOW;
use oah_core::bridge::{
    self, BridgeStatus, SetBridge, SetupAction, SetupStatus, WorkerAccess, WorkerStatus,
};
use oah_core::dto::Empty;
use oah_core::{Error, ErrorDto, paths};
use tauri::{State, WebviewWindow};

#[tauri::command]
pub fn bridge_get(req: Empty, shell: State<'_, Shell>) -> Result<BridgeStatus, ErrorDto> {
    let _ = req;
    let env = shell.session.env();
    bridge::status(env).map_err(|error| error.dto(env))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerAccessRequest {
    project_id: String,
    action: WorkerAccess,
}

#[tauri::command]
pub async fn bridge_worker_access(
    req: WorkerAccessRequest,
    shell: State<'_, Shell>,
) -> Result<WorkerStatus, ErrorDto> {
    let env = shell.session.env().clone();
    let project = shell
        .session
        .project()
        .filter(|active| active.id == req.project_id)
        .ok_or_else(|| ErrorDto {
            code: "OAH_BRIDGE_PROJECT_CHANGED".into(),
            message: "The open project changed. Check its worker permission again.".into(),
            hint: None,
        })?;
    tauri::async_runtime::spawn_blocking(move || {
        bridge::worker_access_from_desktop(&env, &project.project.root, req.action)
            .map_err(|error| error.dto(&env))
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_BRIDGE_INTERRUPTED".into(),
        message: "The worker permission check was interrupted.".into(),
        hint: None,
    })?
}

#[tauri::command]
pub async fn bridge_set(req: SetBridge, shell: State<'_, Shell>) -> Result<BridgeStatus, ErrorDto> {
    let env = shell.session.env().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let cli = paths::cli_bin(&env).map_err(|error| Error::from(error).to_dto(&env))?;
        if req.enabled && !cli.is_file() {
            return Err(ErrorDto {
                code: "OAH_BRIDGE_CLI_MISSING".into(),
                message: "The bundled OAH CLI is not installed.".into(),
                hint: Some(
                    "Restart the desktop app or enable the bridge from the installed OAH CLI."
                        .into(),
                ),
            });
        }
        bridge::configure(&env, &cli, req).map_err(|error| error.dto(&env))
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_BRIDGE_INTERRUPTED".into(),
        message: "The Gemini Bridge settings update was interrupted.".into(),
        hint: Some("Reopen Settings to check the current state.".into()),
    })?
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupRequest {
    action: SetupAction,
}

#[derive(serde::Serialize)]
pub struct DesktopSetupStatus {
    #[serde(flatten)]
    status: SetupStatus,
    macos_adhoc_signed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacosSettingsPane {
    FullDiskAccess,
    FilesAndFolders,
}

impl MacosSettingsPane {
    #[cfg(any(target_os = "macos", test))]
    const fn url(self) -> &'static str {
        match self {
            Self::FullDiskAccess => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"
            }
            Self::FilesAndFolders => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"
            }
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenMacosSettingsRequest {
    pane: MacosSettingsPane,
}

#[tauri::command]
pub async fn bridge_setup(
    req: SetupRequest,
    shell: State<'_, Shell>,
) -> Result<DesktopSetupStatus, ErrorDto> {
    let env = shell.session.env().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if matches!(req.action, SetupAction::Check)
            && bridge::status(&env)
                .map_err(|error| error.dto(&env))?
                .enabled
        {
            bridge::register_desktop(&env).map_err(|error| error.dto(&env))?;
        }
        let status = bridge::setup(&env, req.action).map_err(|error| error.dto(&env))?;
        Ok(DesktopSetupStatus {
            status,
            macos_adhoc_signed: is_macos_adhoc_signed(),
        })
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_BRIDGE_INTERRUPTED".into(),
        message: "The Chrome setup check was interrupted.".into(),
        hint: Some("Reopen Settings to continue Bridge setup.".into()),
    })?
}

#[tauri::command]
pub async fn bridge_open_macos_settings(
    req: OpenMacosSettingsRequest,
    window: WebviewWindow,
) -> Result<Empty, ErrorDto> {
    if window.label() != MAIN_WINDOW {
        return Err(ErrorDto {
            code: "OAH_BRIDGE_SETTINGS_WINDOW".into(),
            message: "Open macOS System Settings from the main OAH window.".into(),
            hint: None,
        });
    }
    open_macos_settings_pane(req.pane).await?;
    Ok(Empty {})
}

#[cfg(target_os = "macos")]
async fn open_macos_settings_pane(pane: MacosSettingsPane) -> Result<(), ErrorDto> {
    let url = pane.url();
    tauri::async_runtime::spawn_blocking(move || {
        let status = std::process::Command::new("/usr/bin/open")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|_| open_macos_settings_failed())?;
        if status.success() {
            Ok(())
        } else {
            Err(open_macos_settings_failed())
        }
    })
    .await
    .map_err(|_| open_macos_settings_failed())?
}

#[cfg(not(target_os = "macos"))]
async fn open_macos_settings_pane(_pane: MacosSettingsPane) -> Result<(), ErrorDto> {
    Err(ErrorDto {
        code: "OAH_BRIDGE_MACOS_ONLY".into(),
        message: "macOS System Settings can only be opened on macOS.".into(),
        hint: None,
    })
}

#[cfg(target_os = "macos")]
fn open_macos_settings_failed() -> ErrorDto {
    ErrorDto {
        code: "OAH_BRIDGE_MACOS_SETTINGS_OPEN".into(),
        message: "OAH could not open macOS System Settings.".into(),
        hint: Some("Run the Terminal command shown below instead.".into()),
    }
}

/// Returns `true` on macOS when the running OAH Desktop binary is ad-hoc signed or unsigned
/// (i.e. has no Developer ID signature), where macOS Files & Folders toggles for Chrome reset.
/// Returns `false` on non-macOS and falls back safely to `false` if inspection is unavailable.
fn is_macos_adhoc_signed() -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::sync::OnceLock;
        static ADHOC: OnceLock<bool> = OnceLock::new();
        *ADHOC.get_or_init(detect_macos_adhoc_signed)
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
fn detect_macos_adhoc_signed() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Ok(output) = std::process::Command::new("/usr/bin/codesign")
        .args(["-dv", "--"])
        .arg(&exe)
        .stdin(std::process::Stdio::null())
        .output()
    else {
        return false;
    };
    let mut combined = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.stdout.is_empty() {
        combined.push('\n');
        combined.push_str(&String::from_utf8_lossy(&output.stdout));
    }
    is_adhoc_codesign_output(&combined, output.status.success())
}

#[cfg(any(target_os = "macos", test))]
fn is_adhoc_codesign_output(output: &str, success: bool) -> bool {
    if !success {
        return output.contains("code object is not signed at all");
    }
    for line in output.lines().map(str::trim) {
        if line == "Signature=adhoc" {
            return true;
        }
        if line.starts_with("CodeDirectory")
            && let Some(flags) = line.split("flags=").nth(1)
            && let Some(open) = flags.find('(')
            && let Some(close) = flags[open + 1..].find(')')
            && flags[open + 1..open + 1 + close]
                .split(',')
                .any(|flag| flag.trim() == "adhoc")
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{MacosSettingsPane, OpenMacosSettingsRequest, is_adhoc_codesign_output};

    #[test]
    fn allowlisted_macos_settings_panes_map_only_to_expected_urls() {
        assert_eq!(
            MacosSettingsPane::FullDiskAccess.url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"
        );
        assert_eq!(
            MacosSettingsPane::FilesAndFolders.url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"
        );
    }

    #[test]
    fn open_macos_settings_request_rejects_unknown_panes_and_extra_fields() {
        let fda: OpenMacosSettingsRequest =
            serde_json::from_str(r#"{"pane":"full_disk_access"}"#).unwrap();
        assert_eq!(fda.pane, MacosSettingsPane::FullDiskAccess);
        let faf: OpenMacosSettingsRequest =
            serde_json::from_str(r#"{"pane":"files_and_folders"}"#).unwrap();
        assert_eq!(faf.pane, MacosSettingsPane::FilesAndFolders);

        for invalid in [
            r#"{"pane":"Privacy_AllFiles"}"#,
            r#"{"pane":"Privacy_Camera"}"#,
            r#"{"pane":"https://example.com"}"#,
            r#"{"pane":"full_disk_access","extra":true}"#,
            r#"{}"#,
        ] {
            assert!(
                serde_json::from_str::<OpenMacosSettingsRequest>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn codesign_parser_distinguishes_adhoc_unsigned_and_developer_id_builds() {
        let adhoc_bundle = "\
Executable=/Applications/OAH.app/Contents/MacOS/oah-desktop
Identifier=dev.oah.desktop
Format=app bundle with Mach-O thin (arm64)
CodeDirectory v=20500 size=67344 flags=0x10002(adhoc,runtime) hashes=2098+3 location=embedded
Signature=adhoc
TeamIdentifier=not set
";
        assert!(is_adhoc_codesign_output(adhoc_bundle, true));

        let adhoc_flag_only =
            "CodeDirectory v=20400 size=100 flags=0x20002(adhoc,linker-signed) hashes=1+0\n";
        assert!(is_adhoc_codesign_output(adhoc_flag_only, true));

        let unsigned = "/tmp/oah-desktop: code object is not signed at all\n";
        assert!(is_adhoc_codesign_output(unsigned, false));

        let developer_id = "\
Executable=/Applications/OAH.app/Contents/MacOS/oah-desktop
Identifier=dev.oah.desktop
CodeDirectory v=20500 size=637 flags=0x12a00(kill,restrict,library-validation,runtime) hashes=9+7 location=embedded
Signature size=8990
TeamIdentifier=ABCDE12345
";
        assert!(!is_adhoc_codesign_output(developer_id, true));

        let platform_signed = "\
Executable=/usr/bin/true
CodeDirectory v=20400 size=231 flags=0x0(none) hashes=2+2 location=embedded
Signature size=4202
TeamIdentifier=not set
";
        assert!(!is_adhoc_codesign_output(platform_signed, true));

        // Unexpected failure falls back safely to false.
        assert!(!is_adhoc_codesign_output(
            "codesign: permission denied",
            false
        ));
    }
}
