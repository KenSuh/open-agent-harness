use std::path::{Path, PathBuf};

use unicode_general_category::{GeneralCategory, get_general_category};

use crate::design_materials::BuildError;
use crate::intent::python_repr;
use crate::review::identity::portable_component_key;

const PATH_INVALID: &str = "OAH_MATERIALS_OUTPUT_PATH_INVALID";
const EXISTS: &str = "OAH_MATERIALS_OUTPUT_EXISTS";
const UNVERIFIABLE: &str = "OAH_MATERIALS_OUTPUT_UNVERIFIABLE";

pub fn write_new(root: &Path, name: &str, data: &[u8]) -> Result<PathBuf, BuildError> {
    if !root.is_absolute() {
        return Err(invalid(
            "root-unreadable",
            "the repository root cannot be inspected",
        ));
    }
    let root_text = root.to_string_lossy().replace('\\', "/");
    let parts = components(&root_text, name)?;
    let (final_name, parents) = parts.split_last().expect("nonempty path");
    publish(root, parents, final_name, data)
}

fn components<'a>(root: &str, name: &'a str) -> Result<Vec<&'a str>, BuildError> {
    if name.is_empty() || name.contains('\0') {
        return Err(invalid("empty", "give --out a file name"));
    }
    if name.starts_with("//") || name.starts_with("\\\\") {
        return Err(invalid(
            "unc-or-device",
            "UNC and device paths are not output destinations",
        ));
    }
    if name.contains('\\') {
        return Err(invalid("backslash", "use / between folders"));
    }
    let drive = name.as_bytes().get(1) == Some(&b':') && name.as_bytes()[0].is_ascii_alphabetic();
    let anchor = format!("{}/", root.trim_end_matches('/'));
    let relative = if name.starts_with('/') || drive {
        name.strip_prefix(&anchor).ok_or_else(|| {
            if drive {
                invalid(
                    "drive",
                    "a drive path must be absolute and inside this repository",
                )
            } else {
                invalid(
                    "outside-root",
                    "an absolute --out must be inside this repository",
                )
            }
        })?
    } else {
        name
    };
    let parts: Vec<_> = relative.split('/').collect();
    for part in &parts {
        match *part {
            "" | "." => {
                return Err(invalid(
                    "empty-component",
                    "--out has an empty or '.' folder name",
                ));
            }
            ".." => return Err(invalid("traversal", "--out may not use '..'")),
            _ => {}
        }
        if part.chars().any(|ch| {
            ch <= '\u{001f}'
                || ch == '\u{007f}'
                || matches!(
                    get_general_category(ch),
                    GeneralCategory::Format
                        | GeneralCategory::LineSeparator
                        | GeneralCategory::ParagraphSeparator
                )
        }) {
            return Err(invalid(
                "control-character",
                "--out holds control or format characters",
            ));
        }
        if part.contains(':') {
            return Err(invalid(
                "alternate-stream",
                "':' in a file name is a Windows stream or drive",
            ));
        }
        if part.ends_with(['.', ' ']) {
            return Err(invalid(
                "trailing-dot-or-space",
                "a name ending in '.' or ' ' is not portable",
            ));
        }
        let device = portable_component_key(part.split('.').next().expect("component"));
        if matches!(
            device.as_str(),
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
        ) || matches!(
            device.as_bytes(),
            [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
        ) {
            return Err(invalid(
                "reserved-name",
                format!("{} is a reserved Windows device name", python_repr(part)),
            ));
        }
        if part.len() > 223 {
            return Err(invalid("too-long", "a name in --out is too long"));
        }
    }
    if anchor.len() + relative.len() > 960 {
        return Err(invalid("too-long", "the --out path is too long"));
    }
    Ok(parts)
}

