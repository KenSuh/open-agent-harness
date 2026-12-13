use super::{BridgeError, chrome};
use crate::paths::Env;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) fn supports_node(env: &Env, path: &Path) -> bool {
    let Ok(mut child) = Env::new(env.cwd()) else {
        return false;
    };
    for key in ["SystemRoot", "WINDIR"] {
        if let Some(value) = env.var(key) {
            child.set(key, value);
        }
    }
    crate::proc::run_args(&child, path, &["--version"], Duration::from_secs(3), 1024)
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|version| {
            version
                .trim()
                .strip_prefix('v')?
                .split('.')
                .next()?
                .parse::<u32>()
                .ok()
        })
        .is_some_and(|major| major >= 22)
}

pub(super) fn node(env: &Env) -> Result<PathBuf, BridgeError> {
    if let Some(path) = chrome::host_node(env) {
        return Ok(path);
    }
    managed::installed_node(env)?.ok_or_else(|| {
        BridgeError::invalid(
            "The private Node.js runtime is unavailable. Turn on the bridge again to prepare it.",
        )
    })
}

#[cfg(not(any(target_os = "macos", windows)))]
mod managed {
    use super::*;

    pub(super) fn installed_node(_: &Env) -> Result<Option<PathBuf>, BridgeError> {
        Ok(None)
    }
    pub(super) fn install_node(_: &Env) -> Result<(), BridgeError> {
        Err(BridgeError::invalid(
            "Install Node.js 22 or newer and make node available on PATH.",
        ))
    }
    pub(super) fn install_adapter(_: &Env) -> Result<PathBuf, BridgeError> {
        Err(BridgeError::invalid(
            "Choose your installed Bridge on Gemini checkout.",
        ))
    }
}

#[cfg(any(target_os = "macos", windows))]
mod managed {
    use super::*;
    use crate::bridge::browser;
    use crate::fsx;
    use std::{fs, io::Read};

    const VERSION: &str = "24.24.0";
    const ADAPTER_URL: &str = "https://raw.githubusercontent.com/xodn-sell/bridge-on-gemini/8ecf68f2979ca20fdef6c22729e81d5fd9f87013/src/chrome-autoconnect.mjs";
    const ADAPTER_LICENSE: &str = "https://raw.githubusercontent.com/xodn-sell/bridge-on-gemini/8ecf68f2979ca20fdef6c22729e81d5fd9f87013/LICENSE";
    const LICENSE_HASH: &str = "8f41af337304f2778779695efdb1178a073f31f8806f5a36591e04a75b4f0525";
    const RUNTIME_LIMIT: u64 = 160 * 1024 * 1024;
    #[cfg(target_os = "macos")]
    const NODE_NAME: &str = "node";
    #[cfg(windows)]
    const NODE_NAME: &str = "node.exe";

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    const ARCHIVE: (&str, &str, &str) = (
        "node-v24.24.0-darwin-arm64",
        "a729e07b7a04780eaf657544ab0a6d6c25a64a06f835cbc4caf50d9fe4126e14",
        "83f766c7d54f39f0f8f99bf6ae4364c1db505399c2fb270155d3d975d2789c37",
    );
    #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
    const ARCHIVE: (&str, &str, &str) = (
        "node-v24.24.0-darwin-x64",
        "584e8ea7a28ae61bd74d550c23883026b6febf7c0def35588a0ff62128875272",
        "2e7ddcf69ddc3c213d7bf1e9d01cfa979e8b2d55473968f74c3f2f8d7de987b1",
    );
    #[cfg(target_os = "macos")]
    const NODE_HASH: &str = ARCHIVE.2;
    #[cfg(windows)]
    const NODE_HASH: &str = "48d1892809ac34d21aed7b21b3fbf6d6a4273b34a6637215e02f2d8fcefcb38e";

    fn cache(env: &Env) -> Result<PathBuf, BridgeError> {
        Ok(crate::paths::oah_home(env)?.join("gemini-dependencies"))
    }

    fn node_path(env: &Env) -> Result<PathBuf, BridgeError> {
        Ok(cache(env)?.join(format!("node-{VERSION}")).join(NODE_NAME))
    }

