use oah_core::land::{CiInput, CiResult, ci_counts, ci_digest, ci_item, latest};
use serde_json::{Value, json};
use std::io::{self, Read};

fn main() {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).expect("read rows");
    let rows: Vec<Value> = serde_json::from_str(&input).expect("rows are JSON");
    let mut results = Vec::<CiResult>::new();
    let mut normalized = Vec::new();
    for (index, entry) in rows.iter().enumerate() {
        let kind = entry["kind"].as_str().unwrap_or_default();
        let row = &entry["item"];
        let id = row["id"].as_u64();
        let item = match kind {
            "status" => {
                row["context"]
                    .as_str()
                    .zip(row["state"].as_str())
                    .map(|(context, state)| CiInput::Status {
                        id,
                        context: context.into(),
                        state: state.into(),
                    })
            }
            "check-runs" => {
                let name = if row["name"].is_null() {
                    Some(None)
                } else {
                    row["name"].as_str().map(|name| Some(name.to_owned()))
                };
                let conclusion = if row["conclusion"].is_null() {
                    Some(None)
                } else {
                    row["conclusion"]
                        .as_str()
                        .map(|value| Some(value.to_owned()))
                };
                name.zip(row["head_sha"].as_str())
                    .zip(row["status"].as_str())
                    .zip(conclusion)
                    .map(
                        |(((name, head_sha), status), conclusion)| CiInput::CheckRun {
                            id,
                            name,
                            head_sha: head_sha.into(),
                            status: status.into(),
                            conclusion,
                        },
                    )
            }
            _ => None,
        };
        let parsed = item
            .as_ref()
            .and_then(|item| ci_item(item, "head", index + 1));
        normalized.push(parsed.as_ref().map(|result| {
            if result.kind == "check-runs" {
                json!({"position": result.position, "kind": result.kind, "id": result.id, "name": result.name,
                    "outcome": result.outcome, "status": result.status, "conclusion": result.conclusion})
            } else {
                json!({"position": result.position, "kind": result.kind, "id": result.id, "name": result.name,
                    "outcome": result.outcome, "state": result.state})
            }
        }));
        if let Some(result) = parsed {
            results.push(result);
        }
    }
    let selected = latest(&results);
    let mut reversed = results.clone();
    reversed.reverse();
    println!(
        "{}",
        json!({
            "normalized": normalized,
            "latest_positions": selected.iter().map(|result| result.position).collect::<Vec<_>>(),
            "pending_counts": ci_counts(&selected, "pending", "head123456789", "are pending"),
            "failed_counts": ci_counts(&selected, "failed", "head123456789", "failed"),
            "digest": ci_digest(&results),
            "reversed_digest": ci_digest(&reversed),
        })
    );
}
