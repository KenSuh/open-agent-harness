//! Text structure of a gate ledger, matching Python's `packet.check_gates`.
//!
//! Lines split on LF after newline normalization. Whitespace follows the
//! CPython 3.14 profile used by the intent parser. Rust text represents Unicode
//! scalar values, so Python strings containing lone surrogates are out of scope.

use crate::intent::normalize_newlines;
use std::collections::HashMap;

const FIELDS: [&str; 3] = ["CHECK", "EXPECT", "EVIDENCE"];

/// Return structural issues in display order. Field contents are opaque.
pub fn check_gates(text: &str) -> Vec<String> {
    let mut issues = Vec::new();
    let mut gates = HashMap::new();
    let mut gate_order = Vec::new();
    let mut current = None;
    let mut abandons = Vec::new();

    let normalized = normalize_newlines(text);
    for (index, line) in normalized.split('\n').enumerate() {
        let number = index + 1;
        if let Some(header) = line.strip_prefix("- [") {
            current = gate_header_id(header);
            if let Some(id) = current {
                // A duplicate replaces the counts but keeps the ID's first position.
                if gates.insert(id, [0; FIELDS.len()]).is_some() {
                    issues.push(format!("line {number}: {id} is used more than once"));
                } else {
                    gate_order.push(id);
                }
            } else {
                issues.push(format!(
                    "line {number}: a gate line looks like '- [ ] G1: <result>' or '- [x] G1: <result>'"
                ));
            }
            continue;
        }

        let body = line.trim_start_matches(python_space);
        if let Some(abandon) = body.strip_prefix("ABANDON:") {
            if let Some(id) = abandon_id(abandon) {
                abandons.push((number, id));
            } else {
                issues.push(format!("line {number}: write 'ABANDON: G<n> <reason>'"));
            }
            continue;
        }

        if body.len() < line.len()
            && let Some((name, _)) = body.split_once(':')
            && let Some(field) = FIELDS.iter().position(|&candidate| candidate == name)
        {
            if let Some(counts) = current.and_then(|id| gates.get_mut(id)) {
                counts[field] += 1;
            } else {
                issues.push(format!(
                    "line {number}: {name} appears before any gate line"
                ));
            }
        }
    }

    if gates.is_empty() {
        issues.push("no gate lines ('- [ ] G1: <result>')".into());
    }
    for id in gate_order {
        for (name, count) in FIELDS.into_iter().zip(gates[id]) {
            if count != 1 {
                issues.push(format!(
                    "{id} has {count} {name} lines; it needs exactly one"
                ));
            }
        }
    }
    for (number, id) in abandons {
        if !gates.contains_key(id) {
            issues.push(format!(
                "line {number}: ABANDON names {id}, which is not a gate"
            ));
        }
    }
    issues
}

fn gate_header_id(header: &str) -> Option<&str> {
    let (id, result) = header
        .strip_prefix([' ', 'x', 'X'])?
        .strip_prefix("] ")?
        .split_once(':')?;
    (valid_id(id) && !result.trim_start_matches(python_space).is_empty()).then_some(id)
}

fn abandon_id(body: &str) -> Option<&str> {
    let (id, reason) = body
        .trim_start_matches(python_space)
        .split_once(python_space)?;
    (valid_id(id) && !reason.trim_start_matches(python_space).is_empty()).then_some(id)
}

fn valid_id(id: &str) -> bool {
    matches!(id.as_bytes(), [b'G', b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit))
}

fn python_space(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\x1c'..='\x1f')
}
