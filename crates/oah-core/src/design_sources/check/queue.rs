use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde_json::{Value, json};

use crate::review::json::{canonical, sha256_hex};

use super::{DateTime, ReadError, SourceSpec, TimeDelta, Utc, iso, timestamp};
use crate::design_sources::model::{hex_digest, version_one};

pub(super) const RUN_BUDGET: Duration = Duration::from_secs(1800);
const GRACE: Duration = Duration::from_secs(120);
const MAX_ENTRIES: usize = 1000;
const MAX_COUNTER: u64 = 1_000_000_000_000;

type Registry = BTreeMap<String, Option<SourceSpec>>;

pub(super) struct Queue(pub(super) Value);

impl Queue {
    pub(super) fn empty() -> Self {
        Self(json!({
            "version": 1, "kind": "oah-sources-schedule",
            "scan": {"generation": 0, "cycle": null, "reservation": null, "last_command_at": null,
                     "last_complete_scan_at": null, "last_attempted": null, "seq": 0, "counts": {}},
            "source_command_run": null, "cooperative_scheduled_run": null
        }))
    }

    pub(super) fn well_formed(data: &Value) -> bool {
        let scan = &data["scan"];
        let Some(fields) = scan.as_object() else {
            return false;
        };
        if !version_one(&data["version"])
            || data["kind"] != "oah-sources-schedule"
            || ![
                "cycle",
                "reservation",
                "last_command_at",
                "last_complete_scan_at",
                "last_attempted",
            ]
            .iter()
            .all(|key| fields.contains_key(*key))
            || !counter(&scan["generation"], 0)
            || !counter(&scan["seq"], 0)
            || !optional_time(&scan["last_command_at"])
            || !optional_time(&scan["last_complete_scan_at"])
            || !(scan["last_attempted"].is_null() || scan["last_attempted"].is_string())
            || !scan
                .get("counts")
                .and_then(Value::as_object)
                .is_some_and(|counts| counts.values().all(|count| count.as_u64().is_some()))
        {
            return false;
        }
        let cycle = &scan["cycle"];
        if !cycle.is_null() {
            let (Some(pending), Some(done)) =
                (cycle["pending"].as_array(), cycle["done"].as_array())
            else {
                return false;
            };
            if !cycle["id"].is_string()
                || !digest(&cycle["registry_digest"])
                || timestamp(&cycle["started_at"]).is_none()
                || pending.len() + done.len() > MAX_ENTRIES
                || !pending.iter().all(pending_entry)
                || !done.iter().all(|entry| {
                    identity(entry)
                        && entry["outcome"].is_string()
                        && timestamp(&entry["at"]).is_some()
                })
            {
                return false;
            }
        }
        let held = &scan["reservation"];
        held.is_null()
            || (held["run"].is_string()
                && timestamp(&held["started_at"]).is_some()
                && timestamp(&held["expires_at"]).is_some()
                && held.get("source").is_some_and(|source| {
                    source.is_null()
                        || (pending_entry(source) && timestamp(&source["attempted_at"]).is_some())
                }))
    }

    pub(super) fn reconcile(&mut self, registry: &Registry) {
        self.pending().retain(|entry| {
            registry
                .get(entry["id"].as_str().expect("queued id"))
                .and_then(Option::as_ref)
                .is_some_and(|spec| {
                    entry["registration"] == spec.registration
                        && entry["spec_digest"] == spec.spec_digest
                })
        });
        let cycle = &self.0["scan"]["cycle"];
        let known: BTreeSet<_> = ["pending", "done"]
            .into_iter()
            .flat_map(|name| cycle[name].as_array().expect("active cycle"))
            .map(|entry| {
                (
                    entry["id"].as_str().expect("queued id"),
                    entry["registration"].as_str().expect("queued registration"),
                )
            })
            .collect();
        let additions: Vec<_> = registry
            .values()
            .flatten()
            .filter(|spec| !known.contains(&(spec.id.as_str(), spec.registration.as_str())))
            .map(member)
            .collect();
        for item in additions {
            self.enqueue(item, false);
        }
    }

    pub(super) fn start_cycle(
        &mut self,
        registry: &Registry,
        now: DateTime<Utc>,
    ) -> Result<(), ReadError> {
        let mut members: Vec<_> = registry.values().flatten().map(member).collect();
        if let Some(last) = self.0["scan"]["last_attempted"].as_str() {
            let start = members
                .iter()
                .position(|item| item["id"].as_str().expect("queued id") > last)
                .unwrap_or(0);
            members.rotate_left(start);
        }
        let registry_digest = sha256_hex(canonical(&json!(members)).as_bytes());
        self.0["scan"]["cycle"] = json!({
            "id": token()?, "registry_digest": format!("sha256:{registry_digest}"),
            "started_at": iso(now), "pending": [], "done": [],
        });
        for item in members {
            self.enqueue(item, false);
        }
        Ok(())
    }

