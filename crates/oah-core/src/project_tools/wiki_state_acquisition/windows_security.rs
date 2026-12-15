use std::fs::File;
use std::mem::offset_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    ERROR_NO_TOKEN, GENERIC_EXECUTE, GENERIC_READ, GetLastError, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetSecurityDescriptorControl, GetTokenInformation, INHERIT_ONLY_ACE, IsValidAcl, IsValidSid,
    IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSID, SE_DACL_PRESENT, SE_DACL_PROTECTED,
    TOKEN_QUERY, TOKEN_USER, TokenUser, WinAuthenticatedUserSid, WinBuiltinAdministratorsSid,
    WinCreatorOwnerRightsSid, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ADD_SUBDIRECTORY, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
};

use super::{Error, Result};

#[derive(Clone, Copy)]
pub(super) enum Policy {
    Ancestor { volume_root: bool },
    OwnedAncestor,
    Root,
    Child,
    // Python's mkdtemp can add SYSTEM and Administrators to the generation and its children.
    Generation,
}

pub(super) fn private(file: &File, policy: Policy) -> Result<()> {
    let (mut owner, mut dacl, mut descriptor) = (null_mut(), null_mut(), null_mut());
    // SAFETY: the borrowed handle stays open and the three outputs are writable.
    let status = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 || descriptor.is_null() {
        return Err(Error::Refused);
    }
    let (mut control, mut revision) = (0, 0);
    // SAFETY: all three pointers belong to this live GetSecurityInfo descriptor.
    let result = unsafe {
        if GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) == 0 {
            Err(Error::Refused)
        } else if let Err(reason) = check_owner(owner, policy) {
            Err(reason)
        } else if control & SE_DACL_PRESENT != 0
            && (!matches!(policy, Policy::Root) || control & SE_DACL_PROTECTED != 0)
            && !dacl.is_null()
            && dacl.cast::<u16>().is_aligned()
            && IsValidAcl(dacl) != 0
            && private_acl(dacl, owner, policy)
        {
            Ok(())
        } else {
            Err(Error::Refused)
        }
    };
    // SAFETY: GetSecurityInfo transferred this allocation and no references escape.
    unsafe { LocalFree(descriptor) };
    result
}