fn invalid(reason: &str, detail: impl std::fmt::Display) -> BuildError {
    BuildError::new(PATH_INVALID, format!("{detail} ({reason})"))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn publish(root: &Path, parents: &[&str], name: &str, data: &[u8]) -> Result<PathBuf, BuildError> {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;

    use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
    use rustix::io::Errno;

    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut parent = File::from(fs::open("/", flags, Mode::empty()).map_err(unverifiable)?);
    for component in root.components() {
        if let Component::Normal(component) = component {
            parent = File::from(
                fs::openat(&parent, component, flags, Mode::empty()).map_err(|error| {
                    if matches!(error, Errno::LOOP | Errno::NOTDIR) {
                        invalid("link", "the repository root is reached through a link")
                    } else {
                        unverifiable(error)
                    }
                })?,
            );
        }
    }
    let anchor = parent.try_clone().map_err(unverifiable)?;
    for (index, part) in parents.iter().copied().chain([name]).enumerate() {
        let key = portable_component_key(part);
        for entry in Dir::read_from(&parent).map_err(unverifiable)? {
            let entry = entry.map_err(unverifiable)?;
            let bytes = entry.file_name().to_bytes();
            if bytes != part.as_bytes()
                && portable_component_key(&OsStr::from_bytes(bytes).to_string_lossy()) == key
            {
                return Err(invalid(
                    "case-collision",
                    format!(
                        "{} differs only in case from an existing name",
                        python_repr(part)
                    ),
                ));
            }
        }
        let info = fs::statat(&parent, part, AtFlags::SYMLINK_NOFOLLOW);
        if index == parents.len() {
            match info {
                Err(Errno::NOENT) => break,
                Ok(_) => return Err(exists(part)),
                Err(error) => return Err(unverifiable(error)),
            }
        }
        let info = info.map_err(|error| match error {
            Errno::NOENT => invalid(
                "missing-parent",
                format!(
                    "folder {} does not exist; create it first",
                    python_repr(part)
                ),
            ),
            _ => unverifiable(error),
        })?;
        match FileType::from_raw_mode(info.st_mode) {
            FileType::Symlink => {
                return Err(invalid(
                    "link",
                    format!("folder {} is a link", python_repr(part)),
                ));
            }
            FileType::Directory => {}
            _ => {
                return Err(invalid(
                    "not-directory",
                    format!("{} is not a folder", python_repr(part)),
                ));
            }
        }
        let child =
            File::from(fs::openat(&parent, part, flags, Mode::empty()).map_err(unverifiable)?);
        let pinned = fs::fstat(&child).map_err(unverifiable)?;
        if (info.st_dev, info.st_ino) != (pinned.st_dev, pinned.st_ino) {
            return Err(unverifiable(
                "the output folder changed while it was opened",
            ));
        }
        parent = child;
    }

    #[cfg(target_os = "linux")]
    let mut staged = File::from(
        fs::openat(
            &parent,
            ".",
            OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o644),
        )
        .map_err(unverifiable)?,
    );
    #[cfg(target_os = "macos")]
    let mut staged = {
        contained_directory_path(&parent, &anchor)?;
        anonymous_macos_file(&parent)?
    };
    fs::fchmod(&staged, Mode::from_raw_mode(0o644)).map_err(unverifiable)?;
    staged
        .write_all(data)
        .and_then(|()| staged.sync_all())
        .map_err(unverifiable)?;

    contained_directory_path(&parent, &anchor)?;
    #[cfg(target_os = "macos")]
    let result = fs::fclonefileat(&staged, &parent, name, fs::CloneFlags::empty());
    #[cfg(target_os = "linux")]
    let result = {
        use std::os::fd::AsRawFd;
        let direct = fs::linkat(&staged, "", &parent, name, AtFlags::EMPTY_PATH);
        match direct {
            Err(Errno::PERM | Errno::INVAL | Errno::NOENT) => fs::linkat(
                fs::CWD,
                format!("/proc/self/fd/{}", staged.as_raw_fd()),
                &parent,
                name,
                AtFlags::SYMLINK_FOLLOW,
            ),
            result => result,
        }
    };
    result.map_err(|error| {
        if error == Errno::EXIST {
            exists(name)
        } else {
            unverifiable(error)
        }
    })?;
    parent.sync_all().map_err(unverifiable)?;
    Ok(contained_directory_path(&parent, &anchor)?.join(name))
}

