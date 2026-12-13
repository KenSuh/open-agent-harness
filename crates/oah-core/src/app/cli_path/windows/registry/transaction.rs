use super::{Key, Value, check, invalid, open_key, read, wide};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{CommitTransaction, CreateTransaction};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_CREATED_NEW_KEY,
    RegCreateKeyTransactedW, RegOpenKeyTransactedW,
};

pub(super) fn replace(key: &str, expected: Option<&Value>, next: &Value) -> io::Result<()> {
    Edit::open(key, expected)?.stage(next)?.commit()
}

struct Edit<'a> {
    key: &'a str,
    expected: Option<&'a Value>,
    opened: Key,
    tx: OwnedHandle,
}

struct Staged(OwnedHandle);

impl<'a> Edit<'a> {
    fn open(key: &'a str, expected: Option<&'a Value>) -> io::Result<Self> {
        let existing = open_key(HKEY_CURRENT_USER, key)?;
        if existing
            .as_ref()
            .map(Key::value)
            .transpose()?
            .flatten()
            .as_ref()
            != expected
        {
            return Err(io::Error::other(
                "the user PATH changed during registration",
            ));
        }
        // SAFETY: default security, isolation and timeout, with no borrowed transaction resources.
        let raw = unsafe { CreateTransaction(null_mut(), null_mut(), 0, 0, 0, 0, null()) };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the new transaction is ours. Closing it uncommitted aborts the write.
        let tx = unsafe { OwnedHandle::from_raw_handle(raw) };
        let name = wide(key);
        let mut handle = null_mut();
        let access = KEY_QUERY_VALUE | KEY_SET_VALUE;
        let mut disposition = REG_CREATED_NEW_KEY;
        if let Some(pin) = &existing {
            // SAFETY: reopen the checked, non-predefined handle in this transaction. Options are reserved.
            check(unsafe {
                RegOpenKeyTransactedW(
                    pin.0,
                    null(),
                    0,
                    access,
                    &mut handle,
                    tx.as_raw_handle(),
                    null(),
                )
            })?;
        } else {
            // SAFETY: the transaction and outputs remain live, with default key protection.
            check(unsafe {
                RegCreateKeyTransactedW(
                    HKEY_CURRENT_USER,
                    name.as_ptr(),
                    0,
                    null(),
                    0,
                    access,
                    null(),
                    &mut handle,
                    &mut disposition,
                    tx.as_raw_handle(),
                    null(),
                )
            })?;
        }
        let opened = Key(handle);
        if disposition != REG_CREATED_NEW_KEY || opened.value()?.as_ref() != expected {
            return Err(io::Error::other(
                "the user PATH changed during registration",
            ));
        }

        Ok(Self {
            key,
            expected,
            opened,
            tx,
        })
    }

    fn stage(self, next: &Value) -> io::Result<Staged> {
        self.opened.write(next)?;
        if self.opened.value()?.as_ref() != Some(next) {
            return Err(invalid());
        }
        // TxR starts protecting the key at the write. A normal writer may have won after
        // the first comparison, so compare the committed view while the write is enlisted.
        if read(HKEY_CURRENT_USER, self.key)?.as_ref() != self.expected {
            return Err(io::Error::other(
                "the user PATH changed before write enlistment",
            ));
        }
        Ok(Staged(self.tx))
    }
}

impl Staged {
    fn commit(self) -> io::Result<()> {
        // SAFETY: tx is still owned and all its transacted keys have been closed.
        if unsafe { CommitTransaction(self.0.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::PrivateKey;
    use super::*;
    use windows_sys::Win32::System::Registry::RegOpenKeyExW;

    fn ordinary_writer(key: &str, value: &Value) {
        let mut handle = null_mut();
        // SAFETY: only a private fixture name, writable output and a terminated input.
        check(unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide(key).as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut handle,
            )
        })
        .unwrap();
        Key(handle).write(value).unwrap();
        assert_eq!(read(HKEY_CURRENT_USER, key).unwrap().as_ref(), Some(value));
    }

    #[test]
    fn ordinary_writer_survives_before_and_after_enlistment() {
        for (enlisted, type_only) in [(true, false), (false, false), (false, true)] {
            let tmp = tempfile::tempdir().unwrap();
            let key = PrivateKey::create(tmp.path());
            let original = Value::default().append(r"C:\first").unwrap();
            replace(&key.0, None, &original).unwrap();
            let external = if type_only {
                Value {
                    expand: true,
                    ..original.clone()
                }
            } else {
                original.append(r"C:\unrelated").unwrap()
            };

            let next = original.append(r"C:\bin").unwrap();
            let change = Edit::open(&key.0, Some(&original)).unwrap();
            if !enlisted {
                ordinary_writer(&key.0, &external);
            }
            let staged = change.stage(&next);
            if enlisted {
                assert!(staged.is_ok());
                ordinary_writer(&key.0, &external);
            }
            let result = staged.and_then(Staged::commit);
            eprintln!(
                "ordinary writer after_enlistment={enlisted}, type_only={type_only}, result={result:?}, preserved={}",
                key.value() == Some(external.clone())
            );
            assert_eq!(key.value(), Some(external));
            assert!(result.is_err());
        }
    }
}
