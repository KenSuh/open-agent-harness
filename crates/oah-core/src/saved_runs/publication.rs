use super::{
    RESULT, ReadFailure, RunRecord, SavedRun, WaitError, WaitErrorKind, WaitState, is_link,
};
use crate::Coded;
use crate::fsx::{LockOptions, write_private_atomic_until};
use crate::lease_document::{StateLock, ordered_wtf8_members, sort_object_keys};
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::time::Instant;

pub(super) const TERMINAL_LOG: &str = "terminal.log";
const LOCK: &str = ".lock";
pub(crate) const UNVERIFIED: [&str; 10] = [
    "cli_version",
    "resolved_model",
    "requested_effort",
    "launch_effort",
    "header_effort",
    "header_check",
    "resolved_inference_effort",
    "normalization_basis",
    "detached",
    "header_model",
];

impl SavedRun {
    pub(super) fn publish_lost(
        &self,
        deadline: Instant,
        error: &str,
        still_lost: impl FnOnce(&RunRecord) -> bool,
    ) -> Result<RunRecord, WaitError> {
        let lock = self.lock(deadline)?;
        let current = self.read(Some(deadline))?;
        if matches!(
            current.state(),
            WaitState::Terminal(_) | WaitState::NativeOffer
        ) || !still_lost(&current)
        {
            return Ok(current);
        }
        let error = serde_json::to_string(error).expect("serialize diagnostic");
        self.update(
            &lock,
            current,
            &[("status", "\"lost\""), ("error", &error)],
            deadline,
        )
    }

    pub(super) fn terminal_log(&self) -> Result<Vec<u8>, WaitError> {
        let path = self.path.join(TERMINAL_LOG);
        match self.read_bytes(&path) {
            Ok(bytes) => Ok(bytes),
            Err(ReadFailure::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                Ok(Vec::new())
            }
            Err(error) => Err(self.write_error(&path, error)),
        }
    }

    pub(super) fn record_terminal_output(
        &self,
        lines: &[String],
        cursor: Option<(&str, &str, &[u8])>,
        deadline: Instant,
    ) -> Result<(), WaitError> {
        if lines.is_empty() && cursor.is_none() {
            return Ok(());
        }
        let lock = self.lock(deadline)?;
        let current = self.read(Some(deadline))?;
        let launcher = current.field("launcher");
        let existing = self.terminal_log()?;
        if let Some((start, _, before)) = cursor
            && (super::wait_report::terminal_cursor(launcher) != start || before != existing)
        {
            return Ok(());
        }
        if !lines.is_empty() {
            let mut text = String::from_utf8_lossy(&existing).into_owned();
            for line in lines {
                text.push_str(line);
                text.push('\n');
            }
            self.write(&lock, TERMINAL_LOG, text.as_bytes(), deadline, || Ok(()))?;
        }
        if let Some((start, end, _)) = cursor
            && start != end
            && current.state() == WaitState::ActiveOrca
        {
            let end = serde_json::to_string(end).expect("serialize cursor");
            let launcher = update_object_preserving_fields(launcher, &[("terminal_cursor", &end)]);
            self.update(&lock, current, &[("launcher", &launcher)], deadline)?;
        }
        Ok(())
    }

    fn lock(&self, deadline: Instant) -> Result<StateLock, WaitError> {
        WaitError::check_deadline(&self.id, Some(deadline))?;
        let path = self.root.join(LOCK);
        if path
            .symlink_metadata()
            .is_ok_and(|metadata| is_link(&metadata))
        {
            return Err(WaitError::unsafe_path(&path, &self.root));
        }
        let mut options = LockOptions::default();
        options.wait = options
            .wait
            .min(deadline.saturating_duration_since(Instant::now()));
        StateLock::acquire_named(&self.root, OsStr::new(LOCK), options).map_err(|error| {
            if Instant::now() >= deadline {
                WaitError::timeout(&self.id)
            } else if error.code() == "OAH_STATE_LOCK_TIMEOUT" {
                WaitError::new(
                    WaitErrorKind::Environment(error.code()),
                    format!("another oah command holds {}; waited 0s", path.display()),
                )
            } else {
                WaitError::storage(&path, io::Error::other(error.message()))
            }
        })
    }

