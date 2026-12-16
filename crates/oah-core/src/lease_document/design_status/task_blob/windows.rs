use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Component, Path, PathBuf, Prefix};

use winapi_util::file::{information, typ};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_TRAVERSE, FileBasicInfo, GetDriveTypeW, GetFileInformationByHandleEx,
};

use super::{Operands, PublishError, ReadError, bounded_root, storage_error};
use crate::fsx::windows_handle;
use crate::lease_document::DOCUMENT_LIMIT;
use crate::paths::{Env, Project, ProjectKind, git_worktree_paths};
use crate::review::identity::portable_paths;

mod names;

type Result<T> = std::result::Result<T, PublishError>;
const DRIVE_FIXED: u32 = 3;
const FILE_SUPPORTS_OPEN_BY_FILE_ID: u32 = 0x0100_0000;
const DIRECTORY_ACCESS: u32 = FILE_GENERIC_READ | FILE_TRAVERSE;
const DIRECTORY_SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
const UNSUPPORTED_ATTRIBUTES: u32 = FILE_ATTRIBUTE_DEVICE
    | FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

pub(super) struct WindowsDesignBlobRoot {
    drive: PathBuf,
    volume: Pin,
    ancestors: Vec<(String, Pin)>,
    project_path: PathBuf,
}

impl WindowsDesignBlobRoot {
    pub(super) fn open(
        env: &Env,
        project: &Project,
        operands: &Operands<'_>,
    ) -> std::result::Result<Option<Self>, ReadError> {
        let ProjectKind::Git { common_dir } = &project.kind else {
            return Err(storage_error(PublishError::UnsafePath));
        };
        let mut parts = project.root.components();
        let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) =
            (parts.next(), parts.next())
        else {
            return Ok(None);
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return Ok(None);
        };
        let drive_name = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
        // SAFETY: drive_name is a NUL-terminated drive root.
        if unsafe { GetDriveTypeW(drive_name.as_ptr()) } != DRIVE_FIXED {
            return Ok(None);
        }
        let mut drive = PathBuf::from(prefix.as_os_str());
        drive.push(r"\");
        let file = open_drive(&drive).map_err(storage_error)?;
        if windows_handle::fixed_ntfs_volume(&file, true, FILE_SUPPORTS_OPEN_BY_FILE_ID).is_none() {
            return Ok(None);
        }
        check_root_bound(&project.root, operands)?;
        let volume = Pin::new(file, true).map_err(storage_error)?;
        let mut ancestors: Vec<(String, Pin)> = Vec::new();
        for part in parts {
            let Component::Normal(name) = part else {
                return Err(storage_error(PublishError::UnsafePath));
            };
            let name = name
                .to_str()
                .ok_or_else(|| storage_error(PublishError::UnsafePath))?;
            let parent = ancestors.last().map_or(&volume, |(_, pin)| pin);
            ancestors.push((
                name.to_owned(),
                parent.open_child(name, true).map_err(storage_error)?,
            ));
        }
        let selected = Self {
            drive,
            volume,
            ancestors,
            project_path: project.root.clone(),
        };
        let git_selection_is_still_held = git_worktree_paths(env).is_ok_and(|current| {
            current.is_some_and(|(root, common)| root == project.root && &common == common_dir)
        });
        if !git_selection_is_still_held {
            return Err(storage_error(PublishError::Changed));
        }
        selected.check().map_err(storage_error)?;
        Ok(Some(selected))
    }

    pub(super) fn project(&self) -> &Pin {
        self.ancestors.last().map_or(&self.volume, |(_, pin)| pin)
    }

    pub(super) fn check(&self) -> Result<()> {
        let named = Pin::new(open_drive(&self.drive)?, true)?;
        let volume_root =
            |file| windows_handle::fixed_ntfs_volume(file, true, FILE_SUPPORTS_OPEN_BY_FILE_ID);
        let volume = volume_root(&self.volume.file);
        if volume.is_none()
            || volume != volume_root(&named.file)
            || !self.volume.stamp.same_directory(&named.stamp)
        {
            return Err(PublishError::Changed);
        }
        let mut parent = &self.volume;
        for (name, child) in &self.ancestors {
            child.check_named(parent, name)?;
            parent = child;
        }
        Ok(())
    }

