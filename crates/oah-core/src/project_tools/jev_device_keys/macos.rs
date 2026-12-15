use super::{DeviceStore, JevDeviceKey, KEY_NAME, SERVICE, Secret, SlotError, Written, valid_key};
use crate::paths::Env;
use crate::proc::tree::{TreeError, TreeRun, run_tree_input};
use crate::tasks::CancelToken;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::time::Duration;
use zeroize::{Zeroize, Zeroizing};

const SECURITY: &str = "/usr/bin/security";
const DEADLINE: Duration = Duration::from_secs(10);
const OUTPUT_LIMIT: usize = 64 * 1024;

pub(super) struct MacKeychain<'a> {
    service: &'a str,
    home: Option<&'a OsStr>,
    cancel: &'a CancelToken,
    program: &'a Path,
    deadline: Duration,
}

impl<'a> MacKeychain<'a> {
    pub(super) fn system(env: &'a Env, cancel: &'a CancelToken) -> Self {
        Self {
            service: SERVICE,
            home: env.var("HOME"),
            cancel,
            program: Path::new(SECURITY),
            deadline: DEADLINE,
        }
    }

    fn run(&self, args: &[&str], input: &[u8]) -> Result<Zeroizing<Vec<u8>>, SlotError> {
        self.cancel.check().map_err(|_| SlotError::Cancelled)?;
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        let home = self
            .home
            .map(|home| [(OsString::from("HOME"), home.to_os_string())]);
        let mut output = run_tree_input(
            &TreeRun {
                program: self.program,
                args: &args,
                env: home.as_ref().map_or(&[], |entry| entry.as_slice()),
                cwd: Path::new("/"),
                deadline: self.deadline,
                stdout_limit: OUTPUT_LIMIT,
                stderr_limit: OUTPUT_LIMIT,
                grace: Duration::ZERO,
            },
            self.cancel,
            input,
        )
        .map_err(|error| match error {
            TreeError::Timeout => SlotError::Device(JevDeviceKey::Locked),
            TreeError::Cancelled => SlotError::Cancelled,
            TreeError::Spawn(error) if error.kind() == io::ErrorKind::NotFound => {
                SlotError::Device(JevDeviceKey::Unsupported)
            }
            _ => SlotError::Device(JevDeviceKey::Error),
        })?;
        output.stderr.zeroize();
        let stdout = Zeroizing::new(output.stdout);
        match output.status.code() {
            Some(0) => Ok(stdout),
            Some(44) => Err(SlotError::Device(JevDeviceKey::Missing)),
            Some(36 | 29) => Err(SlotError::Device(JevDeviceKey::Locked)),
            Some(51 | 128) => Err(SlotError::Device(JevDeviceKey::Denied)),
            _ => Err(SlotError::Device(JevDeviceKey::Error)),
        }
    }

    fn find(&self, password: bool) -> Result<Zeroizing<Vec<u8>>, SlotError> {
        self.find_named(KEY_NAME, password)
    }

    fn find_named(&self, name: &str, password: bool) -> Result<Zeroizing<Vec<u8>>, SlotError> {
        let args = [
            "find-generic-password",
            "-s",
            self.service,
            "-a",
            name,
            "-w",
        ];
        self.run(if password { &args } else { &args[..5] }, &[])
    }
    pub(super) fn read_named(&self, name: &str) -> Result<Secret, SlotError> {
        let output = self.find_named(name, true)?;
        let text = Zeroizing::new(String::from_utf8_lossy(&output).into_owned());
        let value = text
            .strip_suffix('\n')
            .unwrap_or(&text)
            .trim_end_matches('\r');
        if value.is_empty() {
            return Err(SlotError::Device(JevDeviceKey::Missing));
        }
        Ok(Secret(Zeroizing::new(value.to_owned())))
    }
}

impl DeviceStore for MacKeychain<'_> {
    fn read(&self) -> Result<Secret, SlotError> {
        self.read_named(KEY_NAME)
    }

    fn write(&self, key: &str) -> Result<Written, SlotError> {
        // The interactive command parser treats quotes and backslashes as syntax.
        if !valid_key(key) || key.bytes().any(|byte| matches!(byte, b'"' | b'\'' | b'\\')) {
            return Err(SlotError::Invalid);
        }
        // Without a default keychain, attempting to write could prompt for a reset.
        self.run(&["default-keychain"], &[]).map_err(|error| {
            if error == SlotError::Device(JevDeviceKey::Error) {
                SlotError::Device(JevDeviceKey::Unsupported)
            } else {
                error
            }
        })?;
        let replaced = match self.find(false) {
            Ok(_) => true,
            Err(SlotError::Device(JevDeviceKey::Missing)) => false,
            Err(error) => return Err(error),
        };
        // Keep security(1) as the creator and reader so the existing item ACL applies.
        // Its interactive command must be fed through a pipe, never as a process argument.
        let prefix = format!(
            "add-generic-password -U -s {} -a {KEY_NAME} -w ",
            self.service
        );
        let mut command = Zeroizing::new(Vec::with_capacity(prefix.len() + key.len() + 1));
        command.extend_from_slice(prefix.as_bytes());
        command.extend_from_slice(key.as_bytes());
        command.push(b'\n');
        self.run(&["-i"], &command)?;
        drop(command);

        // Interactive mode can acknowledge the session even when a command inside it failed.
        match self.read() {
            Ok(saved) if saved.matches(key) => Ok(Written { replaced }),
            Err(
                error @ (SlotError::Device(JevDeviceKey::Locked)
                | SlotError::Device(JevDeviceKey::Denied)
                | SlotError::Cancelled),
            ) => Err(error),
            _ => Err(SlotError::Device(JevDeviceKey::Error)),
        }
    }

    fn remove(&self) -> Result<(), SlotError> {
        self.run(
            &[
                "delete-generic-password",
                "-s",
                self.service,
                "-a",
                KEY_NAME,
            ],
            &[],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
