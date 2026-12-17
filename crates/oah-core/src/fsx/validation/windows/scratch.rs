mod cleanup;

use super::super::windows_rules::{MAX_WIDE_UNITS, windows_drive_root_units};
use super::super::{io_error, refuse};
use super::ffi::TokenOwner;
use super::handle::{folder_id, require_fixed_drive};
use super::{
    Descriptor, FsxError, Location, Private, User, acl, final_path_by_handle, open_folder,
};
use crate::fsx::validation::rules::{ALLOW_ACE_TYPE, Who};
use crate::fsx::windows_handle::{self, ChildOpenError};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::FromRawHandle;
use std::path::{Component, Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GENERIC_ALL, GENERIC_EXECUTE, GENERIC_READ, INVALID_HANDLE_VALUE,
    MAX_PATH, STATUS_NO_SUCH_FILE, STATUS_OBJECT_NAME_NOT_FOUND,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_ADD_SUBDIRECTORY, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, OPEN_EXISTING,
    READ_CONTROL, SYNCHRONIZE, WRITE_DAC, WRITE_OWNER,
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
    dos_path(&open_base(path, false)?.path)
}

pub(crate) struct ScratchDirectory {
    private: Private,
    environment_path: PathBuf,
    token_owner: TokenOwner,
}

impl ScratchDirectory {
    pub(crate) fn create(selected: Option<&OsStr>) -> Result<Self, FsxError> {
        Self::create_in(
            &selected_base(selected)?,
            selected.is_none(),
            "oah-project-tools",
        )
    }

    pub(in crate::fsx) fn create_in(
        path: &Path,
        create_missing: bool,
        prefix: &str,
    ) -> Result<Self, FsxError> {
        let base = open_base(path, create_missing)?;
        let token_owner = TokenOwner::current().map_err(|error| {
            io_error(
                base.path(),
                "cannot query the default scratch file owner",
                error,
            )
        })?;
        let private = Private::create_named(base, prefix)?;
        let environment_path = verified_environment_path(&private)?;
        Ok(Self {
            private,
            environment_path,
            token_owner,
        })
    }

    pub(crate) fn environment_path(&self) -> &Path {
        &self.environment_path
    }

    pub(in crate::fsx) fn folder_handle(&self) -> &File {
        self.private.folder.as_ref().expect("live scratch folder")
    }
}

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        if let Some(folder) = self.private.folder.take() {
            cleanup::remove(&self.private, &folder, &self.token_owner);
        }
    }
}

fn verified_environment_path(private: &Private) -> Result<PathBuf, FsxError> {
    let path = dos_path(&private.path)?;
    let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
    if wide.len() >= MAX_PATH as usize {
        return Err(refuse(
            &path,
            "the scratch path is too long for TEMP and TMP",
        ));
    }
    wide.push(0);
    // std::fs can add an extended-path prefix, so use the Win32 parser on the exact exported spelling.
    // SAFETY: wide is a NUL-terminated DOS path and the optional pointers are null.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return Err(io_error(
            &path,
            "cannot open the ordinary scratch path for TEMP and TMP",
            io::Error::last_os_error(),
        ));
    }
    // SAFETY: the successful open transferred ownership of the handle.
    let folder = unsafe { File::from_raw_handle(raw) };
    if folder_id(&folder, &path)? != private.dir_id {
        return Err(refuse(
            &path,
            "the ordinary scratch path names a different directory",
        ));
    }
    Ok(path)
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
    if !dos_path(&resolved)?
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
        if leaf {
            let writable = windows_handle::open_child(
                &handle,
                name,
                FILE_ADD_SUBDIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
            )
            .map_err(|error| {
                io_error(
                    &checked,
                    "this user cannot create a subfolder in the dedicated scratch folder",
                    error.into_io(),
                )
            })?;
            if folder_id(&writable, &checked)? != id {
                return Err(refuse(&checked, "the scratch folder's identity changed"));
            }
        }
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

fn dos_path(path: &Path) -> Result<PathBuf, FsxError> {
    let wide: Vec<_> = path.as_os_str().encode_wide().collect();
    let ordinary = wide
        .strip_prefix(&br"\\?\".map(u16::from))
        .filter(|units| {
            units.get(2) == Some(&u16::from(b'\\')) && windows_drive_root_units(units).is_some()
        })
        .ok_or_else(|| refuse(path, "the scratch handle does not have a local drive path"))?;
    Ok(PathBuf::from(OsString::from_wide(ordinary)))
}

pub(in crate::fsx) fn is_refused_ancestor(base: &Path, failed: &Path) -> bool {
    let Ok((mut checked, names)) = disk_path(base) else {
        return false;
    };
    names.into_iter().any(|name| {
        let matches = checked.as_os_str().eq_ignore_ascii_case(failed.as_os_str());
        checked.push(name);
        matches
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

    fn fixture() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::var_os("USERPROFILE").unwrap()).unwrap()
    }

    fn owned_base(path: PathBuf) -> PathBuf {
        Descriptor::for_directory(&User::current().unwrap())
            .unwrap()
            .create_directory(&path)
            .unwrap();
        path
    }

    #[test]
    fn scratch_cleanup_retries_busy_files_and_removes_readonly_files() {
        let fixture = fixture();
        let base = owned_base(fixture.path().join("Owned Scratch"));
        let sibling = base.join("keep.txt");
        fs::write(&sibling, b"keep").unwrap();
        let scratch = ScratchDirectory::create(Some(base.as_os_str())).unwrap();
        let run = scratch.environment_path().to_owned();
        let nested = run.join("nested");
        fs::create_dir(&nested).unwrap();
        for number in 0..128 {
            fs::write(
                nested.join(format!("fixture-payload-entry-{number:03}.tmp")),
                b"scratch",
            )
            .unwrap();
        }
        let readonly = nested.join("readonly");
        fs::write(&readonly, b"scratch").unwrap();
        let mut permissions = fs::metadata(&readonly).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&readonly, permissions).unwrap();

        let busy = nested.join("busy");
        fs::write(&busy, b"scratch").unwrap();
        let held = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&busy)
            .unwrap();
        let error = fs::remove_file(&busy).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(ERROR_SHARING_VIOLATION as i32));
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        drop(scratch);
        release.join().unwrap();

        assert!(!run.exists(), "scratch residue at {}", run.display());
        assert_eq!(fs::read(&sibling).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&base).unwrap().count(), 1);
    }

    #[test]
    fn scratch_cleanup_preserves_a_file_also_linked_outside_the_run() {
        let fixture = fixture();
        let base = owned_base(fixture.path().join("Owned Scratch"));
        let sibling = base.join("keep.txt");
        fs::write(&sibling, b"keep").unwrap();
        let scratch = ScratchDirectory::create(Some(base.as_os_str())).unwrap();
        let link = scratch.environment_path().join("linked");
        fs::hard_link(&sibling, &link).unwrap();

        drop(scratch);

        assert_eq!(fs::read(&link).unwrap(), b"keep");
        assert_eq!(fs::read(&sibling).unwrap(), b"keep");
    }

    #[test]
    fn scratch_refuses_a_child_path_beyond_the_dos_limit_without_leaving_a_run() {
        let fixture = fixture();
        let name = "x".repeat(234 - fixture.path().as_os_str().encode_wide().count() - 1);
        let base = owned_base(fixture.path().join(name));
        assert!(ScratchDirectory::create(Some(base.as_os_str())).is_err());
        assert_eq!(fs::read_dir(&base).unwrap().count(), 0);
    }
}
