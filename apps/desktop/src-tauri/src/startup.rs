use oah_core::config::UserSettings;
use oah_core::paths::{self, Env};
use std::ptr::null_mut;
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MessageBoxW};

const PRIMARY_LANGUAGE_MASK: u16 = 0x03ff;
const KOREAN: u16 = 0x12;

pub fn warn_if_git_too_old() -> bool {
    let Ok(env) = Env::from_process() else {
        return false;
    };
    let Some(version) = paths::git_version_mismatch(&env) else {
        return false;
    };

    let language = paths::settings_file(&env)
        .ok()
        .and_then(|file| UserSettings::read(&file).ok())
        .map(|settings| settings.values().ui.language.clone());
    let korean = match language.as_deref() {
        Some("ko") => true,
        Some("en") => false,
        // SAFETY: No arguments or pointers.
        _ => unsafe { GetUserDefaultUILanguage() & PRIMARY_LANGUAGE_MASK == KOREAN },
    };
    let [major, minor, patch] = version.found;
    let current = format!("{major}.{minor}.{patch}");
    let [major, minor, _] = version.required;
    let required = format!("{major}.{minor}");
    let (title, message) = if korean {
        (
            "OAH · Git 업데이트 필요",
            format!(
                "현재 Git 버전은 {current}입니다. OAH에는 Git {required} 이상이 필요합니다.\n\n\
                 확인을 누르면 OAH가 종료됩니다. Git for Windows를 업데이트한 뒤 OAH를 다시 열어 주세요."
            ),
        )
    } else {
        (
            "OAH · Git update required",
            format!(
                "Git {current} is installed. OAH requires Git {required} or later.\n\n\
                 Select OK to close OAH. Update Git for Windows, then reopen OAH."
            ),
        )
    };
    let title: Vec<_> = title.encode_utf16().chain([0]).collect();
    let message: Vec<_> = message.encode_utf16().chain([0]).collect();
    // SAFETY: Both strings are null-terminated and live through this blocking call.
    unsafe {
        MessageBoxW(
            null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONWARNING,
        );
    }
    true
}
