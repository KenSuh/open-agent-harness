use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::str::Utf8Error;

use serde::{Serialize, Serializer};

use super::{LeaseStatusEntry, LeaseWriteError};
use crate::intent::{RETURN_INVALID, check_return, io_description, python_repr, source_path};

/// The contents of a finish event's `intent` member.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct FinishIntentReport {
    pub line: String,
    #[serde(serialize_with = "ordered_acs")]
    pub acs: Vec<(String, String)>,
}

fn ordered_acs<S: Serializer>(acs: &[(String, String)], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_map(acs.iter().map(|(id, status)| (id, status)))
}

/// Validate the return against a lease from [super::project_lease_status].
///
/// Unbound leases return `Ok(None)` without reading anything. For a bound lease,
/// resolve the packet against its recorded worktree. Resolve a relative return
/// filename from the process working directory. The `stdin` callback is invoked
/// only for `Some("-")`, after the first binding check, and must read all raw bytes.
///
/// This check is read-only. The caller must still recheck the lease and binding
/// under the publication lock before closing the lease. Use the existing reader's
/// native profile limits when deciding whether to route the command here.
pub fn check_finish_intent(
    lease: &LeaseStatusEntry<'_, '_>,
    return_file: Option<&str>,
    stdin: impl FnOnce() -> io::Result<Vec<u8>>,
) -> Result<Option<FinishIntentReport>, LeaseWriteError> {
    let unsupported = || {
        LeaseWriteError::new(
            "OAH_STATE_UNSUPPORTED",
            "the lease intent is outside the native reader's supported profile",
        )
    };
    let Some(projected) = lease.intent_binding().map_err(|()| unsupported())? else {
        return Ok(None);
    };
    let worktree = lease.worktree();
    let worktree = Path::new(std::str::from_utf8(&worktree).map_err(|_| unsupported())?);
    let binding = projected.as_binding();
    let current = || {
        let (state, reason) = projected.judgment(worktree).ok_or_else(unsupported)?;
        if state == "current" {
            return Ok(());
        }
        let task = std::str::from_utf8(&lease.record.task).map_err(|_| unsupported())?;
        let agent = lease.text_field("agent");
        let agent = std::str::from_utf8(&agent).map_err(|_| unsupported())?;
        let source = binding.source;
        Err(LeaseWriteError::new(
            "OAH_INTENT_NOT_CURRENT",
            format!(
                "the bound intent is {state}: {reason}. Restore {source} as it was bound, or raise \
                 its Revision, accept it and rebind with oah start --task {task} --agent {agent} \
                 --packet {source}; then run oah finish again"
            ),
        ))
    };
    current()?;
    let line = binding.line();
    let raw = return_file.ok_or_else(|| {
        LeaseWriteError::new(
            RETURN_INVALID,
            format!(
                "this lease is bound to {line}; pass your return with --return FILE (or --return - \
                 for stdin). It needs that INTENT line and one 'AC<n>: met|unmet|deferred — <evidence>' \
                 line per success condition"
            ),
        )
    })?;
    let text = read_return(raw, stdin)?;
    current()?;
    let statuses = check_return(&text, &binding).map_err(|problems| {
        let messages: Vec<_> = problems
            .iter()
            .map(|problem| problem.message.as_str())
            .collect();
        LeaseWriteError::new(
            RETURN_INVALID,
            format!(
                "{}. Fix the return and run oah finish again",
                messages.join("; ")
            ),
        )
    })?;
    Ok(Some(FinishIntentReport {
        line,
        acs: projected.acs.into_iter().zip(statuses).collect(),
    }))
}

fn read_return(
    raw: &str,
    stdin: impl FnOnce() -> io::Result<Vec<u8>>,
) -> Result<String, LeaseWriteError> {
    let invalid = |detail: String| {
        LeaseWriteError::new(
            RETURN_INVALID,
            format!(
                "cannot read the return {raw}: {detail}; save it as UTF-8 text and \
                 pass it with --return FILE, or --return - to read stdin"
            ),
        )
    };
    let mut data = if raw == "-" {
        stdin().map_err(|error| invalid(io_description(&error, None)))?
    } else {
        let path = source_path(Path::new(raw), Path::new(".")).ok_or_else(|| {
            LeaseWriteError::new(
                "OAH_STATE_UNSUPPORTED",
                "the return path is outside the native reader's supported profile",
            )
        })?;
        let mut file = File::open(&path).map_err(|error| invalid(open_error(&error, &path)))?;
        let metadata = file
            .metadata()
            .map_err(|error| invalid(io_description(&error, None)))?;
        if metadata.is_dir() {
            return Err(invalid(directory_error(&path)));
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data)
            .map_err(|error| invalid(io_description(&error, None)))?;
        data
    };
    if data.starts_with(b"\xef\xbb\xbf") {
        data.drain(..3);
    }
    String::from_utf8(data)
        .map_err(|error| invalid(decode_error(error.as_bytes(), error.utf8_error())))
}

fn open_error(error: &io::Error, path: &Path) -> String {
    if cfg!(windows) {
        match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
                return format!(
                    "[Errno 2] No such file or directory: {}",
                    python_repr(&path.to_string_lossy())
                );
            }
            io::ErrorKind::PermissionDenied | io::ErrorKind::IsADirectory => {
                return format!(
                    "[Errno 13] Permission denied: {}",
                    python_repr(&path.to_string_lossy())
                );
            }
            _ => {}
        }
    }
    io_description(error, Some(path))
}

fn directory_error(path: &Path) -> String {
    let detail = if cfg!(windows) {
        "[Errno 13] Permission denied"
    } else {
        "[Errno 21] Is a directory"
    };
    format!("{detail}: {}", python_repr(&path.to_string_lossy()))
}

fn decode_error(data: &[u8], error: Utf8Error) -> String {
    let start = error.valid_up_to();
    let byte = data[start];
    let (length, reason) = match error.error_len() {
        None => (data.len() - start, "unexpected end of data"),
        Some(1) if !(0xc2..=0xf4).contains(&byte) => (1, "invalid start byte"),
        Some(length) => (length, "invalid continuation byte"),
    };
    let location = if length == 1 {
        format!("byte 0x{byte:02x} in position {start}")
    } else {
        format!("bytes in position {start}-{}", start + length - 1)
    };
    format!("'utf-8' codec can't decode {location}: {reason}")
}
