use super::BridgeError;
use crate::paths::{self, Env};
#[cfg(any(target_os = "macos", windows))]
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "macos"))]
use std::process::Stdio;
#[cfg(any(target_os = "macos", windows))]
use std::time::Duration;

pub(super) const DEBUG_PAGE: &str = "chrome://inspect/#remote-debugging";
pub(super) const GEMINI_PAGE: &str = "https://gemini.google.com/app";

pub(super) fn installed(env: &Env) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let candidates = [
        Some(PathBuf::from("/Applications/Google Chrome.app")),
        paths::user_home(env)
            .ok()
            .map(|home| home.join("Applications/Google Chrome.app")),
    ];
    #[cfg(windows)]
    let candidates = ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"].map(|name| {
        let root = PathBuf::from(env.non_empty(name)?);
        root.is_absolute()
            .then(|| root.join("Google/Chrome/Application/chrome.exe"))
    });
    #[cfg(not(any(target_os = "macos", windows)))]
    let candidates = {
        let _ = env;
        LINUX_CHROME_CANDIDATES.map(|path| Some(PathBuf::from(path)))
    };
    candidates
        .into_iter()
        .flatten()
        .find(|path| chrome_exists(path))
}

fn chrome_exists(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    return path.join("Contents/MacOS/Google Chrome").is_file();
    #[cfg(not(target_os = "macos"))]
    return path.is_file();
}

pub(super) fn outdated(env: &Env, path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    let version = run(
        env,
        Path::new("/usr/libexec/PlistBuddy"),
        &[
            OsStr::new("-c"),
            OsStr::new("Print CFBundleShortVersionString"),
            path.join("Contents/Info.plist").as_os_str(),
        ],
        2,
    )
    .ok()
    .and_then(|output| output.status.success().then_some(output.stdout))
    .and_then(|bytes| String::from_utf8(bytes).ok())
    .and_then(|version| version.trim().split('.').next()?.parse::<u32>().ok());
    #[cfg(windows)]
    let version = {
        let _ = env;
        path.parent()
            .and_then(|root| std::fs::read_dir(root).ok())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().join("chrome.dll").is_file())
            .filter_map(|entry| {
                entry
                    .file_name()
                    .to_str()?
                    .split('.')
                    .next()?
                    .parse::<u32>()
                    .ok()
            })
            .max()
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let version: Option<u32> = {
        let _ = (env, path);
        None
    };
    version.is_some_and(|major| major < 144)
}

pub(super) fn endpoint_file(env: &Env) -> Result<PathBuf, BridgeError> {
    let home = paths::user_home(env)?;
    #[cfg(target_os = "macos")]
    let directory = home.join("Library/Application Support/Google/Chrome");
    #[cfg(windows)]
    let directory = env
        .non_empty("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join("AppData/Local"))
        .join("Google/Chrome/User Data");
    #[cfg(not(any(target_os = "macos", windows)))]
    let endpoint = linux_endpoint_file(env, &home);
    #[cfg(any(target_os = "macos", windows))]
    let endpoint = directory.join("DevToolsActivePort");
    Ok(endpoint)
}

#[cfg(any(not(any(target_os = "macos", windows)), test))]
const LINUX_CHROME_CANDIDATES: [&str; 3] = [
    "/usr/bin/google-chrome-stable",
    "/usr/bin/google-chrome",
    "/opt/google/chrome/google-chrome",
];

#[cfg(any(not(any(target_os = "macos", windows)), test))]
fn linux_endpoint_file(env: &Env, home: &Path) -> PathBuf {
    let config_root = env
        .non_empty("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    config_root.join("google-chrome/DevToolsActivePort")
}

pub(super) fn open(env: &Env, chrome: &Path, url: &'static str) -> Result<(), BridgeError> {
    #[cfg(target_os = "macos")]
    return succeeded(
        env,
        Path::new("/usr/bin/open"),
        &[OsStr::new("-a"), chrome.as_os_str(), OsStr::new(url)],
        10,
        "Chrome could not open the setup page.",
    );
    #[cfg(not(target_os = "macos"))]
    {
        let _ = env;
        crate::proc::background_command(chrome)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|mut child| {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            })
            .map_err(|_| failed("Chrome could not open the setup page."))
    }
}

pub(super) fn install(env: &Env) -> Result<PathBuf, BridgeError> {
    #[cfg(target_os = "macos")]
    install_macos(env)?;
    #[cfg(windows)]
    install_windows(env)?;
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = env;
        Err(failed(
            "Install Google Chrome for this platform, then retry Bridge setup.",
        ))
    }
    #[cfg(any(target_os = "macos", windows))]
    installed(env)
        .ok_or_else(|| failed("Chrome installation finished without an installed browser."))
}

