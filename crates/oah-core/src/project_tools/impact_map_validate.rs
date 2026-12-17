//! Judge a single checked read of an OAH 1.7.14 map. Acquisition supplies the
//! byte limit and the current manifest for the same worktree and tool.
//!
//! The shared decoder bounds nesting to 64 containers and refuses malformed
//! UTF-8/JSON, lone surrogates, nonfinite numbers, and integers outside i64/u64.
//! Within the two digested objects, the released writer emits integers, not
//! floats. Refuse floats there: Python's shortest decimal spelling can differ
//! from Rust's on ties. In particular, a rounded integer must never pass a
//! digest check. CPython can read integers up to its digit limit, nonfinite
//! numbers and inputs deeper than this profile. Its decoder also accepts lone
//! surrogate escapes, but encoding those as UTF-8 for a digest fails.
//! A container in the stored head slot is refused when composing a head-moved
//! diagnostic. Status requires string identity and well-formed coverage fields.

use super::canonical_json::{canonical, sha256_hex};
use super::wiki_state_decode::decode_state_record;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

const ROOT_ORDER: &[(&str, &str)] = &[
    ("worktree", "worktree changed"),
    ("head", "HEAD moved"),
    ("index", "index changed"),
    ("ledgers", "ledgers changed"),
    ("config", "config changed"),
    ("dirty", "working tree changed"),
    ("untracked", "working tree changed"),
    ("excluded_paths", "excluded inputs changed"),
];
const REF_ORDER: &[(&str, &str)] = &[
    ("worktree", "worktree changed"),
    ("ref", "default branch changed"),
    ("head", "default branch moved"),
];
const LIST_LIMIT: usize = 100;
const WARNING_LIMIT: usize = 20;
const WARNING_CHARS: usize = 500;

#[derive(Clone, Copy)]
pub(super) enum ManifestKind {
    Worktree,
    DefaultBranch,
}

impl ManifestKind {
    fn order(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Worktree => ROOT_ORDER,
            Self::DefaultBranch => REF_ORDER,
        }
    }
}

pub(super) struct ExpectedManifest<'a> {
    values: &'a Map<String, Value>,
    kind: ManifestKind,
    head: &'a str,
    tool: &'a str,
}

impl<'a> ExpectedManifest<'a> {
    pub(super) fn new(values: &'a Map<String, Value>, kind: ManifestKind) -> Option<Self> {
        let head = values.get("head")?.as_str()?;
        let tool = values.get("tool")?.as_str()?;
        values.get("worktree")?.as_str()?;
        if matches!(kind, ManifestKind::DefaultBranch) {
            values.get("ref")?.as_str()?;
        }
        kind.order()
            .iter()
            .all(|(key, _)| values.contains_key(*key))
            .then_some(Self {
                values,
                kind,
                head,
                tool,
            })
    }
}

pub(super) enum MapRead<'a> {
    Missing,
    Unreadable,
    Bytes(&'a [u8]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Missing,
    Unreadable,
    OlderFormat,
    ToolChanged,
    DigestMismatch,
    OtherWorktree,
    Changed(String),
    Fresh,
}

impl Decision {
    pub fn reason(&self) -> &str {
        match self {
            Self::Missing => "missing",
            Self::Unreadable => "unreadable",
            Self::OlderFormat => "older map format",
            Self::ToolChanged => "tool changed",
            Self::DigestMismatch => "result digest mismatch",
            Self::OtherWorktree => "worktree changed",
            Self::Changed(reason) => reason,
            Self::Fresh => "",
        }
    }
}

pub(super) struct Judgment {
    decision: Decision,
    pub(super) stored: Option<Value>,
    kind: ManifestKind,
}

impl Judgment {
    pub(super) fn decision(&self) -> &Decision {
        &self.decision
    }

    pub(super) fn has_stored(&self) -> bool {
        self.stored.is_some()
    }

    /// Worktree query and database graph can show stale data. The released
    /// default-branch reader requires a fresh map for output.
    pub(super) fn output(&self) -> Option<&Value> {
        match (&self.decision, self.kind) {
            (Decision::Changed(_), ManifestKind::DefaultBranch) => None,
            _ => self.reusable_stored(),
        }
    }

