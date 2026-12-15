use super::super::windows_rules::{MAX_WIDE_UNITS, windows_drive_root_units};
use super::super::{io_error, refuse};
use super::handle::{folder_id, require_fixed_drive};
use super::{
    Descriptor, FsxError, Location, Private, User, acl, final_path_by_handle, open_folder,
    verified_dir,
};
use crate::fsx::validation::rules::{ALLOW_ACE_TYPE, Who};
use crate::fsx::windows_handle::{self, ChildOpenError};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GENERIC_ALL, GENERIC_EXECUTE, GENERIC_READ, STATUS_NO_SUCH_FILE,
    STATUS_OBJECT_NAME_NOT_FOUND,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_SUBDIRECTORY, FILE_ATTRIBUTE_DIRECTORY, FILE_DELETE_CHILD,
    FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_TRAVERSE, READ_CONTROL, SYNCHRONIZE, WRITE_DAC, WRITE_OWNER,
};

pub(in crate::fsx) fn selected_base(path: Option<&OsStr>) -> Result<PathBuf, FsxError> {
    if let Some(path) = path {
        return Ok(PathBuf::from(path));
    }
    super::ffi::local_app_data()
        .map(|local| local.join("oah").join("scratch"))
        .map_err(|err| refuse(Path::new(r"%LOCALAPPDATA%\oah\scratch"), err.detail()))
}

pub(in crate::fsx) fn check(path: &Path) -> Result<PathBuf, FsxError> {
    open_base(path, false).map(|base| dos_path(&base.path))
}

pub(crate) struct ScratchDirectory(Private);

impl ScratchDirectory {
    pub(crate) fn create(selected: Option<&OsStr>) -> Result<Self, FsxError> {
        let base = open_base(&selected_base(selected)?, selected.is_none())?;
        Ok(Self(Private::create_named(base, "oah-project-tools")?))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0.path
    }
}

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        let private = &self.0;
        let Some(folder) = &private.folder else {
            return;
        };
        if !verified_dir(folder, &private.path, private.dir_id, &private.base.user) {
            return;
        }
        // The process tree has stopped and the held directory cannot be replaced.
        if let Ok(entries) = fs::read_dir(&private.path) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Ok(meta) = fs::symlink_metadata(&path) {
                    if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
                        let _ = fs::remove_dir_all(path);
                    } else {
                        let _ = fs::remove_file(path);
                    }
                }
            }
        }
    }
}

fn open_base(path: &Path, create_default: bool) -> Result<Location, FsxError> {
    let (mut checked, names) = disk_path(path)?;
    require_fixed_drive(&checked)?;
    let user = User::current().map_err(|err| io_error(path, "cannot read this user", err))?;
    let (mut handle, root_id) = open_folder(&checked, READ_CONTROL, 0)?;
    if !windows_handle::fixed_ntfs(&handle, true) {
        return Err(refuse(
            &checked,
            "scratch requires a fixed local NTFS volume root",
        ));
    }
    let mut resolved = final_path_by_handle(&handle, &checked)?;
    if !dos_path(&resolved)
        .as_os_str()
        .eq_ignore_ascii_case(checked.as_os_str())
    {
        return Err(refuse(
            &checked,
            "the drive does not name its actual volume root",
        ));
    }
    check_access(&handle, &checked, &user, Role::VolumeRoot)?;

    let mut ancestors = Vec::with_capacity(names.len());
    let last = names.len() - 1;
    for (index, name) in names.into_iter().enumerate() {
        checked.push(name);
        let leaf = index == last;
        let may_create = create_default && index >= last.saturating_sub(1);
        let access = READ_CONTROL | FILE_READ_ATTRIBUTES | FILE_TRAVERSE | SYNCHRONIZE;
        let access = if leaf {
            access | FILE_ADD_SUBDIRECTORY
        } else {
            access
        };
        let child = open_entry(&handle, name, access, &checked)?;
        let child = match child {
            Some(child) => child,
            None if may_create => {
                let target = resolved.join(name);
                create_base_component(&target, &checked, &user)?;
                open_entry(&handle, name, access, &checked)?.ok_or_else(|| {
                    refuse(
                        &checked,
                        "the scratch directory entry disappeared during creation",
                    )
                })?
            }
            None => {
                return Err(io_error(
                    &checked,
                    "cannot open the folder",
                    io::ErrorKind::NotFound.into(),
                ));
            }
        };
        let id = folder_id(&child, &checked)?;
        let final_path = final_path_by_handle(&child, &checked)?;
        if id.volume != root_id.volume
            || final_path.parent() != Some(&resolved)
            || !final_path
                .file_name()
                .is_some_and(|actual| actual.eq_ignore_ascii_case(name))
        {
            return Err(refuse(
                &checked,
                "the folder handle resolved to a different directory entry",
            ));
        }
        check_access(
            &child,
            &checked,
            &user,
            if leaf { Role::Base } else { Role::Ancestor },
        )?;
        ancestors.push(handle);
        handle = child;
        resolved = final_path;
    }
    Ok(Location {
        path: resolved,
        _handle: handle,
        _ancestors: ancestors,
        volume: root_id.volume,
        user,
    })
}

fn open_entry(
    parent: &File,
    name: &OsStr,
    access: u32,
    checked: &Path,
) -> Result<Option<File>, FsxError> {
    // Every accepted name stays pinned without delete sharing while a child is in use.
    match windows_handle::open_child(parent, name, access, FILE_SHARE_READ | FILE_SHARE_WRITE) {
        Ok(child) => Ok(Some(child)),
        Err(ChildOpenError::Status(STATUS_NO_SUCH_FILE | STATUS_OBJECT_NAME_NOT_FOUND)) => Ok(None),
        Err(err) => Err(io_error(
            checked,
            "cannot open the folder without following reparse points",
            err.into_io(),
        )),
    }
}