#[cfg(target_os = "macos")]
fn install_macos(env: &Env) -> Result<(), BridgeError> {
    let applications = paths::user_home(env)?.join("Applications");
    std::fs::create_dir_all(&applications).map_err(BridgeError::io)?;
    let stage = tempfile::tempdir_in(&applications).map_err(BridgeError::io)?;
    let image = stage.path().join("chrome.dmg");
    let mount = stage.path().join("mount");
    std::fs::create_dir(&mount).map_err(BridgeError::io)?;
    download(
        env,
        Path::new("/usr/bin/curl"),
        "https://dl.google.com/chrome/mac/universal/stable/GGRO/googlechrome.dmg",
        &image,
        "Chrome could not be downloaded from Google.",
    )?;
    let hdiutil = Path::new("/usr/bin/hdiutil");
    if let Err(error) = succeeded(
        env,
        hdiutil,
        &[
            OsStr::new("attach"),
            OsStr::new("-readonly"),
            OsStr::new("-nobrowse"),
            OsStr::new("-mountpoint"),
            mount.as_os_str(),
            image.as_os_str(),
        ],
        90,
        "The Google Chrome disk image could not be opened.",
    ) {
        let _ = run(env, hdiutil, &[OsStr::new("detach"), mount.as_os_str()], 15);
        return Err(error);
    }
    let name = "Google Chrome.app";
    let copied = stage.path().join(name);
    let copied_result = succeeded(
        env,
        Path::new("/usr/bin/ditto"),
        &[mount.join(name).as_os_str(), copied.as_os_str()],
        120,
        "Chrome could not be copied into the user Applications folder.",
    );
    succeeded(
        env,
        hdiutil,
        &[OsStr::new("detach"), mount.as_os_str()],
        20,
        "The Chrome disk image could not be ejected.",
    )?;
    copied_result?;
    succeeded(
        env,
        Path::new("/usr/bin/codesign"),
        &[
            OsStr::new("--verify"),
            OsStr::new("--deep"),
            OsStr::new(
                "-R=anchor apple generic and identifier \"com.google.Chrome\" and certificate leaf[subject.OU] = \"EQHXZ8M8AV\"",
            ),
            copied.as_os_str(),
        ],
        120,
        "The Chrome app did not pass Google's code signature verification.",
    )?;
    succeeded(
        env,
        Path::new("/usr/sbin/spctl"),
        &[
            OsStr::new("--assess"),
            OsStr::new("--type"),
            OsStr::new("execute"),
            copied.as_os_str(),
        ],
        90,
        "Chrome did not pass the macOS Gatekeeper assessment.",
    )?;
    if !applications.join(name).exists() {
        std::fs::rename(copied, applications.join(name)).map_err(BridgeError::io)?;
    }
    Ok(())
}

