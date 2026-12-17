use crate::fsx::{file_identity, open_regular};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) const MISSING_IDENTITY: &str = "compat-python-identity";

#[derive(PartialEq, Eq)]
pub(super) enum Identity {
    Same,
    Different,
    Unverifiable,
}

pub(super) fn compare(configured: &str, registered: Option<&str>) -> Identity {
    if registered == Some(configured) {
        return Identity::Same;
    }
    let configured = Path::new(configured);
    let Some(registered) = registered.map(Path::new) else {
        return Identity::Unverifiable;
    };
    let Some((configured_file, registered_file)) = image(configured).zip(image(registered)) else {
        return Identity::Unverifiable;
    };
    let (configured_binary, configured_handle) = configured_file;
    let (registered_binary, registered_handle) = registered_file;
    let Some((configured_id, registered_id)) = file_identity(&configured_handle)
        .ok()
        .zip(file_identity(&registered_handle).ok())
    else {
        return Identity::Unverifiable;
    };
    let known_console = homebrew_console(configured, &configured_binary);
    if configured_id == registered_id
        && configured_binary == registered_binary
        && known_console
        && homebrew_console(registered, &registered_binary)
    {
        return Identity::Same;
    }
    if configured_id != registered_id
        && (known_console || (!python_name(registered) && !python_name(&registered_binary)))
    {
        return Identity::Different;
    }
    Identity::Unverifiable
}

fn python_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_none_or(|name| {
            let name = name.to_ascii_lowercase();
            name.starts_with("python")
                || name.starts_with("pypy")
                || matches!(name.as_str(), "py" | "py.exe")
        })
}

fn image(path: &Path) -> Option<(PathBuf, File)> {
    if !path.is_absolute() {
        return None;
    }
    let binary = image_path(path)?;
    let (mut file, metadata) = open_regular(&binary).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    #[cfg(not(unix))]
    let _ = metadata;
    let mut header = [0; 4];
    file.read_exact(&mut header).ok()?;
    let native = if cfg!(windows) {
        header.starts_with(b"MZ")
    } else if cfg!(target_os = "macos") {
        matches!(
            u32::from_be_bytes(header),
            0xfeedface
                | 0xfeedfacf
                | 0xcefaedfe
                | 0xcffaedfe
                | 0xcafebabe
                | 0xcafebabf
                | 0xbebafeca
                | 0xbfbafeca
        )
    } else {
        header == *b"\x7fELF"
    };
    native.then_some((binary, file))
}

#[cfg(not(windows))]
fn image_path(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok()
}

#[cfg(windows)]
fn image_path(path: &Path) -> Option<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    let drive = match prefix.kind() {
        Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => drive,
        _ => return None,
    };
    let root = [u16::from(drive), b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a NUL-terminated DOS drive root.
    if unsafe { GetDriveTypeW(root.as_ptr()) } != 3 {
        return None;
    }
    let mut current = PathBuf::from(prefix.as_os_str());
    current.push(r"\");
    for component in path.components().skip(2) {
        let Component::Normal(name) = component else {
            return None;
        };
        if name.to_str()?.contains(':') {
            return None;
        }
        current.push(name);
        if fs::symlink_metadata(&current).ok()?.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    Some(current)
}

fn homebrew_console(invocation: &Path, binary: &Path) -> bool {
    cfg!(target_os = "macos") && homebrew_placement(invocation, binary).is_some()
}

fn homebrew_placement(invocation: &Path, binary: &Path) -> Option<()> {
    let framework_bin = binary.parent()?;
    let version = framework_bin.parent()?.file_name()?.to_str()?;
    let minor = version.strip_prefix("3.")?;
    let console = format!("python{version}");
    let formula = format!("python@{version}");
    let keg = binary.ancestors().nth(6)?;
    let cellar = keg.parent()?.parent()?;
    let prefix = cellar.parent()?;
    let keg_bin = keg.join("bin");
    if !matches!(prefix.to_str()?, "/opt/homebrew" | "/usr/local")
        || minor.is_empty()
        || !minor.bytes().all(|byte| byte.is_ascii_digit())
        || binary
            != keg.join(format!(
                "Frameworks/Python.framework/Versions/{version}/bin/{console}"
            ))
        || !keg.parent()?.ends_with(Path::new("Cellar").join(&formula))
        || !fs::symlink_metadata(keg.join("INSTALL_RECEIPT.json"))
            .ok()?
            .is_file()
        || fs::canonicalize(prefix.join("opt").join(&formula)).ok()? != keg
        || !["python", "python3", console.as_str()].contains(&invocation.file_name()?.to_str()?)
    {
        return None;
    }
    let invocation_dir = invocation.parent()?;
    let directory = fs::canonicalize(invocation_dir).ok()?;
    let from_prefix_bin = directory == prefix.join("bin")
        && invocation_dir
            .join(fs::read_link(invocation).ok()?)
            .parent()?
            .canonicalize()
            .ok()?
            == keg_bin;
    if directory != keg_bin && directory != framework_bin && !from_prefix_bin {
        return None;
    }
    // CPython can choose a virtual environment before it resolves the executable link.
    for dir in [invocation_dir, &keg_bin, framework_bin] {
        for base in [dir, dir.parent()?] {
            if !fs::symlink_metadata(base.join("pyvenv.cfg"))
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                return None;
            }
        }
    }
    Some(())
}
