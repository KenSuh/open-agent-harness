use std::collections::HashSet;

use serde_json::Value;
use serde_json::value::RawValue;

use super::super::design_events::{exact, identity, valid};
use super::{digest, member};
use crate::lease_document::validation::{digest as sha256, lower_hex};

const REQUIRED: &[&str] = &[
    "version",
    "repo_common_identity",
    "root_digest",
    "task_identity",
    "task_basis_digest",
    "run",
    "epoch",
    "profile",
    "h0",
    "index",
    "view",
    "manifest",
    "data_dir",
    "roster",
    "policy_sha256",
    "nonce",
    "continuity",
    "boot",
    "live_root",
];
const INDEX: &str = "managed-design-transport-index";

pub(super) fn valid_origin(record: &Value, raw: &RawValue, task: &Value) -> bool {
    let Some(fields) = record.as_object() else {
        return false;
    };
    let task_identity = &record["task_identity"];
    if !REQUIRED.iter().all(|key| fields.contains_key(*key))
        || !fields.keys().all(|key| {
            REQUIRED.contains(&key.as_str()) || matches!(key.as_str(), "retirement" | "live_roots")
        })
        || record["version"].as_u64() != Some(1)
        || identity(task_identity).is_err()
        || &task_identity["task_id"] != task
        || record["run"].as_str().is_none_or(str::is_empty)
        || ![
            "repo_common_identity",
            "root_digest",
            "task_basis_digest",
            "live_root",
        ]
        .iter()
        .all(|key| valid(&record[key], sha256))
        || !["manifest", "nonce"]
            .iter()
            .all(|key| valid(&record[key], |s| lower_hex(s, 64)))
        || record["data_dir"] != ".oah-design-data"
        || !exact(&record["index"], &["roster_absent"])
        || !matches!(record["index"]["roster_absent"].as_f64(), Some(1.0))
            && record["index"]["roster_absent"] != true
        || !["epoch", "profile", "h0", "view", "continuity", "boot"]
            .iter()
            .all(|key| record[key].is_object())
        || !bounded(record)
    {
        return false;
    }
    let retirement = fields.get("retirement");
    fields
        .get("live_roots")
        .is_none_or(|roots| live_roots(roots, retirement.is_some()))
        && retirement.is_none_or(|value| valid_retirement(value, raw, record))
        && roster(
            &record["roster"],
            record["manifest"].as_str().expect("validated manifest"),
        )
}

fn bounded(record: &Value) -> bool {
    let mut stack = vec![(record, 0)];
    let mut nodes = 0;
    while let Some((value, depth)) = stack.pop() {
        nodes += 1;
        if depth > 64 || nodes > 65_536 {
            return false;
        }
        match value {
            Value::Array(items) => stack.extend(items.iter().map(|item| (item, depth + 1))),
            Value::Object(fields) => stack.extend(fields.values().map(|item| (item, depth + 1))),
            _ => (),
        }
    }
    true
}

fn live_roots(value: &Value, retirement: bool) -> bool {
    const ROLES: &[&str] = &[
        "holder-worktree",
        "git-common-dir",
        "state-dir",
        "receiving-root",
        "snapshot-parent",
        "receiving-git-common",
    ];
    let required = if retirement { ROLES } else { &ROLES[..4] };
    let Some(roots) = value["roots"].as_array() else {
        return false;
    };
    let mut roles = HashSet::new();
    exact(value, &["version", "profile", "roots"])
        && value["version"].as_u64() == Some(1)
        && matches!(
            value["profile"].as_str(),
            Some("posix-no-link-handles-v1" | "windows-no-reparse-handles-v1")
        )
        && (1..=6).contains(&roots.len())
        && roots.iter().all(|root| {
            exact(root, &["roles", "path_digest", "anchor_digest"])
                && valid(&root["path_digest"], sha256)
                && valid(&root["anchor_digest"], sha256)
                && root["roles"].as_array().is_some_and(|items| {
                    !items.is_empty()
                        && items.iter().all(|role| {
                            role.as_str()
                                .is_some_and(|role| required.contains(&role) && roles.insert(role))
                        })
                })
        })
        && roles.len() == required.len()
}

fn valid_retirement(value: &Value, raw: &RawValue, record: &Value) -> bool {
    let allocation = &value["descriptor"]["allocation"];
    exact(value, &["descriptor", "sha256", "pages_relative"])
        && allocation.is_object()
        && ["run", "task_identity", "task_basis_digest"]
            .iter()
            .all(|key| allocation[key] == record[key])
        && member(raw, "retirement")
            .and_then(|raw| member(raw, "descriptor"))
            .is_some_and(|descriptor| {
                Some(digest(descriptor).trim_start_matches("sha256:")) == value["sha256"].as_str()
            })
        && value["pages_relative"].as_array().is_some_and(|path| {
            (2..=8).contains(&path.len())
                && path[0] == "design-retirement"
                && path.iter().all(|part| {
                    part.as_str().is_some_and(|part| {
                        !matches!(part, "" | "." | "..") && !part.contains(['/', '\\', '\0'])
                    })
                })
        })
}

fn roster(value: &Value, manifest: &str) -> bool {
    let Some(items) = value.as_array() else {
        return false;
    };
    let mut names = HashSet::new();
    (1..=513).contains(&items.len())
        && items.iter().all(|item| {
            let Some(name) = item["name"]
                .as_str()
                .filter(|name| lower_hex(name.as_bytes(), 64))
            else {
                return false;
            };
            exact(item, &["name", "kind", "bytes", "sha256", "obligation"])
                && names.insert(name)
                && item["sha256"] == format!("sha256:{name}")
                && matches!(item["obligation"].as_str(), Some("whole" | "available"))
                && matches!(
                    item["kind"].as_str(),
                    Some(INDEX | "managed-design-portable-original" | "managed-design-saved-part")
                )
                && if name == manifest {
                    item["kind"] == INDEX && item["bytes"].is_null()
                } else {
                    item["bytes"]
                        .as_u64()
                        .is_some_and(|bytes| bytes <= 4 * 1024 * 1024)
                }
        })
        && names.contains(manifest)
}