#[cfg(windows)]
fn install_windows(env: &Env) -> Result<(), BridgeError> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let system = PathBuf::from(
        env.non_empty("SystemRoot")
            .ok_or_else(|| failed("Windows SystemRoot is missing."))?,
    )
    .join("System32");
    let stage = tempfile::tempdir().map_err(BridgeError::io)?;
    let msi = stage.path().join("google-chrome.msi");
    download(
        env,
        &system.join("curl.exe"),
        "https://dl.google.com/dl/chrome/install/googlechromestandaloneenterprise64.msi",
        &msi,
        "Chrome could not be downloaded from Google.",
    )?;
    let _installer = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&msi)
        .map_err(BridgeError::io)?;
    let mut signature_env = env.clone();
    signature_env.set("OAH_BRIDGE_CHROME_INSTALLER", &msi);
    succeeded(
        &signature_env,
        &system.join("WindowsPowerShell/v1.0/powershell.exe"),
        &["-NoProfile", "-NonInteractive", "-Command",
            "$s = Get-AuthenticodeSignature -LiteralPath $env:OAH_BRIDGE_CHROME_INSTALLER; if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch '(^|, *)O=Google LLC(,|$)') { exit 1 }"]
            .map(OsStr::new),
        90,
        "The Chrome installer did not pass Google's code signature verification.",
    )?;
    succeeded(
        env,
        &system.join("msiexec.exe"),
        &[
            OsStr::new("/i"),
            msi.as_os_str(),
            OsStr::new("/passive"),
            OsStr::new("/norestart"),
        ],
        240,
        "Windows did not finish installing Chrome.",
    )
}

#[cfg(any(target_os = "macos", windows))]
pub(super) fn download(
    env: &Env,
    curl: &Path,
    url: &str,
    file: &Path,
    failure: &'static str,
) -> Result<(), BridgeError> {
    succeeded(
        env,
        curl,
        &[
            OsStr::new("--disable"),
            OsStr::new("--fail"),
            OsStr::new("--silent"),
            OsStr::new("--show-error"),
            OsStr::new("--proto"),
            OsStr::new("=https"),
            OsStr::new("--location"),
            OsStr::new("--max-redirs"),
            OsStr::new("5"),
            OsStr::new("--proto-redir"),
            OsStr::new("=https"),
            OsStr::new("--max-time"),
            OsStr::new("180"),
            OsStr::new("--max-filesize"),
            OsStr::new("367001600"),
            OsStr::new("--output"),
            file.as_os_str(),
            OsStr::new(url),
        ],
        190,
        failure,
    )
}

#[cfg(any(target_os = "macos", windows))]
fn succeeded(
    env: &Env,
    command: &Path,
    args: &[&OsStr],
    seconds: u64,
    message: &'static str,
) -> Result<(), BridgeError> {
    if run(env, command, args, seconds).is_ok_and(|output| output.status.success()) {
        Ok(())
    } else {
        Err(failed(message))
    }
}

#[cfg(any(target_os = "macos", windows))]
fn run(
    env: &Env,
    command: &Path,
    args: &[&OsStr],
    seconds: u64,
) -> Result<crate::proc::Output, crate::proc::ProcError> {
    crate::proc::run_args(env, command, args, Duration::from_secs(seconds), 32_768)
}

fn failed(message: &'static str) -> BridgeError {
    BridgeError::Refused("OAH_BRIDGE_CHROME_SETUP", message.into())
}

#[cfg(test)]
mod tests {
    use super::{LINUX_CHROME_CANDIDATES, linux_endpoint_file};
    use crate::paths::Env;

    #[test]
    fn linux_endpoint_file_honors_absolute_xdg_config_home_and_falls_back_to_home_config() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let custom_xdg = temp.path().join("xdg-config");

        let base = Env::new(temp.path())
            .unwrap()
            .without("XDG_CONFIG_HOME")
            .with("HOME", &home);
        assert_eq!(
            linux_endpoint_file(&base, &home),
            home.join(".config/google-chrome/DevToolsActivePort")
        );

        let relative = base.clone().with("XDG_CONFIG_HOME", "relative/config");
        assert_eq!(
            linux_endpoint_file(&relative, &home),
            home.join(".config/google-chrome/DevToolsActivePort")
        );

        let absolute = base.with("XDG_CONFIG_HOME", &custom_xdg);
        assert_eq!(
            linux_endpoint_file(&absolute, &home),
            custom_xdg.join("google-chrome/DevToolsActivePort")
        );
    }

    #[test]
    fn linux_installed_candidates_include_opt_google_chrome_after_usr_bin() {
        assert_eq!(
            LINUX_CHROME_CANDIDATES,
            [
                "/usr/bin/google-chrome-stable",
                "/usr/bin/google-chrome",
                "/opt/google/chrome/google-chrome",
            ]
        );
    }
}
