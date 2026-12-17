//! Public 1.7.14 evidence ledger grammar. Packet review has a separate, stricter
//! checklist contract in `packet_gates`. EXPECT syntax is validated by unlazy.

use crate::{fsx::Fingerprint, intent::python_printable};
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    pub id: String,
    pub title: String,
    pub checked: bool,
    /// Zero-based line index in the original ledger.
    pub line: usize,
    pub check: Option<String>,
    pub expect: Option<String>,
    pub cwd: Option<String>,
    pub evidence: Option<String>,
    pub evidence_line: Option<usize>,
    pub inputs: Option<Vec<String>>,
}

impl Gate {
    pub fn runnable(&self) -> bool {
        nonblank(&self.check) && nonblank(&self.expect)
    }

    pub fn definition(&self) -> Option<String> {
        definition_digest(
            self.check.as_deref(),
            self.expect.as_deref(),
            self.cwd.as_deref(),
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ledger {
    pub path: Option<PathBuf>,
    pub gates: Vec<Gate>,
    pub abandoned: BTreeMap<String, String>,
    pub errors: Vec<String>,
    pub owns: Vec<String>,
    /// Named CI checks associated with an ABANDON row, in the row's order.
    pub deferred: BTreeMap<String, Vec<String>>,
}

impl Ledger {
    pub fn gate(&self, id: &str) -> Option<&Gate> {
        self.gates.iter().find(|gate| gate.id == id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence {
    Pending,
    AutomaticCurrent,
    AutomaticStale,
    Human,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateState {
    Met,
    Unmet,
    UnmetNoEvidence,
    StaleUnmet,
    Abandoned,
}

impl GateState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Met => "met",
            Self::Unmet => "unmet",
            Self::UnmetNoEvidence => "unmet-no-evidence",
            Self::StaleUnmet => "stale-unmet",
            Self::Abandoned => "abandoned",
        }
    }
}

pub const MAX_AUTOMATIC_EVIDENCE_CHARS: usize = 900;
pub const MAX_CHECK_OUTPUT_BYTES: usize = 1024 * 1024;

pub fn sha256_text(text: &str) -> String {
    Fingerprint::of(text.as_bytes()).to_hex()
}

/// The unlazy definition digest, independent of machine, title and evidence.
pub fn definition_digest(
    check: Option<&str>,
    expect: Option<&str>,
    cwd: Option<&str>,
) -> Option<String> {
    let (check, expect) = (
        check.filter(|s| !s.is_empty())?,
        expect.filter(|s| !s.is_empty())?,
    );
    let payload = serde_json::to_string(&("unlazy.gate-definition", 1, check, expect, cwd))
        .expect("serializing strings and an integer");
    Some(sha256_text(&payload))
}

pub fn classify_evidence(gate: &Gate) -> Evidence {
    static SUCCESS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^ exit=0; EXPECT=matched; output-sha256=[a-f0-9]{64}; output-bytes=(0|[1-9][0-9]{0,6}); shell=.")
            .expect("valid auto-evidence pattern")
    });
    let evidence = gate.evidence.as_deref().unwrap_or_default();
    if evidence.is_empty() || evidence.eq_ignore_ascii_case("pending") {
        return Evidence::Pending;
    }
    if evidence.chars().count() <= MAX_AUTOMATIC_EVIDENCE_CHARS
        && let Some(digest) = gate.definition()
        && let Some(suffix) = evidence.strip_prefix(&format!(
            "automatic-evidence=v1; definition-sha256={digest};"
        ))
        && let Some(matched) = SUCCESS.captures(suffix)
        && matched[1]
            .parse::<usize>()
            .is_ok_and(|bytes| bytes <= MAX_CHECK_OUTPUT_BYTES)
    {
        return Evidence::AutomaticCurrent;
    }
    if evidence.starts_with("automatic-evidence=") || evidence.starts_with("exit=0; shell=") {
        Evidence::AutomaticStale
    } else {
        Evidence::Human
    }
}

pub fn gate_state(gate: &Gate, abandoned: &BTreeMap<String, String>) -> GateState {
    if abandoned.contains_key(&gate.id) {
        return GateState::Abandoned;
    }
    if !gate.checked {
        return GateState::Unmet;
    }
    match (gate.runnable(), classify_evidence(gate)) {
        (true, Evidence::AutomaticCurrent) | (false, Evidence::Human) => GateState::Met,
        (false, Evidence::Pending) => GateState::UnmetNoEvidence,
        _ => GateState::StaleUnmet,
    }
}

pub fn parse_ledger(path: &Path) -> Ledger {
    let mut ledger = match std::fs::read(path) {
        Ok(bytes) => parse_text(&String::from_utf8_lossy(&bytes)),
        Err(error) => {
            let reason = error.to_string();
            let reason = reason.split(" (os error ").next().unwrap_or(&reason);
            Ledger {
                errors: vec![format!("cannot read {}: {reason}", path.display())],
                ..Ledger::default()
            }
        }
    };
    ledger.path = Some(path.to_path_buf());
    ledger
}

pub fn parse_text(text: &str) -> Ledger {
    let mut ledger = Ledger::default();
    let mut ids = HashMap::new();
    let mut abandon_order = Vec::new();
    let mut current = None;
    let mut fence: Option<(u8, usize)> = None;

    for (index, line) in text.split_inclusive('\n').enumerate() {
        let line = line
            .strip_suffix('\n')
            .map_or(line, |line| line.strip_suffix('\r').unwrap_or(line));
        let number = index + 1;
        let error = |message: &str| format!("line {number}: {message}");
        let marker = fence_marker(line);
        if let Some((active, minimum)) = fence {
            if let Some((symbol, length, tail)) = marker
                && symbol == active
                && length >= minimum
                && tail.trim_matches([' ', '\t']).is_empty()
            {
                fence = None;
            }
            continue;
        }
        if let Some((symbol, length, tail)) = marker
            && length >= 3
            && (symbol != b'`' || !tail.contains('`'))
        {
            fence = Some((symbol, length));
            continue;
        }

        if let Some((checked, raw_title)) = gate_row(line) {
            let raw_title = raw_title.trim_matches(js_space);
            let title_token = raw_title.split(python_space).next().unwrap_or_default();
            let (id, title) =
                if let Some(id) = title_token.strip_suffix(':').filter(|id| !id.is_empty()) {
                    if !valid_id(id) {
                        ledger.errors.push(error(&format!("invalid gate id {id}")));
                    }
                    (
                        id.to_owned(),
                        raw_title[title_token.len()..].trim_matches(js_space),
                    )
                } else {
                    ledger
                        .errors
                        .push(error("gate needs an explicit ID followed by a colon"));
                    (format!("L{number}"), raw_title)
                };
            if title.is_empty() {
                ledger.errors.push(error("gate outcome is blank"));
            }
            if let Some(first) = ids.get(&id) {
                ledger.errors.push(error(&format!(
                    "duplicate gate id {id} (first declared on line {first})"
                )));
            } else {
                ids.insert(id.clone(), number);
            }
            current = Some(ledger.gates.len());
            ledger.gates.push(Gate {
                id,
                title: title.to_owned(),
                checked,
                line: index,
                check: None,
                expect: None,
                cwd: None,
                evidence: None,
                evidence_line: None,
                inputs: None,
            });
            continue;
        }

        let body = line.trim_start_matches(python_space);
        let indented = body.len() != line.len();
        if let Some((key, value)) = body.split_once(':') {
            let field = matches!(key, "CHECK" | "EXPECT" | "EVIDENCE" | "CWD");
            if indented && key == "ABANDON" {
                ledger.errors.push(error(
                    "indented ABANDON is not applied; start ABANDON at column 1",
                ));
                current = None;
                continue;
            }
            if !indented && field {
                ledger.errors.push(error(&format!(
                    "unindented {key} is not attached to a gate; indent attribute lines with spaces"
                )));
                current = None;
                continue;
            }
            if indented && field {
                if let Some(i) = current {
                    let gate = &mut ledger.gates[i];
                    let slot = match key {
                        "CHECK" => &mut gate.check,
                        "EXPECT" => &mut gate.expect,
                        "EVIDENCE" => {
                            gate.evidence_line = Some(index);
                            &mut gate.evidence
                        }
                        _ => &mut gate.cwd,
                    };
                    if slot
                        .replace(value.trim_matches(js_space).to_owned())
                        .is_some()
                    {
                        ledger
                            .errors
                            .push(error(&format!("duplicate {key} for gate {}", gate.id)));
                    }
                } else {
                    ledger
                        .errors
                        .push(error(&format!("orphan {key} is not attached to a gate")));
                }
                continue;
            }
            if indented
                && key == "OAH-INPUTS"
                && let Some(i) = current
            {
                let gate = &mut ledger.gates[i];
                let mut entries = Vec::new();
                let mut bad = Vec::new();
                for path in declared_paths(value) {
                    match normalize_path(path) {
                        Some(path) if !entries.contains(&path) => entries.push(path),
                        Some(_) => {}
                        None => bad.push(path),
                    }
                }
                if entries.is_empty() || !bad.is_empty() {
                    let bad = if bad.is_empty() {
                        "nothing".to_owned()
                    } else {
                        bad.join(", ")
                    };
                    ledger.errors.push(error(&format!(
                        "OAH-INPUTS needs repository-relative paths without '..' (got {bad})"
                    )));
                } else if gate.inputs.is_some() {
                    ledger
                        .errors
                        .push(error(&format!("duplicate OAH-INPUTS for gate {}", gate.id)));
                } else {
                    gate.inputs = Some(entries);
                }
                continue;
            }
            if !indented && key == "ABANDON" {
                let value = value.trim_start_matches(python_space);
                let split = value.find(python_space).unwrap_or(value.len());
                let id = value[..split].strip_suffix(':').unwrap_or(&value[..split]);
                let reason = value[split..]
                    .trim_start_matches(python_space)
                    .trim_matches(js_space);
                if id.is_empty() {
                    ledger
                        .errors
                        .push(error("ABANDON needs a gate id and reason"));
                } else if reason.is_empty() {
                    ledger
                        .errors
                        .push(error(&format!("ABANDON {id} needs a non-blank reason")));
                } else if ledger.abandoned.contains_key(id) {
                    ledger
                        .errors
                        .push(error(&format!("duplicate ABANDON for {id}")));
                } else {
                    ledger.abandoned.insert(id.to_owned(), reason.to_owned());
                    abandon_order.push(id);
                    if let Some(names) = reason.strip_prefix("ci-check:") {
                        match ci_checks(names) {
                            Ok(names) => {
                                ledger.deferred.insert(id.to_owned(), names);
                            }
                            Err(problem) => ledger
                                .errors
                                .push(error(&format!("ABANDON {id} ci-check: {problem}"))),
                        }
                    }
                }
                current = None;
                continue;
            }
            if !indented && key == "OWNS" {
                if ledger.gates.is_empty() {
                    let mut paths = declared_paths(value).peekable();
                    if paths.peek().is_none() {
                        ledger.errors.push(error("OWNS declares no paths"));
                    }
                    for path in paths {
                        if let Some(path) = normalize_path(path) {
                            ledger.owns.push(path);
                        } else {
                            ledger
                                .errors
                                .push(error(&format!("invalid OWNS path {path}")));
                        }
                    }
                } else {
                    ledger
                        .errors
                        .push(error("OWNS must appear before the first gate"));
                    current = None;
                }
                continue;
            }
        }
        if line.starts_with('#') || line.starts_with("- ") {
            current = None;
        }
    }

    if fence.is_some() {
        ledger.errors.push("unclosed fenced block".to_owned());
    }
    for gate in &ledger.gates {
        if nonblank(&gate.check) != nonblank(&gate.expect) {
            ledger.errors.push(format!(
                "gate {}: runnable gates require both non-blank CHECK and EXPECT",
                gate.id
            ));
        }
        if gate.check.as_deref() == Some("") || gate.expect.as_deref() == Some("") {
            ledger.errors.push(format!(
                "gate {}: CHECK and EXPECT cannot be blank",
                gate.id
            ));
        }
    }
    for id in abandon_order {
        if !ids.contains_key(id) {
            ledger
                .errors
                .push(format!("ABANDON references unknown gate {id}"));
        }
    }
    if ledger.gates.is_empty() {
        ledger
            .errors
            .push("ledger contains zero live gates".to_owned());
    }
    ledger
}

fn nonblank(value: &Option<String>) -> bool {
    value.as_ref().is_some_and(|value| !value.is_empty())
}

fn gate_row(line: &str) -> Option<(bool, &str)> {
    let line = line.strip_prefix("- [")?;
    let box_value = *line.as_bytes().first()?;
    if !matches!(box_value, b' ' | b'x' | b'X') {
        return None;
    }
    Some((box_value != b' ', line[1..].strip_prefix("] ")?))
}

fn valid_id(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn fence_marker(line: &str) -> Option<(u8, usize, &str)> {
    let marker = line.trim_start_matches(' ');
    let symbol = *marker.as_bytes().first()?;
    if line.len() - marker.len() > 3 || !matches!(symbol, b'`' | b'~') {
        return None;
    }
    let length = marker.bytes().take_while(|b| *b == symbol).count();
    Some((symbol, length, &marker[length..]))
}

fn declared_paths(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(',')
        .map(|s| s.trim_matches(python_space))
        .filter(|s| !s.is_empty())
}

fn normalize_path(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);
    if path.starts_with('/')
        || path.contains('\0')
        || matches!(path.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', b'/', ..])
    {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            ".." => return None,
            "" | "." => {}
            _ => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn ci_checks(mut remainder: &str) -> Result<Vec<String>, &'static str> {
    let mut names = Vec::new();
    while let Some((name, rest)) = remainder
        .trim_start_matches(python_space)
        .strip_prefix('"')
        .and_then(|value| value.split_once('"'))
        .filter(|(_, rest)| rest.is_empty() || rest.starts_with(python_space))
    {
        names.push(name);
        remainder = rest;
    }
    if names.is_empty() || remainder.trim_start_matches(js_space).starts_with('"') {
        return Err(concat!(
            "needs one or more check-run names, each in double quotes and followed by a ",
            "space or the end of the line, such as ci-check: \"test (windows-latest, 1/5)\""
        ));
    }
    if names
        .iter()
        .any(|name| name.trim_matches(js_space).is_empty() || !name.chars().all(python_printable))
    {
        return Err("has a blank check-run name or one with control characters");
    }
    let mut unique = HashSet::new();
    if names.iter().any(|name| !unique.insert(*name)) {
        return Err("names the same check run twice");
    }
    Ok(names.into_iter().map(str::to_owned).collect())
}

fn python_space(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\x1c'..='\x1f')
}

fn js_space(ch: char) -> bool {
    matches!(ch, '\t'..='\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}