#[cfg(target_os = "macos")]
fn anonymous_macos_file(parent: &std::fs::File) -> Result<std::fs::File, BuildError> {
    use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};

    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(unverifiable)?;
    let name = format!(".oah-materials.{:032x}.tmp", u128::from_ne_bytes(nonce));
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = std::fs::File::from(
        fs::openat(parent, &name, flags, Mode::RUSR | Mode::WUSR).map_err(unverifiable)?,
    );
    let opened = fs::fstat(&file).map_err(unverifiable)?;
    let entry = fs::statat(parent, &name, AtFlags::SYMLINK_NOFOLLOW).map_err(unverifiable)?;
    if (entry.st_dev, entry.st_ino) != (opened.st_dev, opened.st_ino) {
        return Err(unverifiable("the staging file changed during creation"));
    }
    fs::unlinkat(parent, &name, AtFlags::empty()).map_err(unverifiable)?;
    let staged = fs::fstat(&file).map_err(unverifiable)?;
    if staged.st_nlink != 0
        || FileType::from_raw_mode(staged.st_mode) != FileType::RegularFile
        || staged.st_dev != fs::fstat(parent).map_err(unverifiable)?.st_dev
    {
        return Err(unverifiable(
            "the staging file is not anonymous on the destination volume",
        ));
    }
    Ok(file)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn contained_directory_path(
    parent: &std::fs::File,
    anchor: &std::fs::File,
) -> Result<PathBuf, BuildError> {
    let anchor_path = directory_path(anchor)?;
    let parent_path = directory_path(parent)?;
    let relative = parent_path
        .strip_prefix(&anchor_path)
        .map_err(|_| unverifiable("the pinned parent moved outside the repository"))?;
    let relative = if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    };
    verify_directory_entry(anchor, relative, parent)?;
    Ok(parent_path)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn directory_path(file: &std::fs::File) -> Result<PathBuf, BuildError> {
    let path = resolved_directory_path(file).map_err(unverifiable)?;
    verify_directory_entry(rustix::fs::CWD, &path, file)?;
    Ok(path)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn verify_directory_entry(
    dir: impl std::os::fd::AsFd,
    path: &Path,
    file: &std::fs::File,
) -> Result<(), BuildError> {
    use rustix::fs::{self, AtFlags};

    let named = fs::statat(dir, path, AtFlags::SYMLINK_NOFOLLOW).map_err(unverifiable)?;
    let held = fs::fstat(file).map_err(unverifiable)?;
    if (named.st_dev, named.st_ino) != (held.st_dev, held.st_ino) {
        return Err(unverifiable(
            "the resolved directory no longer names the pinned directory",
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn resolved_directory_path(file: &std::fs::File) -> std::io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let path = rustix::fs::getpath(file)?;
    Ok(Path::new(std::ffi::OsStr::from_bytes(path.to_bytes())).to_owned())
}

#[cfg(target_os = "linux")]
fn resolved_directory_path(file: &std::fs::File) -> std::io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(windows)]
fn publish(root: &Path, parents: &[&str], name: &str, data: &[u8]) -> Result<PathBuf, BuildError> {
    use crate::fsx::skill_publish::{BoundFolder, PublishError};
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;

    let missing = |stage| {
        invalid(
            "missing-parent",
            format!(
                "an output parent does not exist (stage={stage}, winerror={ERROR_FILE_NOT_FOUND})"
            ),
        )
    };

    let (Some(ancestor), Some(leaf)) = (
        root.parent(),
        root.file_name().and_then(|leaf| leaf.to_str()),
    ) else {
        return Err(unverifiable("the repository root cannot be pinned"));
    };
    let path_error = |error| match error {
        PublishError::UnsafePath => {
            invalid("unsafe-parent", "the destination folder cannot be used")
        }
        _ => unverifiable(error),
    };
    let mut parent = BoundFolder::open(ancestor, leaf).map_err(path_error)?;
    if !parent.pinned_existing_folder() {
        return Err(missing("root-open"));
    }
    let mut destination = root.to_owned();
    for part in parents {
        parent = parent.subfolder(part).map_err(path_error)?;
        if !parent.pinned_existing_folder() {
            return Err(missing("parent-open"));
        }
        destination.push(part);
    }
    parent
        .publish_new(name, data)
        .map_err(|error| match error {
            PublishError::Occupied => exists(name),
            _ => path_error(error),
        })?;
    Ok(destination.join(name))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn publish(_: &Path, _: &[&str], _: &str, _: &[u8]) -> Result<PathBuf, BuildError> {
    Err(unverifiable(
        "this platform has no supported exclusive output operation",
    ))
}

fn exists(name: &str) -> BuildError {
    BuildError::new(
        EXISTS,
        format!("{name} already exists; choose a new file name (final-exists)"),
    )
}

fn unverifiable(detail: impl std::fmt::Display) -> BuildError {
    BuildError::new(
        UNVERIFIABLE,
        format!("cannot publish --out safely: {detail}"),
    )
}

#[cfg(test)]
mod tests {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn pinned_output_paths_reject_rebound_names_and_outside_parents() {
        use super::{contained_directory_path, verify_directory_entry};
        use std::fs::{self, File};
        use std::os::unix::fs::symlink;
        use std::path::Path;

        let temp = tempfile::tempdir().unwrap();
        let root_path = temp.path().canonicalize().unwrap().join("root");
        let parent_path = root_path.join("out");
        fs::create_dir_all(&parent_path).unwrap();
        let anchor = File::open(&root_path).unwrap();
        let parent = File::open(&parent_path).unwrap();
        assert_eq!(
            contained_directory_path(&parent, &anchor).unwrap(),
            parent_path
        );
        assert_eq!(
            contained_directory_path(&anchor, &anchor).unwrap(),
            root_path
        );

        let moved = root_path.with_file_name("moved-out");
        fs::rename(&parent_path, &moved).unwrap();
        fs::create_dir(&parent_path).unwrap();
        assert!(verify_directory_entry(&anchor, Path::new("out"), &parent).is_err());
        fs::remove_dir(&parent_path).unwrap();
        symlink(&moved, &parent_path).unwrap();
        assert!(verify_directory_entry(rustix::fs::CWD, &parent_path, &parent).is_err());
        assert!(contained_directory_path(&parent, &anchor).is_err());

        let moved_root = root_path.with_file_name("moved-root");
        fs::rename(&root_path, &moved_root).unwrap();
        fs::create_dir(&root_path).unwrap();
        assert!(verify_directory_entry(rustix::fs::CWD, &root_path, &anchor).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn missing_nested_output_parents_report_the_released_windows_error() {
        use super::write_new;
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let out = root.join("out");
        fs::create_dir(&out).unwrap();
        for name in ["absent/nested/notes.md", "out/absent/nested/notes.md"] {
            let error = write_new(&root, name, b"notes").unwrap_err();
            assert_eq!(
                error.to_string(),
                "OAH_MATERIALS_OUTPUT_PATH_INVALID: an output parent does not exist \
                 (stage=parent-open, winerror=2) (missing-parent)"
            );
        }
        assert!(!root.join("absent").exists());
        assert_eq!(fs::read_dir(out).unwrap().count(), 0);
    }
}