unsafe fn check_owner(owner: PSID, policy: Policy) -> Result<()> {
    // SAFETY: the caller keeps the backing storage for a non-null SID live.
    if owner.is_null() || !owner.cast::<u32>().is_aligned() || unsafe { IsValidSid(owner) } == 0 {
        return Err(Error::Refused);
    }
    let mut raw = null_mut();
    // SAFETY: pseudo-handles are current and raw is writable. Refuse any thread impersonation.
    unsafe {
        if OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut raw) != 0 {
            drop(OwnedHandle::from_raw_handle(raw));
            return Err(Error::Refused);
        }
        if GetLastError() != ERROR_NO_TOKEN
            || OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) == 0
            || raw.is_null()
            || raw == INVALID_HANDLE_VALUE
        {
            return Err(Error::Refused);
        }
    }
    // SAFETY: a successful OpenProcessToken transfers one token handle.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut buffer = [0u64; 16];
    let mut returned = 0;
    // SAFETY: buffer is aligned for TOKEN_USER and large enough for the header and maximum SID.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut returned,
        )
    };
    let end = returned as usize;
    if ok == 0 || !(size_of::<TOKEN_USER>()..=size_of_val(&buffer)).contains(&end) {
        return Err(Error::Refused);
    }
    let base = buffer.as_ptr();
    // SAFETY: the returned data includes the complete aligned TOKEN_USER header.
    let sid = unsafe { (*base.cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: checked_sid bounds the SID to the returned part of the token buffer.
    if sid.addr() < base.addr() + size_of::<TOKEN_USER>()
        || !unsafe { checked_sid(sid, base.addr() + end) }
    {
        return Err(Error::Refused);
    }
    // SAFETY: both SIDs are valid and live. Only a proven mismatch can be diagnosed.
    unsafe {
        if EqualSid(owner, sid) != 0
            || (matches!(policy, Policy::Ancestor { .. }) && system_owner(owner))
        {
            Ok(())
        } else if IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0 {
            Err(Error::OwnedByAdministrators)
        } else {
            Err(Error::Refused)
        }
    }
}

unsafe fn system_owner(sid: PSID) -> bool {
    // TrustedInstaller's service SID (S-1-5-80-...), also trusted by 1.7.14
    // above state. Neither this identity nor a group may own the state root.
    const INSTALLER: [u32; 8] = [
        0x601, 0x05000000, 80, 956008885, 3418522649, 1831038044, 1853292631, 2271478464,
    ];
    // SAFETY: sid passed IsValidSid. INSTALLER is an aligned, complete little-endian SID.
    unsafe {
        IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
            || EqualSid(sid, INSTALLER.as_ptr().cast_mut().cast()) != 0
    }
}

unsafe fn ancestor_grant(sid: PSID, mask: u32, volume_root: bool) -> bool {
    const READ: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | GENERIC_READ | GENERIC_EXECUTE;
    if mask & !READ == 0 {
        return true;
    }
    // The stock volume root allows Authenticated Users to create a directory,
    // never replace one. Every existing child must independently prove ownership.
    // SAFETY: the caller validated the complete SID within this live ACE.
    unsafe {
        (volume_root
            && mask & !READ == FILE_ADD_SUBDIRECTORY
            && IsWellKnownSid(sid, WinAuthenticatedUserSid) != 0)
            || check_owner(sid, Policy::Ancestor { volume_root }).is_ok()
    }
}

unsafe fn private_acl(acl: *const ACL, owner: PSID, policy: Policy) -> bool {
    // SAFETY: the caller holds a live ACL checked by IsValidAcl.
    let header = unsafe { acl.read_unaligned() };
    let end = acl.addr() + usize::from(header.AclSize);
    let ancestor = match policy {
        Policy::Ancestor { volume_root } => Some(volume_root),
        Policy::OwnedAncestor => Some(false),
        _ => None,
    };
    let mut granted = false;
    for index in 0..header.AceCount {
        let mut ace = null_mut();
        // SAFETY: index is in this ACL and ace is writable.
        if unsafe { GetAce(acl, u32::from(index), &mut ace) } == 0
            || ace.addr() < acl.addr() + size_of::<ACL>()
            || end.saturating_sub(ace.addr()) < size_of::<ACE_HEADER>()
        {
            return false;
        }
        // SAFETY: the ACE header fits inside the live ACL.
        let entry = unsafe { ace.cast::<ACE_HEADER>().read_unaligned() };
        let len = usize::from(entry.AceSize);
        if len > end - ace.addr() || len < size_of::<ACE_HEADER>() {
            return false;
        }
        match entry.AceType {
            1 => continue, // ACCESS_DENIED_ACE
            0 => {}
            _ => return false,
        }
        let sid = ace
            .cast::<u8>()
            .wrapping_add(offset_of!(ACCESS_ALLOWED_ACE, SidStart))
            .cast();
        // SAFETY: checked_sid bounds each trustee to its own ACE before any comparison.
        unsafe {
            if !checked_sid(sid, ace.addr() + len) {
                return false;
            }
            if EqualSid(owner, sid) != 0 || IsWellKnownSid(sid, WinCreatorOwnerRightsSid) != 0 {
                granted |= u32::from(entry.AceFlags) & INHERIT_ONLY_ACE == 0;
            } else if let Some(volume_root) = ancestor {
                let mask = (&raw const (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask).read_unaligned();
                if u32::from(entry.AceFlags) & INHERIT_ONLY_ACE == 0
                    && !ancestor_grant(sid, mask, volume_root)
                {
                    return false;
                }
            } else if !matches!(policy, Policy::Generation)
                || (IsWellKnownSid(sid, WinLocalSystemSid) == 0
                    && IsWellKnownSid(sid, WinBuiltinAdministratorsSid) == 0)
            {
                return false;
            }
        }
    }
    granted || ancestor.is_some()
}

unsafe fn checked_sid(sid: PSID, end: usize) -> bool {
    let available = end.saturating_sub(sid.addr());
    if available < 8 || !sid.cast::<u32>().is_aligned() {
        return false;
    }
    // SAFETY: the eight-byte SID header fits and the sub-authority count bounds the tail.
    let count = unsafe { *sid.cast::<u8>().add(1) };
    count <= 15 && 8 + usize::from(count) * 4 <= available && unsafe { IsValidSid(sid) } != 0
}

#[test]
fn only_the_builtin_administrators_sid_gets_a_distinct_owner_refusal() {
    use windows_sys::Win32::Security::{
        CreateWellKnownSid, SECURITY_MAX_SID_SIZE, WinBuiltinUsersSid,
    };

    // SAFETY: check_owner rejects a missing SID before dereferencing it.
    assert_eq!(
        unsafe { check_owner(null_mut(), Policy::Child) },
        Err(Error::Refused)
    );
    for (kind, expected) in [
        (WinBuiltinAdministratorsSid, Error::OwnedByAdministrators),
        (WinBuiltinUsersSid, Error::Refused),
    ] {
        let mut storage = [0u32; SECURITY_MAX_SID_SIZE as usize / 4];
        let mut len = size_of_val(&storage) as u32;
        let owner = storage.as_mut_ptr().cast();
        // SAFETY: the aligned buffer holds a maximum-size SID and outlives both calls.
        unsafe {
            assert_ne!(CreateWellKnownSid(kind, null_mut(), owner, &mut len), 0);
            assert_eq!(check_owner(owner, Policy::Child), Err(expected));
        }
    }
}

#[test]
fn creation_at_a_volume_root_never_grants_replacement_along_the_walk() {
    use windows_sys::Win32::Security::{CreateWellKnownSid, SECURITY_MAX_SID_SIZE};
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_DELETE_CHILD, WRITE_DAC};

    let mut storage = [0u32; SECURITY_MAX_SID_SIZE as usize / 4];
    let mut len = size_of_val(&storage) as u32;
    let sid = storage.as_mut_ptr().cast();
    // SAFETY: successful construction gives a valid SID in this aligned live buffer.
    unsafe {
        assert_ne!(
            CreateWellKnownSid(WinAuthenticatedUserSid, null_mut(), sid, &mut len),
            0
        );
        assert!(ancestor_grant(sid, FILE_GENERIC_READ, false));
        assert!(ancestor_grant(sid, FILE_ADD_SUBDIRECTORY, true));
        assert!(!ancestor_grant(sid, FILE_ADD_SUBDIRECTORY, false));
        for mask in [DELETE, FILE_DELETE_CHILD, WRITE_DAC] {
            assert!(!ancestor_grant(sid, mask | FILE_ADD_SUBDIRECTORY, true));
        }
    }
}
