//! Private v1 adapter. The caller owns Git discovery and fresh transaction IDs.
//! The legacy state root and its ancestors must remain stable while the writer holds the lock.

#[path = "transaction/event_history.rs"]
mod event_history;
#[path = "transaction/platform.rs"]
mod platform;
pub(crate) use platform::Guard as StateLock;
pub(crate) use platform::regular as open_single_state_file;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::ops::ControlFlow;
use std::path::Path;

use event_history::{Expected, recorded};
use oah_core::Coded;
use oah_core::fsx::{FsxError, LockOptions, write_atomic};
use oah_core::lease_document::{
    DOCUMENT_LIMIT, JOURNAL_LIMIT, LeaseDocumentError, LeaseDocumentV1, LeaseJournalError,
    LeaseJournalV1, read_lease_document, read_lease_journal,
};
use oah_core::paths::{Env, Project, ProjectKind};
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Map, Value};

pub(super) struct Publication<Record = Map<String, Value>> {
    pub state: Vec<u8>,
    pub event: Record,
}

#[derive(Debug)]
pub(crate) enum Error {
    Timeout,
    StateRoot(io::Error),
    Io(io::Error),
    Atomic(FsxError),
    Document(LeaseDocumentError),
    Journal(LeaseJournalError),
    Event,
    HistoryLimit { unit: &'static str, limit: usize },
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
            Self::HistoryLimit { .. } => "OAH_STATE_UNSUPPORTED",
            Self::Stale => "OAH_LEASE_CHANGED",
            Self::Pending => "OAH_STATE_PENDING",
            Self::Worker => "OAH_WORKER_LEASE_REFUSED",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Timeout => "another writer holds the lease lock".into(),
            Self::StateRoot(error) => format!("cannot open the lease directory: {error}"),
            Self::Io(error) => error.to_string(),
            Self::Atomic(error) => error.to_string(),
            Self::Document(error) => error.message(),
            Self::Journal(error) => error.message(),
            Self::Event => "invalid lease event or incomplete event log".into(),
            Self::HistoryLimit { unit, limit } => {
                format!("lease event history exceeds the supported {limit} {unit} per line")
            }
            Self::Conflict => "conflicting events for the lease transaction".into(),
            Self::Stale => "the prepared lease document is stale".into(),
            Self::Pending => "lease recovery requires a writer".into(),
            Self::Worker => "dispatched workers use the dispatcher's lease; return your work to the dispatcher so it can manage the lease".into(),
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

pub(super) fn lease_root(project: &Project) -> Result<&Path, Error> {
    // Project.state_dir is the app's v1 subdirectory. Python locks its parent.
    project
        .state_dir
        .parent()
        .filter(|path| {
            path.is_absolute()
                && project.state_dir.ends_with("v1")
                && matches!(project.kind, ProjectKind::Git { .. })
        })
        .ok_or_else(|| io::Error::other("expected a located Git state directory").into())
}

pub(crate) fn check_pending(dir: &Path) -> Result<(), Error> {
    platform::check_directory(dir)?;
    let raw = read_bounded(&dir.join("transaction.json"), JOURNAL_LIMIT)?;
    if read_lease_journal(raw.as_deref())
        .map_err(Error::Journal)?
        .is_some()
    {
        return Err(Error::Pending);
    }
    Ok(())
}

/// Recover first, then prepare and publish the update under the same permanent lock.
pub(super) fn transact_with<E: From<Error>, Record: Serialize>(
    project: &Project,
    env: &Env,
    options: LockOptions,
    provision: bool,
    expected: Option<Option<&[u8]>>,
    update: impl FnOnce(LeaseDocumentV1<'_>) -> Result<Option<Publication<Record>>, E>,
    boundary: impl FnMut(Boundary) -> io::Result<()>,
) -> Result<(), E> {
    let mut update = Some(update);
    transact_steps(
        project,
        env,
        options,
        provision,
        expected,
        |document| update.take().expect("a one-shot transaction")(document).map(ControlFlow::Break),
        boundary,
    )
}

pub(super) fn transact_steps<E: From<Error>, Record: Serialize>(
    project: &Project,
    env: &Env,
    options: LockOptions,
    provision: bool,
    mut expected: Option<Option<&[u8]>>,
    mut update: impl FnMut(
        LeaseDocumentV1<'_>,
    )
        -> Result<ControlFlow<Option<Publication<Record>>, Publication<Record>>, E>,
    mut boundary: impl FnMut(Boundary) -> io::Result<()>,
) -> Result<(), E> {
    let dir = lease_root(project)?;
    if env.var("OAH_WORKER").is_some_and(|value| value == "1") {
        check_pending(dir)?;
        return Err(Error::Worker.into());
    }
    if let (true, ProjectKind::Git { common_dir }) = (provision, &project.kind) {
        platform::provision_directory(dir, common_dir).map_err(Error::StateRoot)?;
    }
    let journal = dir.join("transaction.json");
    let guard = platform::Guard::acquire(dir, options)?;
    let pending = read_bounded(&journal, JOURNAL_LIMIT)?;
    let pending = read_lease_journal(pending.as_deref()).map_err(Error::Journal)?;
    if pending.is_none() {
        check_log(&dir.join("events.jsonl"), None)?;
    }
    let mut live = read_bounded(&dir.join("leases.json"), DOCUMENT_LIMIT)?;
    if let Some(found) = pending {
        read_lease_document(live.as_deref()).map_err(Error::Document)?;
        live = Some(publish(dir, &guard, found, &mut boundary)?);
    }
    loop {
        let document = read_lease_document(live.as_deref()).map_err(Error::Document)?;
        if expected.take().is_some_and(|before| before != document.raw) {
            return Err(Error::Stale.into());
        }
        let (Publication { state, event }, again) = match update(document)? {
            ControlFlow::Continue(publication) => (publication, true),
            ControlFlow::Break(Some(publication)) => (publication, false),
            ControlFlow::Break(None) => return Ok(()),
        };
        let bytes = prepare(&state, &event)?;
        let found = read_lease_journal(Some(&bytes))
            .map_err(Error::Journal)?
            .ok_or(Error::Journal(LeaseJournalError::Envelope))?;
        live = Some(publish(dir, &guard, found, &mut boundary)?);
        if !again {
            return Ok(());
        }
    }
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

fn prepare(state: &[u8], event: &impl Serialize) -> Result<Vec<u8>, Error> {
    read_lease_document(Some(state)).map_err(Error::Document)?;
    let text = std::str::from_utf8(state)
        .map_err(|_| Error::Document(LeaseDocumentError::InvalidUtf8))?
        .trim_end_matches('\n');
    // Outer whitespace is outside the scanner's state span and could not survive replay.
    if !text.starts_with('{') || !text.ends_with('}') {
        return Err(Error::Document(LeaseDocumentError::Envelope));
    }
    let event = to_raw_value(event).map_err(|_| Error::Event)?;
    #[derive(Deserialize)]
    struct Identity {
        transaction_id: String,
    }
    let Identity { transaction_id } =
        serde_json::from_str(event.get()).map_err(|_| Error::Event)?;
    if transaction_id.is_empty() {
        return Err(Error::Event);
    }
    let id = serde_json::to_string(&transaction_id).map_err(|_| Error::Event)?;
    let record = event_json(&event, 0)?;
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
    let expected = Expected::new(&envelope)?;
    let matched = check_log(&events, Some(&expected))?;
    expected.require_utf8_text()?;
    let render = || event_json(envelope.event, 0).map(|json| json + "\n");
    let line = if matched { None } else { Some(render()?) };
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
    if !recorded(&file, Some(&expected))? {
        let line = match line {
            Some(line) => line,
            None => render()?,
        };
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

fn check_log(path: &Path, expected: Option<&Expected<'_>>) -> Result<bool, Error> {
    match open_optional(path)? {
        Some(file) => recorded(&file, expected),
        None => Ok(false),
    }
}

#[allow(dead_code)]
pub(super) fn has_finish_transport(dir: &Path) -> Result<bool, Error> {
    open_optional(&dir.join("events.jsonl"))?
        .map_or(Ok(false), |file| event_history::has_finish_transport(&file))
}

#[allow(dead_code)]
pub(super) fn finish_transport_lines(dir: &Path) -> Result<Vec<Vec<u8>>, Error> {
    open_optional(&dir.join("events.jsonl"))?.map_or_else(
        || Ok(Vec::new()),
        |file| event_history::finish_transport_lines(&file),
    )
}

pub(crate) fn append_skill_telemetry(dir: &Path, record: &impl Serialize) -> Result<(), Error> {
    let path = dir.join("skills-telemetry.jsonl");
    platform::check_directory(dir)?;
    fs::create_dir_all(dir)?;
    let guard = StateLock::acquire(dir, LockOptions::default())?;
    check_log(&path, None)?;
    let raw = to_raw_value(record).map_err(|_| Error::Event)?;
    let line = event_json(&raw, 0)? + "\n";
    guard.verify(dir)?;
    let mut log = platform::open_events(&path)?;
    log.seek(io::SeekFrom::End(0))?;
    log.write_all(line.as_bytes())?;
    log.sync_all()?;
    guard.sync_directory()?;
    Ok(())
}

// Python sorts keys recursively. Keep integers out of f64, including unknown event fields.
fn event_json(raw: &RawValue, depth: usize) -> Result<String, Error> {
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
                let value = event_json(value, depth + 1)?;
                items.push(format!("{key}: {value}"));
            }
            Ok(format!("{{{}}}", items.join(", ")))
        }
        b'[' => {
            let values: Vec<&RawValue> = serde_json::from_str(text).map_err(invalid)?;
            let items = values
                .into_iter()
                .map(|v| event_json(v, depth + 1))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(format!("[{}]", items.join(", ")))
        }
        b'"' => {
            let value: String = serde_json::from_str(text).map_err(invalid)?;
            serde_json::to_string(&value).map_err(invalid)
        }
        b'-' | b'0'..=b'9' if text.contains(['.', 'e', 'E']) => {
            let n: f64 = text.parse().map_err(|_| Error::Event)?;
            if !n.is_finite() {
                return Err(Error::Event);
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