fn create_base_component(target: &Path, checked: &Path, user: &User) -> Result<(), FsxError> {
    let descriptor = Descriptor::for_directory(user)
        .map_err(|err| io_error(checked, "cannot describe the scratch folder", err))?;
    match descriptor.create_directory(target) {
        Ok(()) => Ok(()),
        Err(err) if err.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) => Ok(()),
        Err(err) => Err(io_error(checked, "cannot create the scratch folder", err)),
    }
}

fn disk_path(path: &Path) -> Result<(PathBuf, Vec<&OsStr>), FsxError> {
    let units: Vec<_> = path
        .as_os_str()
        .encode_wide()
        .take(MAX_WIDE_UNITS + 1)
        .collect();
    let Some(root) = windows_drive_root_units(&units).filter(|_| units.len() <= MAX_WIDE_UNITS)
    else {
        return Err(refuse(
            path,
            "the scratch base needs an absolute local drive path",
        ));
    };
    let parts = path.components().skip(2).map(|part| match part {
        Component::Normal(name)
            if !name
                .as_encoded_bytes()
                .iter()
                .any(|b| *b < 32 || b"<>:\"/\\|?*".contains(b))
                && !name.as_encoded_bytes().ends_with(b".")
                && !name.as_encoded_bytes().ends_with(b" ") =>
        {
            Ok(name)
        }
        _ => Err(refuse(
            path,
            "the scratch base has an unsupported path component",
        )),
    });
    let names = parts.collect::<Result<Vec<_>, _>>()?;
    if names.is_empty() {
        return Err(refuse(
            path,
            "the volume root cannot be a dedicated scratch directory",
        ));
    }
    Ok((PathBuf::from(OsString::from_wide(&root[..3])), names))
}

fn dos_path(path: &Path) -> PathBuf {
    PathBuf::from(OsString::from_wide(
        &path.as_os_str().encode_wide().skip(4).collect::<Vec<_>>(),
    ))
}

#[derive(Clone, Copy)]
enum Role {
    VolumeRoot,
    Ancestor,
    Base,
}

fn check_access(folder: &File, path: &Path, user: &User, role: Role) -> Result<(), FsxError> {
    let security = acl::read_security(folder, path, user)?;
    let base = matches!(role, Role::Base);
    if base {
        if security.owner != Who::User {
            return Err(refuse(
                path,
                "the dedicated scratch folder is not owned by this user",
            ));
        }
        if !security.protected {
            return Err(refuse(
                path,
                "the dedicated scratch access list is not protected from inheritance",
            ));
        }
    } else if !matches!(security.owner, Who::User | Who::Trusted | Who::Installer) {
        return Err(refuse(
            path,
            "the ancestor owner is neither this user nor a trusted system owner",
        ));
    }
    if !security.dacl_present {
        return Err(refuse(
            path,
            "the folder has no access list, which admits everyone",
        ));
    }
    for entry in &security.entries {
        match entry.kind {
            0x01 => continue,
            ALLOW_ACE_TYPE => {}
            _ => return Err(refuse(path, "the access list has an unsupported entry")),
        }
        if matches!(entry.who, Who::User | Who::OwnerRights) {
            continue;
        }
        if base {
            return Err(refuse(
                path,
                "the dedicated scratch access list grants another principal access",
            ));
        }
        if !entry.inherit_only && !safe_ancestor_grant(entry.who, entry.mask, role) {
            let rights = [
                (DELETE, "DELETE"),
                (FILE_DELETE_CHILD, "FILE_DELETE_CHILD"),
                (WRITE_DAC, "WRITE_DAC"),
                (WRITE_OWNER, "WRITE_OWNER"),
                (GENERIC_ALL, "GENERIC_ALL"),
            ]
            .into_iter()
            .filter_map(|(bit, name)| (entry.mask & bit != 0).then_some(name))
            .collect::<Vec<_>>();
            let rights = if rights.is_empty() {
                "untrusted directory rights".into()
            } else {
                rights.join(", ")
            };
            return Err(FsxError::new(
                crate::fsx::FsxErrorKind::NotOwned,
                path,
                format!(
                    "the ancestor access list grants another principal {rights} (mask 0x{:08x})",
                    entry.mask
                ),
            ));
        }
    }
    Ok(())
}

fn safe_ancestor_grant(who: Who, mask: u32, role: Role) -> bool {
    const READ_ONLY: u32 =
        FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | GENERIC_READ | GENERIC_EXECUTE;
    let other_rights = mask & !READ_ONLY;
    matches!(who, Who::Trusted | Who::Installer)
        || other_rights == 0
        // The normal volume-root grant lets Authenticated Users add a child, never replace one.
        || (matches!(role, Role::VolumeRoot)
            && who == Who::AuthenticatedUsers
            && other_rights == FILE_ADD_SUBDIRECTORY)
}

#[test]
fn volume_root_accepts_the_standard_create_grant_but_refuses_foreign_delete_rights() {
    assert!(safe_ancestor_grant(
        Who::AuthenticatedUsers,
        FILE_ADD_SUBDIRECTORY,
        Role::VolumeRoot
    ));
    assert!(!safe_ancestor_grant(
        Who::AuthenticatedUsers,
        FILE_ADD_SUBDIRECTORY | DELETE,
        Role::VolumeRoot
    ));
    assert!(!safe_ancestor_grant(
        Who::Other,
        FILE_DELETE_CHILD,
        Role::VolumeRoot
    ));
}