    pub(super) fn check_config(&self) -> std::result::Result<(), ReadError> {
        let config = self.read_config().map_err(storage_error)?;
        crate::wiki::validate_design_read_config(&self.project_path, config)
            .map_err(|error| (error.exit_code(), error.to_string()))
    }

    fn read_config(&self) -> Result<Vec<u8>> {
        fn optional<T>(result: Result<T>) -> Result<Option<T>> {
            match result {
                Ok(value) => Ok(Some(value)),
                Err(PublishError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        }

        let Some(folder) = optional(self.project().folder(".oah"))? else {
            return Ok(Vec::new());
        };
        let Some(config) = optional(folder.held.read_checked("config.toml", DOCUMENT_LIMIT))?
        else {
            return Ok(Vec::new());
        };
        config.check()?;
        folder.check()?;
        self.check()?;
        Ok(config.bytes)
    }
}

fn check_root_bound(path: &Path, operands: &Operands<'_>) -> std::result::Result<(), ReadError> {
    if bounded_root(path) {
        return Ok(());
    }
    operands.as_ref().map_err(Clone::clone)?;
    Err(storage_error(PublishError::UnsafePath))
}

fn open_drive(drive: &Path) -> Result<File> {
    Ok(File::options()
        .access_mode(DIRECTORY_ACCESS)
        .share_mode(DIRECTORY_SHARE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(drive)?)
}

pub(super) struct Pin {
    file: File,
    stamp: Stamp,
}

impl Pin {
    fn new(file: File, directory: bool) -> Result<Self> {
        let stamp = Stamp::read(&file, directory)?;
        Ok(Self { file, stamp })
    }

    fn open_child(&self, name: &str, directory: bool) -> Result<Self> {
        if name.contains('/') || portable_paths(&[name.to_owned()]).is_err() {
            return Err(PublishError::UnsafePath);
        }
        let index = names::exact_index(&self.file, name)?;
        let (access, share) = if directory {
            (DIRECTORY_ACCESS, DIRECTORY_SHARE)
        } else {
            // Deny both writers and delete opens for the entire evidence read.
            (FILE_GENERIC_READ, FILE_SHARE_READ)
        };
        let file = windows_handle::open_child(&self.file, OsStr::new(name), access, share)
            .map_err(|_| PublishError::Changed)?;
        let pin = Self::new(file, directory)?;
        if pin.stamp.index != index || pin.stamp.volume != self.stamp.volume {
            return Err(PublishError::Changed);
        }
        Ok(pin)
    }

    fn check_named(&self, parent: &Self, name: &str) -> Result<()> {
        let directory = self.stamp.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        let held = Stamp::read(&self.file, directory)?;
        let named = parent.open_child(name, directory)?;
        let same = |stamp| {
            if directory {
                self.stamp.same_directory(stamp)
            } else {
                &self.stamp == stamp
            }
        };
        if !same(&held) || !same(&named.stamp) {
            return Err(PublishError::Changed);
        }
        Ok(())
    }

    pub(super) fn folder<'a>(&'a self, name: &'a str) -> Result<Named<'a>> {
        Ok(Named {
            parent: self,
            name,
            held: self.open_child(name, true)?,
        })
    }

    pub(super) fn read_checked<'a>(
        &'a self,
        name: &'a str,
        limit: usize,
    ) -> Result<CheckedRead<'a>> {
        let held = self.open_child(name, false)?;
        let size = usize::try_from(held.stamp.size).map_err(|_| PublishError::UnsafePath)?;
        if size > limit {
            return Err(PublishError::UnsafePath);
        }
        let mut bytes = Vec::new();
        (&held.file).take(size as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() != size {
            return Err(PublishError::Changed);
        }
        Ok(CheckedRead {
            entry: Named {
                parent: self,
                name,
                held,
            },
            bytes,
        })
    }
}

pub(super) struct Named<'a> {
    parent: &'a Pin,
    name: &'a str,
    pub(super) held: Pin,
}

impl Named<'_> {
    pub(super) fn check(&self) -> Result<()> {
        self.held.check_named(self.parent, self.name)
    }
}