    pub(super) fn reserve(
        &mut self,
        now: DateTime<Utc>,
        budget: Duration,
    ) -> Result<Option<String>, ReadError> {
        let held = &self.0["scan"]["reservation"];
        if timestamp(&held["expires_at"]).is_some_and(|expiry| expiry > now) {
            return Ok(None);
        }
        let expires = TimeDelta::from_std(budget.saturating_add(GRACE))
            .ok()
            .and_then(|duration| now.checked_add_signed(duration))
            .ok_or_else(|| {
                ReadError::refuse("OAH_SOURCES_USAGE: source check deadline is out of range")
            })?;
        let run = token()?;
        if !held["source"].is_null() && !self.0["scan"]["cycle"].is_null() {
            let source = &held["source"];
            let interrupted = json!({
                "id": source["id"], "registration": source["registration"], "outcome": "interrupted",
                "at": iso(now), "seq": source["seq"]
            });
            let item = json!({
                "id": source["id"], "registration": source["registration"], "spec_digest": source["spec_digest"]
            });
            self.done().push(interrupted);
            self.enqueue(item, true);
        }
        self.0["scan"]["reservation"] = json!({
            "run": run, "source": null, "started_at": iso(now), "expires_at": iso(expires)
        });
        increment(&mut self.0["scan"]["generation"]);
        Ok(Some(run))
    }

    pub(super) fn owns(&self, run: &str) -> bool {
        self.0["scan"]["reservation"]["run"] == run
    }

    pub(super) fn due(&self, now: DateTime<Utc>, interval: TimeDelta) -> bool {
        timestamp(&self.0["scan"]["last_complete_scan_at"])
            .is_none_or(|last| now < last || now - last >= interval)
    }

    pub(super) fn outstanding(&self) -> &[Value] {
        self.0["scan"]["cycle"]["pending"]
            .as_array()
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn next(&mut self, now: DateTime<Utc>) -> Option<Value> {
        if self.outstanding().is_empty() {
            return None;
        }
        let mut flight = self.pending().remove(0);
        flight["attempted_at"] = json!(iso(now));
        self.0["scan"]["reservation"]["source"] = flight.clone();
        self.0["scan"]["last_attempted"] = flight["id"].clone();
        increment(&mut self.0["scan"]["generation"]);
        Some(flight)
    }

    pub(super) fn finish(
        &mut self,
        flight: &Value,
        outcome: &str,
        now: DateTime<Utc>,
        retry_after: Option<&str>,
    ) {
        self.0["scan"]["reservation"]["source"] = Value::Null;
        increment(&mut self.0["scan"]["generation"]);
        if !self.0["scan"]["cycle"].is_null() {
            self.done().push(json!({
                "id": flight["id"], "registration": flight["registration"], "outcome": outcome,
                "at": iso(now), "seq": flight["seq"], "retry_after": retry_after,
            }));
        }
    }

    pub(super) fn close(
        &mut self,
        run: &str,
        now: DateTime<Utc>,
        interrupted: bool,
    ) -> &'static str {
        self.0["scan"]["last_command_at"] = json!(iso(now));
        if !self.owns(run) {
            return "partial(interrupted)";
        }
        self.0["scan"]["reservation"] = Value::Null;
        increment(&mut self.0["scan"]["generation"]);
        let cycle = &self.0["scan"]["cycle"];
        let mut counts = BTreeMap::new();
        for entry in cycle["done"].as_array().into_iter().flatten() {
            *counts
                .entry(entry["outcome"].as_str().expect("recorded outcome"))
                .or_insert(0) += 1;
        }
        self.0["scan"]["counts"] = json!(counts);
        if interrupted {
            "partial(interrupted)"
        } else if !self.0["scan"]["cycle"].is_null() && self.outstanding().is_empty() {
            self.0["scan"]["last_complete_scan_at"] = json!(iso(now));
            "complete"
        } else {
            "partial(over-budget)"
        }
    }

    fn enqueue(&mut self, mut item: Value, interrupted: bool) {
        item["not_before"] = Value::Null;
        item["seq"] = json!(increment(&mut self.0["scan"]["seq"]));
        if interrupted {
            item["interrupted"] = json!(true);
        }
        self.pending().push(item);
    }

    fn pending(&mut self) -> &mut Vec<Value> {
        self.0["scan"]["cycle"]["pending"]
            .as_array_mut()
            .expect("active cycle")
    }

    fn done(&mut self) -> &mut Vec<Value> {
        self.0["scan"]["cycle"]["done"]
            .as_array_mut()
            .expect("active cycle")
    }
}

fn counter(value: &Value, low: u64) -> bool {
    value
        .as_u64()
        .is_some_and(|n| (low..MAX_COUNTER).contains(&n))
}

fn optional_time(value: &Value) -> bool {
    value.is_null() || timestamp(value).is_some()
}

fn identity(entry: &Value) -> bool {
    entry["id"].is_string() && entry["registration"].is_string()
}

fn digest(value: &Value) -> bool {
    value.as_str().and_then(hex_digest).is_some()
}

fn pending_entry(entry: &Value) -> bool {
    identity(entry)
        && digest(&entry["spec_digest"])
        && counter(&entry["seq"], 1)
        && entry.get("not_before").is_some_and(optional_time)
}

fn member(spec: &SourceSpec) -> Value {
    json!({"id": spec.id, "registration": spec.registration, "spec_digest": spec.spec_digest})
}

fn increment(value: &mut Value) -> u64 {
    let next = value.as_u64().expect("queue counter") + 1;
    *value = json!(next);
    next
}

fn token() -> Result<String, ReadError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|error| {
        ReadError::environment(format!(
            "OAH_SOURCES_IO: {error}. Check permissions and free disk space, then retry."
        ))
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
