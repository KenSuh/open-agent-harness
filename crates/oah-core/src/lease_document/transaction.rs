//! Private v1 adapter. The caller owns Git discovery and fresh transaction IDs.
//! Before commit or recovery, the caller must have durably provisioned the legacy
//! root (the parent of `Project.state_dir`) and every ancestor. Opening the root
//! proves existence only. It must remain stable for the lifetime of the lock.

#[path = "transaction/platform.rs"]
mod platform;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::path::Path;

use oah_core::Coded;
use oah_core::fsx::{FsxError, LockOptions, write_atomic};
use oah_core::lease_document::{
    DOCUMENT_LIMIT, JOURNAL_LIMIT, LeaseDocumentError, LeaseJournalError, LeaseJournalV1,
    read_lease_document, read_lease_journal,
};
use oah_core::paths::{Env, Project, ProjectKind};
use serde::Deserialize;
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Map, Value};

pub(super) enum Operation<'a> {
    CheckPending,
    Recover,
    Commit {
        expected: Option<&'a [u8]>,
        state: &'a [u8],
        event: &'a Map<String, Value>,
    },
}

#[derive(Debug)]
pub(super) enum Error {
    Timeout,
    StateRoot(io::Error),
    Io(io::Error),
    Atomic(FsxError),
    Document(LeaseDocumentError),
    Journal(LeaseJournalError),
    Event,
    Conflict,
    Stale,
    Pending,
    Worker,
}

