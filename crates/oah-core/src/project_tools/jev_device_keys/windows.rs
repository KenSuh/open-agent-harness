use super::{DeviceStore, JevDeviceKey, KEY_NAME, SERVICE, Secret, SlotError, Written};
use std::ptr::{self, NonNull};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_NO_SUCH_LOGON_SESSION, ERROR_NOT_FOUND, GetLastError,
};
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
};
use zeroize::Zeroizing;

pub(super) struct WindowsCredentials<'a> {
    service: &'a str,
    persist: CRED_PERSIST,
}

impl WindowsCredentials<'_> {
    pub(super) fn system() -> Self {
        Self {
            service: SERVICE,
            persist: CRED_PERSIST_LOCAL_MACHINE,
        }
    }

    fn target(&self) -> Vec<u16> {
        self.target_named(KEY_NAME)
    }

    fn target_named(&self, name: &str) -> Vec<u16> {
        wide(&format!("{}:{name}", self.service))
    }

    fn read_record(&self) -> Result<Credential, SlotError> {
        self.read_record_named(KEY_NAME)
    }

    fn read_record_named(&self, name: &str) -> Result<Credential, SlotError> {
        let target = self.target_named(name);
        let mut entry = ptr::null_mut();
        // SAFETY: target is a live NUL-terminated string and entry is a valid out-pointer.
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut entry) } == 0 {
            return Err(last_error());
        }
        NonNull::new(entry)
            .map(Credential)
            .ok_or(SlotError::Device(JevDeviceKey::Error))
    }

    pub(super) fn read_named(&self, name: &str) -> Result<Secret, SlotError> {
        let entry = self.read_record_named(name)?;
        decode_blob(entry.blob()?)
    }
}

impl DeviceStore for WindowsCredentials<'_> {
    fn read(&self) -> Result<Secret, SlotError> {
        self.read_named(KEY_NAME)
    }

    fn write(&self, key: &str) -> Result<Written, SlotError> {
        let mut blob = Zeroizing::new(Vec::with_capacity(key.len() * 2));
        for unit in key.encode_utf16() {
            blob.extend_from_slice(&unit.to_le_bytes());
        }
        if blob.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err(SlotError::Device(JevDeviceKey::Error));
        }
        let replaced = self.read_record().is_ok();
        let mut target = self.target();
        let mut user = wide(self.service);
        let entry = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            UserName: user.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: self.persist,
            ..CREDENTIALW::default()
        };
        // SAFETY: all pointer fields are null or reference live buffers of the declared sizes.
        if unsafe { CredWriteW(&entry, 0) } == 0 {
            return Err(last_error());
        }
        Ok(Written { replaced })
    }

    fn remove(&self) -> Result<(), SlotError> {
        let target = self.target();
        // SAFETY: target is a live NUL-terminated string.
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            return Err(last_error());
        }
        Ok(())
    }
}

struct Credential(NonNull<CREDENTIALW>);

impl Credential {
    fn blob(&self) -> Result<&[u8], SlotError> {
        // SAFETY: this entry owns the live CREDENTIALW allocation from CredReadW.
        let entry = unsafe { self.0.as_ref() };
        let size = entry.CredentialBlobSize;
        if size == 0 || entry.CredentialBlob.is_null() {
            return Err(SlotError::Device(JevDeviceKey::Missing));
        }
        if size > CRED_MAX_CREDENTIAL_BLOB_SIZE {
            return Err(SlotError::Device(JevDeviceKey::Error));
        }
        // SAFETY: CredReadW returns the blob in its allocation with size given in bytes.
        Ok(unsafe { std::slice::from_raw_parts(entry.CredentialBlob, size as usize) })
    }
}

impl Drop for Credential {
    fn drop(&mut self) {
        // SAFETY: CredReadW allocated this entry and Credential owns it exactly once.
        unsafe { CredFree(self.0.as_ptr().cast()) };
    }
}

fn decode_blob(blob: &[u8]) -> Result<Secret, SlotError> {
    let (pairs, rest) = blob.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(SlotError::Device(JevDeviceKey::Error));
    }
    let mut units = Zeroizing::new(Vec::with_capacity(pairs.len()));
    units.extend(pairs.iter().copied().map(u16::from_le_bytes));
    let value = Zeroizing::new(
        String::from_utf16(&units).map_err(|_| SlotError::Device(JevDeviceKey::Error))?,
    );
    let trimmed = value.trim_end_matches('\0');
    if trimmed.is_empty() {
        return Err(SlotError::Device(JevDeviceKey::Error));
    }
    Ok(Secret(Zeroizing::new(trimmed.to_owned())))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn last_error() -> SlotError {
    // SAFETY: GetLastError has no preconditions and is called immediately after a failed Cred* call.
    error_state(unsafe { GetLastError() })
}

fn error_state(code: u32) -> SlotError {
    match code {
        ERROR_NOT_FOUND => SlotError::Device(JevDeviceKey::Missing),
        ERROR_NO_SUCH_LOGON_SESSION => SlotError::Device(JevDeviceKey::Locked),
        ERROR_ACCESS_DENIED => SlotError::Device(JevDeviceKey::Denied),
        _ => SlotError::Device(JevDeviceKey::Error),
    }
}

#[cfg(test)]
mod tests;