    fn reusable_stored(&self) -> Option<&Value> {
        match self.decision {
            Decision::Fresh | Decision::Changed(_) => self.stored.as_ref(),
            Decision::Missing
            | Decision::Unreadable
            | Decision::OlderFormat
            | Decision::ToolChanged
            | Decision::DigestMismatch
            | Decision::OtherWorktree => None,
        }
    }

    /// v2 covers data and manifest with digests. The input keys used for an
    /// incremental refresh have the release's envelope checks.
    pub(super) fn incremental(&self) -> Option<(&Value, &Map<String, Value>)> {
        let stored = self.reusable_stored()?;
        Some((stored.get("data")?, stored.get("inputs")?.as_object()?))
    }

    /// Status also reports stale metadata for a tool, digest or worktree
    /// mismatch. It uses this snapshot for both identity and coverage.
    pub(super) fn status_summary(&self) -> Option<StatusSummary<'_>> {
        summarize(self.stored.as_ref()?)
    }
}

pub(super) fn validate(
    read: MapRead<'_>,
    expected: ExpectedManifest<'_>,
    limit: usize,
) -> Judgment {
    let judgment = |decision| Judgment {
        decision,
        stored: None,
        kind: expected.kind,
    };
    let bytes = match read {
        MapRead::Missing => return judgment(Decision::Missing),
        MapRead::Unreadable => return judgment(Decision::Unreadable),
        MapRead::Bytes(bytes) => bytes,
    };
    let Ok(stored) = decode_state_record(bytes, limit) else {
        return judgment(Decision::Unreadable);
    };
    let decision = judge(&stored, &expected);
    let stored = match decision {
        Decision::Missing | Decision::Unreadable | Decision::OlderFormat => None,
        Decision::Fresh
        | Decision::Changed(_)
        | Decision::OtherWorktree
        | Decision::ToolChanged
        | Decision::DigestMismatch => Some(stored),
    };
    Judgment {
        decision,
        stored,
        kind: expected.kind,
    }
}

fn judge(stored: &Value, expected: &ExpectedManifest<'_>) -> Decision {
    let Some(data @ Value::Object(_)) = stored.get("data") else {
        return Decision::Unreadable;
    };
    let manifest = &stored["manifest"];
    if stored["schema"].as_f64() != Some(2.0)
        || !manifest.is_object()
        || !stored["inputs"].is_object()
    {
        return Decision::OlderFormat;
    }
    if stored["tool"].as_str() != Some(expected.tool)
        || manifest["tool"].as_str() != Some(expected.tool)
    {
        return Decision::ToolChanged;
    }
    for (value, key) in [(data, "result"), (manifest, "manifest_digest")] {
        let Some(digest) = canonical_digest(value) else {
            return Decision::Unreadable;
        };
        if stored[key].as_str() != Some(digest.as_str()) {
            return Decision::DigestMismatch;
        }
    }
    compare_manifest(manifest, expected).unwrap_or(Decision::Unreadable)
}

fn compare_manifest(manifest: &Value, expected: &ExpectedManifest<'_>) -> Option<Decision> {
    for &(key, reason) in expected.kind.order() {
        if manifest[key] == expected.values[key] {
            continue;
        }
        return Some(match key {
            "worktree" => Decision::OtherWorktree,
            "head" => {
                let now = match expected.kind {
                    ManifestKind::Worktree => "HEAD",
                    ManifestKind::DefaultBranch => "fetched",
                };
                let head = head_prefix(&manifest["head"])?;
                let current: String = expected.head.chars().take(12).collect();
                Decision::Changed(format!("{reason} (map {head}, {now} {current})"))
            }
            _ => Decision::Changed(reason.to_owned()),
        });
    }
    Some(Decision::Fresh)
}