impl Coded for Error {
    fn code(&self) -> &'static str {
        match self {
            Self::Timeout => "OAH_STATE_LOCK_TIMEOUT",
            Self::StateRoot(_) | Self::Io(_) | Self::Atomic(_) => "OAH_STATE_IO",
            Self::Document(_) | Self::Journal(_) | Self::Event | Self::Conflict => {
                "OAH_STATE_CORRUPT"
            }
            Self::Stale => "OAH_LEASE_CHANGED",
            Self::Pending => "OAH_STATE_PENDING",
            Self::Worker => "OAH_WORKER_LEASE_REFUSED",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Timeout => "another writer holds the lease lock".into(),
            Self::StateRoot(error) => {
                format!("expected a pre-provisioned lease directory: {error}")
            }
            Self::Io(error) => error.to_string(),
            Self::Atomic(error) => error.to_string(),
            Self::Document(error) => error.message(),
            Self::Journal(error) => error.message(),
            Self::Event => "invalid lease event or incomplete event log".into(),
            Self::Conflict => "conflicting events for the lease transaction".into(),
            Self::Stale => "the prepared lease document is stale".into(),
            Self::Pending => "lease recovery requires a writer".into(),
            Self::Worker => "workers cannot change their dispatcher's lease".into(),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Boundary {
    BeforeJournal,
    JournalDurable,
    StateDurable,
    EventWritten,
    EventSynced,
    EventDurable,
    JournalRemoved,
    CleanupDurable,
}

pub(super) fn transact(
    project: &Project,
    env: &Env,
    options: LockOptions,
    operation: Operation<'_>,
) -> Result<(), Error> {
    transact_with(project, env, options, operation, |_| Ok(()))
}

pub(super) fn transact_with(
    project: &Project,
    env: &Env,
    options: LockOptions,
    operation: Operation<'_>,
    mut boundary: impl FnMut(Boundary) -> io::Result<()>,
) -> Result<(), Error> {
    // Project.state_dir is the app's v1 subdirectory. Python locks its parent.
    let dir = project
        .state_dir
        .parent()
        .filter(|path| {
            path.is_absolute()
                && project.state_dir.ends_with("v1")
                && matches!(project.kind, ProjectKind::Git { .. })
        })
        .ok_or_else(|| io::Error::other("expected a located Git state directory"))?;
    let journal = dir.join("transaction.json");
    let check = matches!(operation, Operation::CheckPending);
    if check || env.var("OAH_WORKER").is_some_and(|value| value == "1") {
        platform::check_directory(dir)?;
        let raw = read_bounded(&journal, JOURNAL_LIMIT)?;
        if read_lease_journal(raw.as_deref())
            .map_err(Error::Journal)?
            .is_some()
        {
            return Err(Error::Pending);
        }
        return if check { Ok(()) } else { Err(Error::Worker) };
    }

    let guard = platform::Guard::acquire(dir, options)?;
    let pending = read_bounded(&journal, JOURNAL_LIMIT)?;
    let pending = read_lease_journal(pending.as_deref()).map_err(Error::Journal)?;
    let mut live = read_bounded(&dir.join("leases.json"), DOCUMENT_LIMIT)?;
    read_lease_document(live.as_deref()).map_err(Error::Document)?;
    if let Some(found) = pending {
        live = Some(publish(dir, &guard, found, &mut boundary)?);
    } else if matches!(operation, Operation::Recover) {
        check_log(&dir.join("events.jsonl"), None)?;
    }

    if let Operation::Commit {
        expected,
        state,
        event,
    } = operation
    {
        if expected != live.as_deref() {
            return Err(Error::Stale);
        }
        let bytes = prepare(state, event)?;
        let found = read_lease_journal(Some(&bytes))
            .map_err(Error::Journal)?
            .ok_or(Error::Journal(LeaseJournalError::Envelope))?;
        publish(dir, &guard, found, &mut boundary)?;
    }
    Ok(())
}

fn open_optional(path: &Path) -> io::Result<Option<File>> {
    match platform::regular(path, OpenOptions::new().read(true)) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn read_bounded(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, Error> {
    let Some(file) = open_optional(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

fn prepare(state: &[u8], event: &Map<String, Value>) -> Result<Vec<u8>, Error> {
    read_lease_document(Some(state)).map_err(Error::Document)?;
    let text = std::str::from_utf8(state)
        .map_err(|_| Error::Document(LeaseDocumentError::InvalidUtf8))?
        .trim_end_matches('\n');
    // Outer whitespace is outside the scanner's state span and could not survive replay.
    if !text.starts_with('{') || !text.ends_with('}') {
        return Err(Error::Document(LeaseDocumentError::Envelope));
    }
    let id = event
        .get("transaction_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or(Error::Event)?;
    let id = serde_json::to_string(id).map_err(|_| Error::Event)?;
    let event = to_raw_value(event).map_err(|_| Error::Event)?;
    let record = event_json(&event, 0, false)?;
    Ok(format!(
        "{{\"event\": {record}, \"state\": {text}, \"transaction_id\": {id}, \"version\": 1}}\n"
    )
    .into_bytes())
}

#[derive(Deserialize)]
struct Envelope<'a> {
    transaction_id: String,
    #[serde(borrow)]
    event: &'a RawValue,
}

fn publish(
    dir: &Path,
    guard: &platform::Guard,
    found: LeaseJournalV1<'_>,
    boundary: &mut impl FnMut(Boundary) -> io::Result<()>,
) -> Result<Vec<u8>, Error> {
    let span = found.state_span;
    let mut state = found.raw[span.clone()].to_vec();
    state.push(b'\n');
    read_lease_document(Some(&state)).map_err(Error::Document)?;

    // The lease parser can preserve malformed design fields. Never JSON-decode the state here.
    let masked = [&found.raw[..span.start], b"null", &found.raw[span.end..]].concat();
    let envelope: Envelope<'_> = serde_json::from_slice(&masked).map_err(|_| Error::Event)?;
    let events = dir.join("events.jsonl");
    check_log(&events, Some(&envelope))?;
    let line = event_json(envelope.event, 0, false)? + "\n";
    let journal = dir.join("transaction.json");
    boundary(Boundary::BeforeJournal)?;
    guard.verify(dir)?;
    write_atomic(&journal, found.raw).map_err(Error::Atomic)?;
    boundary(Boundary::JournalDurable)?;
    guard.verify(dir)?;
    write_atomic(&dir.join("leases.json"), &state).map_err(Error::Atomic)?;
    boundary(Boundary::StateDurable)?;
    guard.verify(dir)?;
    let mut file = platform::open_events(&events)?;
    file.rewind()?;
    if !recorded(&file, Some(&envelope))? {
        file.seek(io::SeekFrom::End(0))?;
        file.write_all(line.as_bytes())?;
    }
    boundary(Boundary::EventWritten)?;
    file.sync_all()?;
    boundary(Boundary::EventSynced)?;
    guard.sync_directory()?;
    boundary(Boundary::EventDurable)?;
    guard.verify(dir)?;
    fs::remove_file(journal)?;
    boundary(Boundary::JournalRemoved)?;
    guard.sync_directory()?;
    boundary(Boundary::CleanupDurable)?;
    Ok(state)
}

fn check_log(path: &Path, envelope: Option<&Envelope<'_>>) -> Result<(), Error> {
    if let Some(file) = open_optional(path)? {
        recorded(&file, envelope)?;
    }
    Ok(())
}

fn recorded(file: &File, envelope: Option<&Envelope<'_>>) -> Result<bool, Error> {
    let mut reader = BufReader::new(file);
    let mut matched = false;
    let mut conflict = false;
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? != 0 {
        if line.last() != Some(&b'\n') {
            return Err(Error::Event);
        }
        let fields = history_fields(&line)?;
        if let Some(expected) = envelope
            && let Some(id) = fields.get("transaction_id")
            && serde_json::from_str::<String>(id.get()).ok().as_ref()
                == Some(&expected.transaction_id)
        {
            let actual = serde_json::from_slice::<&RawValue>(&line).map_err(|_| Error::Event)?;
            // read_jsonl decodes the entire history before testing for conflicts.
            conflict |=
                matched || event_json(actual, 0, true)? != event_json(expected.event, 0, true)?;
            matched = true;
        }
        line.clear();
    }
    if conflict {
        Err(Error::Conflict)
    } else {
        Ok(matched)
    }
}

fn history_fields(line: &[u8]) -> Result<BTreeMap<String, &RawValue>, Error> {
    const INTEGER_DIGITS: usize = 4_300;
    let text = std::str::from_utf8(line).map_err(|_| Error::Event)?;
    let fields = serde_json::from_str(text).map_err(|_| Error::Event)?;
    if line.len() <= INTEGER_DIGITS {
        return Ok(fields);
    }

    // RawValue checks syntax without converting numbers. Unlike strict lease
    // envelopes, read_jsonl permits repeated keys, but decodes even shadowed values.
    let mut bytes = text.bytes().peekable();
    let mut quoted = false;
    while let Some(byte) = bytes.next() {
        match byte {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            _ if quoted => {}
            b'0'..=b'9' => {
                let mut integer = true;
                let mut width = 1usize;
                while let Some(c) =
                    bytes.next_if(|c| matches!(c, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'))
                {
                    integer &= c.is_ascii_digit();
                    width += 1;
                }
                // CPython's integer limit excludes the sign, fractions and exponents.
                if integer && width > INTEGER_DIGITS {
                    return Err(Error::Event);
                }
            }
            _ => {}
        }
    }
    Ok(fields)
}

// Python sorts keys recursively. Keep integers out of f64, including unknown event fields.
fn event_json(raw: &RawValue, depth: usize, compare: bool) -> Result<String, Error> {
    let text = raw.get();
    if depth > 128 {
        return Err(Error::Event);
    }
    let invalid = |_| Error::Event;
    match text.as_bytes()[0] {
        b'{' => {
            let fields: BTreeMap<String, &RawValue> =
                serde_json::from_str(text).map_err(invalid)?;
            let mut items = Vec::with_capacity(fields.len());
            for (key, value) in fields {
                let key = serde_json::to_string(&key).map_err(invalid)?;
                let value = event_json(value, depth + 1, compare)?;
                items.push(format!("{key}: {value}"));
            }
            Ok(format!("{{{}}}", items.join(", ")))
        }
        b'[' => {
            let values: Vec<&RawValue> = serde_json::from_str(text).map_err(invalid)?;
            let items = values
                .into_iter()
                .map(|v| event_json(v, depth + 1, compare))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(format!("[{}]", items.join(", ")))
        }
        b'"' => {
            let value: String = serde_json::from_str(text).map_err(invalid)?;
            serde_json::to_string(&value).map_err(invalid)
        }
        b't' if compare => Ok("1".into()),
        b'f' if compare => Ok("0".into()),
        b'-' | b'0'..=b'9' if text.contains(['.', 'e', 'E']) => {
            let n: f64 = text.parse().map_err(|_| Error::Event)?;
            if !n.is_finite() {
                return Err(Error::Event);
            }
            if compare && n.fract() == 0.0 {
                return Ok(if n == 0.0 {
                    "0".into()
                } else {
                    format!("{n:.0}")
                });
            }
            let shortest = format!("{n:e}");
            let (mantissa, exponent) = shortest.split_once('e').ok_or(Error::Event)?;
            let exponent: i32 = exponent.parse().map_err(|_| Error::Event)?;
            let precision = mantissa.bytes().filter(u8::is_ascii_digit).count() - 1;
            if (-4..16).contains(&exponent) {
                let places = (precision as i32 - exponent).max(1) as usize;
                Ok(format!("{n:.places$}"))
            } else {
                let rounded = format!("{n:.precision$e}");
                let (digits, _) = rounded.split_once('e').ok_or(Error::Event)?;
                Ok(format!("{digits}e{exponent:+03}"))
            }
        }
        _ if text == "-0" => Ok("0".into()),
        _ => Ok(text.to_owned()),
    }
}