    fn checked_bytes(path: &Path, sha: &str, limit: u64) -> Result<Vec<u8>, BridgeError> {
        let (file, metadata) = fsx::open_regular(path)
            .map_err(|_| BridgeError::state("A Gemini Bridge dependency could not be read."))?;
        let invalid =
            || BridgeError::state("A Gemini Bridge dependency did not match its checksum.");
        if metadata.len() > limit {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(BridgeError::io)?;
        if bytes.len() as u64 > limit || fsx::Fingerprint::of(&bytes).to_hex() != sha {
            return Err(invalid());
        }
        Ok(bytes)
    }

    fn download(env: &Env, url: &str, file: &Path) -> Result<(), BridgeError> {
        #[cfg(target_os = "macos")]
        let curl = PathBuf::from("/usr/bin/curl");
        #[cfg(windows)]
        let curl = {
            let root = env
                .non_empty("SystemRoot")
                .ok_or_else(|| BridgeError::state("Windows SystemRoot is missing."))?;
            PathBuf::from(root).join("System32").join("curl.exe")
        };
        browser::download(
            env,
            &curl,
            url,
            file,
            "A Gemini Bridge dependency could not be downloaded. Check the connection and try again.",
        )
    }

    pub(super) fn install_adapter(env: &Env) -> Result<PathBuf, BridgeError> {
        let checkout = cache(env)?.join("bridge-8ecf68f2979c");
        if let Ok(compatible) = chrome::compatible_checkout(&checkout) {
            return Ok(compatible);
        }
        let stage = tempfile::tempdir().map_err(BridgeError::io)?;
        let module = stage.path().join("adapter.mjs");
        let license = stage.path().join("LICENSE");
        download(env, ADAPTER_LICENSE, &license)?;
        download(env, ADAPTER_URL, &module)?;
        let license = checked_bytes(&license, LICENSE_HASH, 65_536)?;
        let module = checked_bytes(&module, chrome::SHA, 65_536)?;
        fs::create_dir_all(checkout.join("src")).map_err(BridgeError::io)?;
        fsx::write_atomic(&checkout.join("LICENSE"), &license)?;
        fsx::write_atomic(&checkout.join(chrome::MODULE), &module)?;
        chrome::compatible_checkout(&checkout)
    }

    pub(super) fn installed_node(env: &Env) -> Result<Option<PathBuf>, BridgeError> {
        let path = node_path(env)?;
        Ok(checked_bytes(&path, NODE_HASH, RUNTIME_LIMIT)
            .is_ok()
            .then_some(path))
    }

    pub(super) fn install_node(env: &Env) -> Result<(), BridgeError> {
        let path = node_path(env)?;
        let parent = path
            .parent()
            .ok_or_else(|| BridgeError::state("Cannot locate the Node.js runtime folder."))?;
        fs::create_dir_all(parent).map_err(BridgeError::io)?;
        let stage = tempfile::tempdir_in(parent).map_err(BridgeError::io)?;
        let binary = download_node(env, stage.path())?;
        let bytes = checked_bytes(&binary, NODE_HASH, RUNTIME_LIMIT)?;
        fsx::publish_executable(&path, &bytes, |candidate| {
            if supports_node(env, candidate) {
                Ok(())
            } else {
                Err(BridgeError::state(
                    "The downloaded Node.js runtime could not start.",
                ))
            }
        })??;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn download_node(env: &Env, folder: &Path) -> Result<PathBuf, BridgeError> {
        let (name, archive_hash, _) = ARCHIVE;
        let archive = folder.join("node.tar.gz");
        let url = format!("https://nodejs.org/dist/v{VERSION}/{name}.tar.gz");
        download(env, &url, &archive)?;
        checked_bytes(&archive, archive_hash, RUNTIME_LIMIT)?;
        let member = format!("{name}/bin/node");
        let args = [
            "-xzf".as_ref(),
            archive.as_os_str(),
            "-C".as_ref(),
            folder.as_os_str(),
            member.as_ref(),
        ];
        let result = crate::proc::run_args(
            env,
            Path::new("/usr/bin/tar"),
            &args,
            Duration::from_secs(45),
            2048,
        );
        if !result.is_ok_and(|output| output.status.success()) {
            return Err(BridgeError::state(
                "The Node.js runtime could not be extracted.",
            ));
        }
        Ok(folder.join(member))
    }

    #[cfg(windows)]
    fn download_node(env: &Env, folder: &Path) -> Result<PathBuf, BridgeError> {
        let node = folder.join(NODE_NAME);
        download(
            env,
            "https://nodejs.org/dist/v24.24.0/win-x64/node.exe",
            &node,
        )?;
        Ok(node)
    }
}

pub(super) fn ensure_node(env: &Env) -> Result<(), BridgeError> {
    if chrome::host_node(env).is_some() || managed::installed_node(env)?.is_some() {
        return Ok(());
    }
    managed::install_node(env)
}

pub(super) fn install_adapter(env: &Env) -> Result<PathBuf, BridgeError> {
    managed::install_adapter(env)
}