pub(super) struct CheckedRead<'a> {
    entry: Named<'a>,
    pub(super) bytes: Vec<u8>,
}

impl CheckedRead<'_> {
    pub(super) fn check(&self) -> Result<()> {
        self.entry.check()
    }
}

#[derive(PartialEq, Eq)]
struct Stamp {
    volume: u64,
    index: u64,
    attributes: u32,
    links: u64,
    size: u64,
    created: i64,
    written: i64,
    changed: i64,
}

impl Stamp {
    fn same_directory(&self, other: &Self) -> bool {
        self.volume == other.volume && self.index == other.index && self.created == other.created
    }

    fn read(file: &File, directory: bool) -> Result<Self> {
        if !typ(file)?.is_disk() {
            return Err(PublishError::UnsafePath);
        }
        let info = information(file)?;
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: file is live and the output and size match FileBasicInfo.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error().into());
        }
        if info.file_index() == 0
            || basic.CreationTime == 0
            || basic.ChangeTime == 0
            || info.file_attributes() != u64::from(basic.FileAttributes)
            || basic.FileAttributes & UNSUPPORTED_ATTRIBUTES != 0
            || (basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
            || (!directory && info.number_of_links() != 1)
        {
            return Err(PublishError::UnsafePath);
        }
        Ok(Self {
            volume: info.volume_serial_number(),
            index: info.file_index(),
            attributes: basic.FileAttributes,
            links: info.number_of_links(),
            size: info.file_size(),
            created: basic.CreationTime,
            written: basic.LastWriteTime,
            changed: basic.ChangeTime,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lease_document::design_status::task_blob::validate_operands;
    use num_bigint::BigInt;

    #[test]
    fn design_blob_root_counts_the_drive_once_and_refuses_after_operands() {
        let at_limit = PathBuf::from(format!(r"C:\{}z", "a\\".repeat(62)));
        let over_limit = at_limit.join("z");
        let digest = "a".repeat(64);
        let valid = validate_operands("task", Some(&digest), &digest, &BigInt::ZERO, None);
        assert!(check_root_bound(&at_limit, &valid).is_ok());
        assert_eq!(
            check_root_bound(&over_limit, &valid),
            Err((1, "OAH_DESIGN_REFERENCE_UNAVAILABLE: the native design read cannot be verified; check the selected root and its permissions, then retry".into()))
        );

        let negative = BigInt::from(-1);
        for (task, manifest, blob, message) in [
            (
                "bad/task",
                None,
                "invalid",
                "OAH_TASK_INVALID: 'bad/task': use letters, digits, '.', '_' or '-' (max 64)",
            ),
            (
                "task",
                None,
                "invalid",
                "OAH_DESIGN_REFERENCE_UNAVAILABLE: --blob needs --evidence-plan",
            ),
            (
                "task",
                Some(digest.as_str()),
                "invalid",
                "OAH_DESIGN_REFERENCE_UNAVAILABLE: the evidence plan and blob are lowercase sha256 hex names",
            ),
            (
                "task",
                Some(digest.as_str()),
                digest.as_str(),
                "OAH_DESIGN_REFERENCE_UNAVAILABLE: the chunk length must be 1 to 32768 bytes and the offset not negative",
            ),
        ] {
            let invalid = validate_operands(task, manifest, blob, &negative, None);
            assert_eq!(
                check_root_bound(&over_limit, &invalid),
                Err((1, message.into()))
            );
        }
    }

    #[test]
    fn design_volume_root_does_not_accept_a_subfolder() {
        let folder = tempfile::tempdir().unwrap();
        let handle = open_drive(folder.path()).unwrap();
        assert!(windows_handle::fixed_ntfs(&handle, false));
        assert!(
            windows_handle::fixed_ntfs_volume(&handle, true, FILE_SUPPORTS_OPEN_BY_FILE_ID)
                .is_none()
        );
    }
}
