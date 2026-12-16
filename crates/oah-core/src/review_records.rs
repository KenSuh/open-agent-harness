//! Read-only task review evidence from `<state>/reviews/<task>`. This is the
//! task record store used by review summary and land, separate from skill review.

mod history;
pub mod manual_fix;
mod round_log;
mod shape;
pub mod summary;

use crate::Coded;
use crate::fsx::{Fingerprint, read_regular_optional};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const INDEX: &str = "index.jsonl";

#[cfg(target_os = "macos")]
pub(crate) fn valid_worker_round_append(bytes: &[u8], task: &str) -> bool {
    round_log::parse(Some(bytes), task).is_ok_and(|rows| {
        rows.iter().all(|row| {
            matches!(
                row["event"].as_str(),
                Some("reservation" | "dispatch" | "limit")
            )
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Receipt,
    AttemptStart,
    AttemptOutcome,
    AttemptHead,
}

impl Kind {
    fn wire(self) -> &'static str {
        match self {
            Self::Receipt => "receipt",
            Self::AttemptStart => "attempt-start",
            Self::AttemptOutcome => "attempt-outcome",
            Self::AttemptHead => "attempt-head",
        }
    }
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Entry {
    pub kind: Kind,
    pub name: String,
    pub digest: String,
    pub record: Value,
    pub line: Value,
}

/// Individually valid entries are retained for diagnostics even if the history
/// is damaged. An entry's verdict is a stored claim, not an approval decision.
#[derive(Debug, PartialEq)]
pub struct Records {
    task: String,
    entries: Vec<Entry>,
    round_log: Vec<Value>,
    round_log_invalid: bool,
    problems: Vec<String>,
    history_digests: HashMap<String, String>,
}

struct Capture {
    records: Records,
    index: Option<Vec<u8>>,
    rounds: Option<Vec<u8>>,
    record_problem_count: usize,
    record_read_blocker: Option<&'static str>,
}

impl Records {
    pub fn task(&self) -> &str {
        &self.task
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn receipts(&self) -> impl DoubleEndedIterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == Kind::Receipt)
    }

    pub fn round_log(&self) -> &[Value] {
        &self.round_log
    }

    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    /// Digest of the ordered history for this base. Damaged or incomplete
    /// evidence has no history digest. An empty history is valid input.
    pub fn history_digest(&self, base: &str) -> Option<String> {
        (self.problems.is_empty() && shape::valid_sha(base)).then(|| {
            self.history_digests
                .get(base)
                .cloned()
                .unwrap_or_else(|| digest(b"[]"))
        })
    }
}

#[derive(Debug)]
pub enum ReadError {
    InvalidTask(String),
    UnsafePath(PathBuf),
    Storage { path: PathBuf, error: io::Error },
}

impl Coded for ReadError {
    fn code(&self) -> &'static str {
        match self {
            Self::InvalidTask(_) => "OAH_TASK_INVALID",
            Self::UnsafePath(_) => "OAH_RUN_PATH_UNSAFE",
            Self::Storage { .. } => "OAH_STATE_IO",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::InvalidTask(task) => {
                format!("task {task:?} must match [A-Za-z0-9][A-Za-z0-9._-]{{0,63}}")
            }
            Self::UnsafePath(path) => format!("{} is linked or is not a directory", path.display()),
            Self::Storage { path, error } => format!("cannot read {}: {error}", path.display()),
        }
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for ReadError {}

/// Reads the index, its referenced files and the saved round log without
/// creating or repairing any state. The supplied state root is trusted. As
/// with the released reader, this is not a lock or a transactional snapshot.
pub fn load(state: &Path, task: &str) -> Result<Records, ReadError> {
    Ok(capture(state, task)?.records)
}

fn capture(state: &Path, task: &str) -> Result<Capture, ReadError> {
    capture_ignoring_unindexed(state, task, &[])
}

fn capture_ignoring_unindexed(
    state: &Path,
    task: &str,
    owned: &[&str],
) -> Result<Capture, ReadError> {
    if !crate::intent::valid_id(task) {
        return Err(ReadError::InvalidTask(task.into()));
    }
    let mut captured = Capture {
        records: Records {
            task: task.into(),
            entries: Vec::new(),
            round_log: Vec::new(),
            round_log_invalid: false,
            problems: Vec::new(),
            history_digests: HashMap::new(),
        },
        index: None,
        rounds: None,
        record_problem_count: 0,
        record_read_blocker: None,
    };
    let root = match state.canonicalize() {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(captured),
        Err(error) => return Err(storage(state, error)),
    };
    let reviews = root.join("reviews");
    let folder = reviews.join(task);
    if !directory(&reviews)? || !directory(&folder)? {
        return Ok(captured);
    }

    let records = &mut captured.records;
    let index = read_file(&folder, INDEX);
    if index.is_err() {
        captured.record_read_blocker = Some(read_blocker(&folder.join(INDEX)));
    }
    let lines = match index.and_then(|bytes| {
        captured.index = bytes;
        captured
            .index
            .as_deref()
            .map(jsonl)
            .transpose()
            .map(Option::unwrap_or_default)
    }) {
        Ok(lines) => lines,
        Err(error) => {
            records
                .problems
                .push(format!("{INDEX} cannot be read ({error})"));
            Vec::new()
        }
    };
    let mut seen = HashSet::new();
    for (offset, line) in lines.into_iter().enumerate() {
        match read_entry(&folder, task, offset + 1, line, &mut seen) {
            Ok(entry) => records.entries.push(entry),
            Err(problem) => {
                captured.record_read_blocker = captured.record_read_blocker.or(problem.blocker);
                records.problems.push(problem.message);
            }
        }
    }

    let rounds: Vec<_> = records
        .receipts()
        .map(|entry| entry.record["round"].as_u64().unwrap())
        .collect();
    if rounds.iter().copied().ne(1..=rounds.len() as u64) {
        records.problems.push(format!(
            "the indexed receipt rounds are {rounds:?}, not R1..R{} in order",
            rounds.len()
        ));
    }
    let children: Vec<_> = fs::read_dir(&folder)
        .and_then(|items| {
            items
                .map(|item| item.map(|child| child.file_name()))
                .collect()
        })
        .map_err(|error| storage(&folder, error))?;
    let mut unindexed: Vec<_> = children
        .iter()
        .filter_map(|name| name.to_str())
        .filter(|&name| {
            shape::name(name).is_some() && !seen.contains(name) && !owned.contains(&name)
        })
        .collect();
    unindexed.sort_unstable();
    for name in unindexed {
        records.problems.push(format!(
            "{name} is not listed in {INDEX}: a write was interrupted or the file was added by hand"
        ));
    }

    records.history_digests = history::validate(&records.entries, &mut records.problems);
    captured.record_problem_count = records.problems.len();
    match read_file(&folder, round_log::LOG).and_then(|bytes| {
        captured.rounds = bytes;
        round_log::parse(captured.rounds.as_deref(), task)
    }) {
        Ok(log) => {
            round_log::check_receipts(&log, &records.entries, &mut records.problems);
            records.round_log = log;
        }
        Err(problem) => {
            records.round_log_invalid = true;
            records.problems.push(round_log::invalid(&problem));
        }
    }
    Ok(captured)
}

struct EntryProblem {
    message: String,
    blocker: Option<&'static str>,
}

impl From<String> for EntryProblem {
    fn from(message: String) -> Self {
        Self {
            message,
            blocker: None,
        }
    }
}

fn read_blocker(path: &Path) -> &'static str {
    if fs::symlink_metadata(path).is_ok_and(|meta| manual_fix::linked(&meta)) {
        "OAH_RUN_PATH_UNSAFE"
    } else {
        "OAH_STATE_IO"
    }
}

fn read_entry(
    folder: &Path,
    task: &str,
    number: usize,
    line: Value,
    seen: &mut HashSet<String>,
) -> Result<Entry, EntryProblem> {
    let (Some(kind), Some(name), Some(expected)) = (
        line["kind"].as_str(),
        line["name"].as_str(),
        line["digest"].as_str(),
    ) else {
        return Err(format!("{INDEX} line {number} is not a review record line").into());
    };
    if !shape::is_digest(expected)
        || !matches!(
            kind,
            "receipt" | "attempt-start" | "attempt-outcome" | "attempt-head"
        )
    {
        return Err(format!("{INDEX} line {number} is not a review record line").into());
    }
    let (parsed, ident) = shape::name(name)
        .ok_or_else(|| format!("{INDEX} line {number}: {name:?} is not a review record name"))?;
    if kind != parsed.wire() {
        return Err(format!("{INDEX} line {number} calls {name} a {kind} record").into());
    }
    if !seen.insert(name.into()) {
        return Err(format!("{INDEX} lists {name} more than once").into());
    }
    let bytes = read_file(folder, name)
        .map_err(|error| EntryProblem {
            message: format!("{name} cannot be read ({error})"),
            blocker: Some(read_blocker(&folder.join(name))),
        })?
        .ok_or_else(|| format!("{name} is listed in {INDEX} but the file is missing"))?;
    let record = serde_json::from_slice(&bytes);
    if digest(&bytes) != expected {
        return Err(EntryProblem {
            message: format!(
                "{name} no longer matches its indexed digest {expected}; it was changed after publication"
            ),
            blocker: record.is_err().then_some("OAH_STATE_CORRUPT"),
        });
    }
    let record: Value = record.map_err(|_| EntryProblem {
        message: format!("{name} is not UTF-8 JSON"),
        blocker: Some("OAH_STATE_CORRUPT"),
    })?;
    shape::check_record(&record, parsed, ident, task)
        .map_err(|why| format!("{name} is not a valid {kind} record: {why}"))?;
    for field in [
        "round",
        "series_round",
        "base",
        "head",
        "verdict",
        "outcome",
    ] {
        if line.get(field).is_some_and(|value| *value != record[field]) {
            return Err(format!("{INDEX} disagrees with {name} on {field}").into());
        }
    }
    Ok(Entry {
        kind: parsed,
        name: name.into(),
        digest: expected.into(),
        record,
        line,
    })
}

fn storage(path: &Path, error: io::Error) -> ReadError {
    ReadError::Storage {
        path: path.into(),
        error,
    }
}

fn directory(path: &Path) -> Result<bool, ReadError> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(storage(path, error)),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(ReadError::UnsafePath(path.into()));
        }
    }
    if !metadata.is_dir() {
        return Err(ReadError::UnsafePath(path.into()));
    }
    Ok(true)
}

fn read_file(folder: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
    // Recheck both components before opening each file. The file helper also
    // refuses final links, reparse points and non-regular files.
    let reviews = folder.parent().expect("task directory has a parent");
    for path in [reviews, folder] {
        if !directory(path).map_err(|error| error.to_string())? {
            return Err(format!("{} disappeared", path.display()));
        }
    }
    read_regular_optional(&folder.join(name))
        .map(|file| file.map(|(bytes, _)| bytes))
        .map_err(|error| error.to_string())
}

fn jsonl(bytes: &[u8]) -> Result<Vec<Value>, String> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let Some(payload) = bytes.strip_suffix(b"\n") else {
        return Err("incomplete final event line (missing newline)".into());
    };
    payload
        .split(|&byte| byte == b'\n')
        .enumerate()
        .map(
            |(index, line)| match serde_json::from_slice::<Value>(line) {
                Ok(value) if value.is_object() => Ok(value),
                _ => Err(format!("line {} is not a UTF-8 JSON object", index + 1)),
            },
        )
        .collect()
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", Fingerprint::of(bytes).to_hex())
}