fn head_prefix(head: &Value) -> Option<String> {
    Some(match head {
        Value::String(head) => head.chars().take(12).collect(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(head) => head.to_string().chars().take(12).collect(),
        Value::Array(_) | Value::Object(_) => return None,
    })
}

pub(super) fn canonical_digest(value: &Value) -> Option<String> {
    integer_numbers(value).then(|| sha256_hex(canonical(value).as_bytes()))
}

fn integer_numbers(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.is_i64() || number.is_u64(),
        Value::Array(items) => items.iter().all(integer_numbers),
        Value::Object(map) => map.values().all(integer_numbers),
        _ => true,
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct StatusSummary<'a> {
    pub(super) commit: &'a str,
    pub(super) updated_at: Option<&'a str>,
    pub(super) files: Option<usize>,
    manifest: &'a str,
    tool: &'a str,
    result: &'a str,
    pub(super) dirty: usize,
    pub(super) untracked: usize,
    pub(super) includes_uncommitted: bool,
    excluded_paths: Vec<&'a str>,
    pub(super) excluded_total: usize,
    pub(super) sql_unparsed: usize,
    warnings: Vec<String>,
}

pub(super) fn summarize(stored: &Value) -> Option<StatusSummary<'_>> {
    let manifest = &stored["manifest"];
    let data = &stored["data"];
    let commit = manifest["head"].as_str()?;
    let same_identity = stored["commit"].as_str() == Some(commit);
    let count = |key| match manifest.get(key).filter(|_| same_identity) {
        Some(Value::Array(values)) => values.len(),
        Some(Value::Object(values)) => values.len(),
        _ => 0,
    };
    let dirty = count("dirty");
    let untracked = count("untracked");
    let excluded = match data.get("excluded_paths") {
        None => BTreeSet::new(),
        Some(Value::Array(items)) => items.iter().map(Value::as_str).collect::<Option<_>>()?,
        _ => return None,
    };
    let sql = match &data["db"] {
        Value::Null => &[][..],
        Value::Object(db) => match db.get("unparsed") {
            None => &[][..],
            Some(Value::Array(items)) => items.as_slice(),
            _ => return None,
        },
        _ => return None,
    };
    Some(StatusSummary {
        commit,
        updated_at: stored["updated_at"].as_str().filter(|_| same_identity),
        files: data["files"]
            .as_object()
            .filter(|_| same_identity)
            .map(Map::len),
        manifest: stored["manifest_digest"].as_str()?,
        tool: stored["tool"].as_str()?,
        result: stored["result"].as_str()?,
        dirty,
        untracked,
        includes_uncommitted: dirty != 0 || untracked != 0,
        excluded_paths: excluded.iter().copied().take(LIST_LIMIT).collect(),
        excluded_total: excluded.len(),
        sql_unparsed: sql.len(),
        warnings: warnings(&excluded, sql)?,
    })
}

fn warnings(excluded: &BTreeSet<&str>, sql: &[Value]) -> Option<Vec<String>> {
    let mut warnings = Vec::new();
    if !excluded.is_empty() {
        let paths = excluded
            .iter()
            .enumerate()
            .flat_map(|(index, path)| [if index == 0 { "" } else { ", " }, *path]);
        warnings.push(clip(
            ["OAH_IMPACT_INCOMPLETE: incomplete coverage; excluded symlink inputs: "]
                .into_iter()
                .chain(paths)
                .chain(["; replace these symlinks with regular repository files and run oah impact refresh"]),
        ));
    }
    for region in sql.iter().take(WARNING_LIMIT - warnings.len()) {
        let file = region["file"].as_str()?;
        let line = region["line"].as_number()?.to_string();
        let reason = region["reason"].as_str()?;
        warnings.push(clip([
            "OAH_IMPACT_SQL_UNPARSED: ",
            file,
            ":",
            &line,
            ": ",
            reason,
            "; review this SQL region manually for dependencies before selecting checks",
        ]));
    }
    Some(warnings)
}

fn clip<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut chars = parts.into_iter().flat_map(str::chars);
    let mut text: String = chars.by_ref().take(WARNING_CHARS).collect();
    if chars.next().is_some() {
        text.pop();
        text.push('…');
    }
    text
}
