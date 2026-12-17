use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub mod report;

const PASSING: &[&str] = &["success", "neutral", "skipped"];
const CHECK_STATUSES: &[&str] = &[
    "queued",
    "in_progress",
    "completed",
    "waiting",
    "requested",
    "pending",
];
const CONCLUSIONS: &[&str] = &[
    "success",
    "neutral",
    "skipped",
    "failure",
    "cancelled",
    "timed_out",
    "action_required",
    "stale",
    "startup_failure",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CiInput {
    CheckRun {
        id: Option<u64>,
        name: Option<String>,
        head_sha: String,
        status: String,
        conclusion: Option<String>,
    },
    Status {
        id: Option<u64>,
        context: String,
        state: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CiResult {
    pub position: usize,
    pub kind: String,
    pub id: Option<u64>,
    pub name: Option<String>,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

pub fn ci_item(input: &CiInput, head: &str, position: usize) -> Option<CiResult> {
    match input {
        CiInput::Status { id, context, state } => {
            if context.is_empty()
                || !["success", "failure", "error", "pending"].contains(&state.as_str())
            {
                return None;
            }
            Some(CiResult {
                position,
                kind: "status".into(),
                id: valid_id(*id),
                name: Some(context.clone()),
                outcome: match state.as_str() {
                    "success" => "passed",
                    "pending" => "pending",
                    _ => "failed",
                }
                .into(),
                status: None,
                conclusion: None,
                state: Some(state.clone()),
            })
        }
        CiInput::CheckRun {
            id,
            name,
            head_sha,
            status,
            conclusion,
        } => {
            if head_sha != head
                || !CHECK_STATUSES.contains(&status.as_str())
                || conclusion
                    .as_ref()
                    .is_some_and(|c| !CONCLUSIONS.contains(&c.as_str()))
                || (status == "completed") != conclusion.is_some()
            {
                return None;
            }
            let outcome = if status != "completed" {
                "pending"
            } else if PASSING.contains(&conclusion.as_deref()?) {
                "passed"
            } else {
                "failed"
            };
            Some(CiResult {
                position,
                kind: "check-runs".into(),
                id: valid_id(*id),
                name: name.clone(),
                outcome: outcome.into(),
                status: Some(status.clone()),
                conclusion: conclusion.clone(),
                state: None,
            })
        }
    }
}

fn valid_id(id: Option<u64>) -> Option<u64> {
    id.filter(|value| *value > 0)
}

pub fn latest(results: &[CiResult]) -> Vec<CiResult> {
    let mut named: BTreeMap<(String, String), &CiResult> = BTreeMap::new();
    let mut unnamed = Vec::new();
    for item in results {
        if let Some(name) = &item.name {
            let key = (item.kind.clone(), name.clone());
            match named.get(&key) {
                Some(current) if current.id.unwrap_or(0) >= item.id.unwrap_or(0) => {}
                _ => {
                    named.insert(key, item);
                }
            }
        } else {
            unnamed.push(item);
        }
    }
    unnamed.extend(named.into_values());
    unnamed.sort_by_key(|item| item.position);
    unnamed.into_iter().cloned().collect()
}

pub fn ci_counts(results: &[CiResult], outcome: &str, head: &str, verb: &str) -> Vec<String> {
    let mut parts = Vec::new();
    for (kind, noun) in [
        ("check-runs", "CI check run(s)"),
        ("status", "commit status(es)"),
    ] {
        let positions: Vec<String> = results
            .iter()
            .filter(|item| item.kind == kind && item.outcome == outcome)
            .map(|item| item.position.to_string())
            .collect();
        if !positions.is_empty() {
            parts.push(format!(
                "{} {} {} for HEAD {} at positions {}",
                positions.len(),
                noun,
                verb,
                head.chars().take(12).collect::<String>(),
                positions.join(", ")
            ));
        }
    }
    parts
}

pub fn ci_digest(results: &[CiResult]) -> String {
    let mut identities: Vec<String> = latest(results)
        .iter()
        .map(|item| {
            let mut value = serde_json::json!({
                "kind": item.kind,
                "id": item.id,
                "name": item.name,
                "outcome": item.outcome,
            });
            if item.kind == "check-runs" {
                value["status"] = serde_json::json!(item.status);
                value["conclusion"] = serde_json::json!(item.conclusion);
            } else if item.kind == "status" {
                value["state"] = serde_json::json!(item.state);
            }
            python_ascii_object(&value)
        })
        .collect();
    identities.sort();
    let outer = format!(
        "[{}]",
        identities
            .iter()
            .map(|s| serde_json::to_string(s).expect("string serializes"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let digest = Sha256::digest(outer.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn python_ascii_object(value: &serde_json::Value) -> String {
    let object = value.as_object().expect("result object");
    let sorted: BTreeMap<&str, &serde_json::Value> = object
        .iter()
        .map(|(key, value)| (key.as_str(), value))
        .collect();
    let fields = sorted
        .into_iter()
        .map(|(key, value)| {
            format!(
                "{}: {}",
                serde_json::to_string(key).expect("key serializes"),
                python_ascii_value(value)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("{{{fields}}}")
}

fn python_ascii_value(value: &serde_json::Value) -> String {
    if let Some(text) = value.as_str() {
        let mut out = String::from("\"");
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\u{08}' => out.push_str("\\b"),
                '\u{0c}' => out.push_str("\\f"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c <= '\u{1f}' => out.push_str(&format!("\\u{:04x}", c as u32)),
                c if c <= '\u{7f}' => out.push(c),
                c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => {
                    let n = c as u32 - 0x10000;
                    out.push_str(&format!(
                        "\\u{:04x}\\u{:04x}",
                        0xd800 + (n >> 10),
                        0xdc00 + (n & 0x3ff)
                    ));
                }
            }
        }
        out.push('"');
        out
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: u64, name: Option<&str>, outcome: &str, position: usize) -> CiResult {
        CiResult {
            position,
            kind: "check-runs".into(),
            id: Some(id),
            name: name.map(str::to_owned),
            outcome: outcome.into(),
            status: Some(
                if outcome == "pending" {
                    "in_progress"
                } else {
                    "completed"
                }
                .into(),
            ),
            conclusion: if outcome == "pending" {
                None
            } else {
                Some(
                    if outcome == "passed" {
                        "success"
                    } else {
                        "failure"
                    }
                    .into(),
                )
            },
            state: None,
        }
    }

    #[test]
    fn validates_mixed_statuses_and_check_runs_and_head() {
        let head = "abcdef0123456789";
        assert_eq!(
            ci_item(
                &CiInput::Status {
                    id: Some(1),
                    context: "lint".into(),
                    state: "error".into()
                },
                head,
                1
            )
            .unwrap()
            .outcome,
            "failed"
        );
        assert_eq!(
            ci_item(
                &CiInput::Status {
                    id: Some(1),
                    context: "lint".into(),
                    state: "pending".into()
                },
                head,
                1
            )
            .unwrap()
            .outcome,
            "pending"
        );
        let good = CiInput::CheckRun {
            id: Some(2),
            name: Some("build".into()),
            head_sha: head.into(),
            status: "completed".into(),
            conclusion: Some("neutral".into()),
        };
        assert_eq!(ci_item(&good, head, 2).unwrap().outcome, "passed");
        let wrong = CiInput::CheckRun {
            id: Some(2),
            name: None,
            head_sha: "other".into(),
            status: "completed".into(),
            conclusion: Some("success".into()),
        };
        assert!(ci_item(&wrong, head, 2).is_none());
    }

    #[test]
    fn rejects_invalid_shapes_and_outcomes() {
        for status in ["", "unknown"] {
            let input = CiInput::CheckRun {
                id: Some(1),
                name: None,
                head_sha: "h".into(),
                status: status.into(),
                conclusion: None,
            };
            assert!(ci_item(&input, "h", 1).is_none());
        }
        let input = CiInput::CheckRun {
            id: Some(1),
            name: None,
            head_sha: "h".into(),
            status: "completed".into(),
            conclusion: None,
        };
        assert!(ci_item(&input, "h", 1).is_none());
        let status = CiInput::Status {
            id: Some(1),
            context: "".into(),
            state: "success".into(),
        };
        assert!(ci_item(&status, "h", 1).is_none());
    }

    #[test]
    fn empty_check_names_are_valid_and_ids_cover_full_u64() {
        let empty = CiInput::CheckRun {
            id: Some(u64::MAX),
            name: Some(String::new()),
            head_sha: "h".into(),
            status: "completed".into(),
            conclusion: Some("success".into()),
        };
        let parsed = ci_item(&empty, "h", 1).unwrap();
        assert_eq!(parsed.name.as_deref(), Some(""));
        assert_eq!(parsed.id, Some(u64::MAX));
        let result = ci_item(&empty, "h", 1).unwrap();
        assert_eq!(latest(&[result]).len(), 1);
    }

    #[test]
    fn latest_keeps_highest_id_and_unnamed_in_position_order() {
        let input = vec![
            run(2, Some("dup"), "failed", 1),
            run(3, None, "pending", 2),
            run(9, Some("dup"), "passed", 3),
            run(4, Some("other"), "passed", 4),
        ];
        let latest = latest(&input);
        assert_eq!(
            latest.iter().map(|item| item.position).collect::<Vec<_>>(),
            [2, 3, 4]
        );
        assert_eq!(latest[1].id, Some(9));
    }

    #[test]
    fn digest_ignores_order_and_positions_and_escapes_unicode() {
        let a = run(1, Some("雪 🚀"), "passed", 1);
        let b = run(2, None, "failed", 2);
        assert_eq!(
            ci_digest(&[a.clone(), b.clone()]),
            ci_digest(&[b, a.clone()])
        );
        assert_eq!(
            ci_digest(&[a]),
            "97c7474fc5e4deccb7794d75199bb4f8fa253446556b91349497ee570a6f5158"
        );
        let pending_run = ci_item(
            &CiInput::CheckRun {
                id: Some(4),
                name: None,
                head_sha: "h".into(),
                status: "in_progress".into(),
                conclusion: None,
            },
            "h",
            1,
        )
        .unwrap();
        assert_eq!(
            ci_digest(&[pending_run]),
            "0ad483a908e682a8c9958ee5d7dfe8e02b69426995a6bd689f5ffb833a839e59"
        );
        let status = ci_item(
            &CiInput::Status {
                id: Some(5),
                context: "ctx".into(),
                state: "pending".into(),
            },
            "h",
            1,
        )
        .unwrap();
        assert_eq!(
            ci_digest(&[status]),
            "533a51cff2a7f957a9249f283d1100664703781566b5abc810cb7046f18ed668"
        );
    }

    #[test]
    fn counts_format_positions_and_head_prefix() {
        let results = [run(1, None, "failed", 2), run(2, None, "pending", 5)];
        assert_eq!(
            ci_counts(&results, "failed", "abcdefghijklmnop", "failed"),
            ["1 CI check run(s) failed for HEAD abcdefghijkl at positions 2"]
        );
    }
}