    fn update(
        &self,
        lock: &StateLock,
        current: RunRecord,
        changes: &[(&str, &str)],
        deadline: Instant,
    ) -> Result<RunRecord, WaitError> {
        let mut changes = changes.to_vec();
        for key in UNVERIFIED {
            if matches!(current.field(key), "null" | "\"\"") {
                changes.push((key, "\"unverified\""));
            }
        }
        let text = update_object_preserving_fields(current.raw_json(), &changes);
        let next = self.parse(text.as_bytes())?;
        let path = self.path.join(RESULT);
        let result = self.write(
            lock,
            RESULT,
            sort_object_keys(&text).as_bytes(),
            deadline,
            || {
                let bytes = self.read_bytes(&path).map_err(io_failure)?;
                if std::str::from_utf8(&bytes).is_ok_and(|text| text.trim() == current.raw_json()) {
                    Ok(())
                } else {
                    Err(io::ErrorKind::WouldBlock.into())
                }
            },
        );
        match result {
            Err(error) if error.kind == WaitErrorKind::Environment("OAH_RUN_CHANGED") => {
                self.read(Some(deadline))
            }
            other => other.map(|()| next),
        }
    }

    fn write(
        &self,
        lock: &StateLock,
        name: &str,
        bytes: &[u8],
        deadline: Instant,
        check: impl FnMut() -> io::Result<()>,
    ) -> Result<(), WaitError> {
        WaitError::check_deadline(&self.id, Some(deadline))?;
        let path = self.path.join(name);
        self.check_parents()
            .map_err(|error| self.write_error(&path, error))?;
        let mut check = check;
        write_private_atomic_until(&path, bytes, deadline, || {
            lock.verify_named(&self.root, OsStr::new(LOCK))?;
            self.check_parents().map_err(io_failure)?;
            match path.symlink_metadata() {
                Ok(metadata) if metadata.is_file() && !is_link(&metadata) => {}
                Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
                Err(error) if error.kind() == io::ErrorKind::NotFound && name == TERMINAL_LOG => {}
                Err(error) => return Err(error),
            }
            check()
        })
        .map_err(|error| {
            if Instant::now() >= deadline {
                WaitError::timeout(&self.id)
            } else if error
                .io_error()
                .is_some_and(|cause| cause.kind() == io::ErrorKind::WouldBlock)
            {
                WaitError::new(
                    WaitErrorKind::Environment("OAH_RUN_CHANGED"),
                    error.to_string(),
                )
            } else {
                WaitError::storage(&path, io::Error::other(error.detail()))
            }
        })
    }

    fn write_error(&self, path: &Path, error: ReadFailure) -> WaitError {
        match error {
            ReadFailure::LinkedAncestor => WaitError::unsafe_path(path, &self.root),
            ReadFailure::Io(error) => WaitError::storage(path, error),
        }
    }
}

fn io_failure(error: ReadFailure) -> io::Error {
    match error {
        ReadFailure::LinkedAncestor => io::Error::other("the run directory changed"),
        ReadFailure::Io(error) => error,
    }
}

fn update_object_preserving_fields(raw: &str, changes: &[(&str, &str)]) -> String {
    let fields = ordered_wtf8_members(raw).expect("validated object");
    let mut replacements = Vec::new();
    let mut inserted = Vec::new();
    for (key, new) in changes {
        let mut found = false;
        for (name, old) in &fields {
            if name.as_ref() == key.as_bytes() {
                let start = old.as_ptr() as usize - raw.as_ptr() as usize;
                replacements.push((start, start + old.len(), *new));
                found = true;
            }
        }
        if !found {
            inserted.push((*key, *new));
        }
    }
    let mut output = String::with_capacity(raw.len());
    let mut offset = 0;
    replacements.sort_unstable_by_key(|(start, _, _)| *start);
    for (start, end, new) in replacements {
        output.push_str(&raw[offset..start]);
        output.push_str(new);
        offset = end;
    }
    let end = raw.trim_ascii_end().len() - 1;
    output.push_str(&raw[offset..end]);
    for (index, (key, new)) in inserted.into_iter().enumerate() {
        if !fields.is_empty() || index > 0 {
            output.push(',');
        }
        output.push('"');
        output.push_str(key);
        output.push_str("\":");
        output.push_str(new);
    }
    output.push('}');
    output
}
