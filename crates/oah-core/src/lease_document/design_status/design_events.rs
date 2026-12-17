use super::{DOCUMENT_LIMIT, canonical_digest, optional, python_space};
use crate::intent::python_repr;
use crate::lease_document::validation;
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct History {
    pub origins: Vec<String>,
    pub problem: Option<String>,
    pub(super) identity: Option<Value>,
    pub(super) epoch: Option<Value>,
    pub(super) epoch_inputs: Value,
    pub(super) output_baseline: Option<Value>,
    pub(super) ended: Option<(&'static str, Value)>,
    pub(super) closed: Option<&'static str>,
    closing: Option<(Value, Value)>,
    pub(super) finished_inputs: Option<Value>,
    pub(super) current_record: Option<Value>,
    record_digest: Option<String>,
}

pub(super) fn read(state: &Path, task: &[u8]) -> Result<History, &'static str> {
    let mut view = History::default();
    let Some(bytes) =
        optional(state, "events.jsonl", 64 * 1024 * 1024).map_err(|_| "StorageError")?
    else {
        return Ok(view);
    };
    for (index, line) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
        if line.len() > DOCUMENT_LIMIT || !line.ends_with(b"\n") {
            return Err("StateCorrupt");
        }
        let mut event: Value = serde_json::from_slice(line).map_err(|_| "StateCorrupt")?;
        if !event.is_object() {
            return Err("StateCorrupt");
        }
        if event["task"].as_str().map(str::as_bytes) != Some(task) {
            continue;
        }
        let Some(kind) = event["event"].as_str().map(str::to_owned) else {
            continue;
        };
        if let Err(reason) = view.apply(&kind, &mut event) {
            view.problem = Some(format!(
                "event {} ({kind}) holds malformed design data: {}",
                index + 1,
                reason.chars().take(200).collect::<String>()
            ));
        }
    }
    Ok(view)
}

impl History {
    pub(super) fn has_record(&self) -> bool {
        self.record_digest.is_some()
    }

    fn set_record(&mut self, mut value: Value) -> Result<(), String> {
        record(&mut value)?;
        if value.is_null() {
            self.record_digest = None;
            self.current_record = None;
        } else {
            self.identity = Some(value["task_identity"].clone());
            self.record_digest = Some(canonical_digest(value.clone()));
            self.current_record = Some(value);
        }
        Ok(())
    }

    fn note(&mut self, kind: String) {
        if self.origins.len() < 3 && !self.origins.contains(&kind) {
            self.origins.push(kind);
        }
    }

    fn apply(&mut self, kind: &str, event: &mut Value) -> Result<(), String> {
        let schema = event["design_schema"].as_f64() == Some(2.0);
        let take_baseline = |event: &mut Value| {
            event
                .get_mut("design_output_baseline")
                .map(Value::take)
                .filter(|value| !value.is_null())
        };
        match kind {
            "design_origin" => {
                let origin = &event["origin"];
                if !schema || !origin.is_object() {
                    return Err("not a version-2 design_origin".into());
                }
                let status = &origin["status"];
                let Some(status) = status
                    .as_str()
                    .filter(|v| matches!(*v, "pending" | "linked" | "error"))
                else {
                    return Err(format!("status {}", repr(status)));
                };
                binding(&origin["packet_design"])?;
                identity(&event["task_identity"])?;
                self.note(format!("design_origin({status})"));
                self.identity = Some(event["task_identity"].take());
                return Ok(());
            }
            "lease_started" => {
                self.epoch_inputs = serde_json::json!({
                    "worktree": event["worktree"], "intent": event["intent"],
                    "scope": event["scope"], "gates": event["gates"],
                });
                self.epoch = Some(event["lease_id"].take());
                self.output_baseline = take_baseline(event);
                self.closing = None;
                self.finished_inputs = None;
                self.ended = None;
                self.closed = None;
                self.set_record(if schema {
                    event["design"].take()
                } else {
                    Value::Null
                })?;
                if !schema && event.get("design").is_some() {
                    return Err("a design payload without design_schema 2".into());
                }
            }
            "intent_bound" | "intent_rebound" | "lease_renewed" => {
                if self.epoch.as_ref() == Some(&event["lease_id"]) {
                    for key in ["scope", "gates", "intent"] {
                        if let Some(value) = event.get(key) {
                            self.epoch_inputs[key] = value.clone();
                        }
                    }
                }
                if self.epoch.as_ref() == Some(&event["lease_id"]) && self.output_baseline.is_none()
                {
                    self.output_baseline = take_baseline(event);
                }
                if schema {
                    self.set_record(event["design"].take())?;
                } else if self.record_digest.is_some()
                    && self.epoch.as_ref() == Some(&event["lease_id"])
                {
                    return Err(format!(
                        "{kind} of a design-bound epoch carries no design record"
                    ));
                }
            }
            "lease_finished" => {
                self.closed = Some("finished");
                self.finished_inputs = None;
                if self.epoch.as_ref() == Some(&event["lease_id"]) {
                    self.ended = Some(("finished", event["transaction_id"].clone()));
                }
                if schema {
                    self.set_record(event["design"].take())?;
                    self.finished_inputs = Some(serde_json::json!({
                        "worktree": event["worktree"].take(), "scope": event["scope"].take(),
                        "gates": event["declared_gates"].take(), "intent": event["bound_intent"].take(),
                        "lease_id": event["lease_id"], "transaction_id": event["transaction_id"],
                        "generation": event["generation"].take(),
                    }));
                    self.closing = Some((event["lease_id"].take(), event["transaction_id"].take()));
                }
            }
            "lease_released" | "lease_expired" => {
                self.closing = None;
                self.finished_inputs = None;
                let ending = if kind == "lease_released" {
                    "released"
                } else {
                    "expired"
                };
                self.closed = Some(ending);
                if self.epoch.as_ref() == Some(&event["lease_id"]) {
                    self.ended = Some((ending, event["transaction_id"].clone()));
                }
            }
            "design_carried" => {
                if !schema {
                    return Err("not a version-2 design_carried".into());
                }
                let target = &event["target"];
                let id = self
                    .closing
                    .as_ref()
                    .map(|c| &c.0)
                    .or(self.epoch.as_ref())
                    .unwrap_or(&Value::Null);
                if !target.is_object()
                    || target["lease_id"] != *id
                    || self.record_digest.is_none()
                    || target["expected_design_record_digest"].as_str()
                        != self.record_digest.as_deref()
                    || (!target["closing_transaction_id"].is_null()
                        && self.closing.as_ref().map(|c| &c.1)
                            != Some(&target["closing_transaction_id"]))
                {
                    return Err(
                        "the carry does not target this task's current epoch and record".into(),
                    );
                }
                self.set_record(event["design"].take())?;
            }
            _ => return Ok(()),
        }
        if self.record_digest.is_some() {
            self.note(kind.into());
        }
        Ok(())
    }
}

fn repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(s) => python_repr(s),
        _ => value.to_string(),
    }
}

pub(super) fn exact(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|obj| obj.len() == keys.len() && keys.iter().all(|k| obj.contains_key(*k)))
}

pub(super) fn valid(v: &Value, check: impl FnOnce(&[u8]) -> bool) -> bool {
    v.as_str().is_some_and(|s| check(s.as_bytes()))
}

pub(super) fn identity(v: &Value) -> Result<(), String> {
    if !exact(v, &["repo_common_identity", "task_id", "task_instance_id"]) {
        return Err(
            "a task identity holds exactly repo_common_identity, task_id and task_instance_id"
                .into(),
        );
    }
    if !valid(&v["repo_common_identity"], validation::digest)
        || !valid(&v["task_id"], validation::task_id)
        || !valid(&v["task_instance_id"], |s| validation::lower_hex(s, 32))
    {
        return Err("malformed task identity".into());
    }
    Ok(())
}

fn binding(v: &Value) -> Result<(), String> {
    if !v.is_object() {
        return Err(format!(
            "a design binding must be an object, not {}",
            repr(v)
        ));
    }
    let invalid = |detail| format!("malformed design binding: OAH_DESIGN_ID_INVALID: {detail}");
    for name in ["project", "design"] {
        if !valid(&v[name], validation::design_id) {
            return Err(invalid(format!(
                "{name} ID {}: use lowercase letters and digits joined by single hyphens, up to 40 characters, such as academy-booking (not a Windows device name such as con or nul)",
                repr(&v[name])
            )));
        }
        if name == "project" && !valid(&v["uid"], |s| validation::lower_hex(s, 32)) {
            return Err(invalid(format!(
                "uid {} is not 32 hex characters",
                repr(&v["uid"])
            )));
        }
    }
    revision_digest(v).map_err(invalid)
}

fn revision_digest(v: &Value) -> Result<(), String> {
    if !v["revision"]
        .as_u64()
        .is_some_and(|n| (1..=999_999_999).contains(&n))
    {
        return Err(format!(
            "revision {}: use a whole number from 1",
            repr(&v["revision"])
        ));
    }
    if !valid(&v["digest"], validation::digest) {
        return Err(format!(
            "digest {}: use the sha256:<64 hex> digest that oah design status or show printed",
            repr(&v["digest"])
        ));
    }
    Ok(())
}

fn reference(v: &Value, name: &str) -> Result<(), String> {
    if v.is_null() {
        return Ok(());
    }
    if !exact(v, &["revision", "digest"]) {
        return Err(format!("{name} must be {{revision, digest}}"));
    }
    revision_digest(v).map_err(|e| format!("malformed {name}: OAH_DESIGN_ID_INVALID: {e}"))
}

fn decision(v: &mut Value) -> Result<(), String> {
    let keys = [
        "actor",
        "at",
        "authority",
        "basis",
        "decision_id",
        "from",
        "kind",
        "reason",
        "to",
        "viewed",
    ];
    if !exact(v, &keys) {
        return Err(format!(
            "a design decision holds exactly {}",
            keys.join(", ")
        ));
    }
    if !matches!(v["kind"].as_str(), Some("carry" | "draft")) {
        return Err("a design decision is a carry or a draft acknowledgment".into());
    }
    let viewed = &v["viewed"];
    if !exact(viewed, &["accepted", "working"]) {
        return Err("viewed holds exactly accepted and working".into());
    }
    if !valid(&v["reason"], validation::reason) {
        return Err("OAH_DESIGN_INPUT_INVALID: give the reason as one line of up to 200 characters, without tabs, control characters or characters UTF-8 cannot store".into());
    }
    if !valid(&v["actor"], |s| validation::named(s, 32))
        || !valid(&v["at"], validation::decision_time)
        || !valid(&v["decision_id"], |s| validation::lower_hex(s, 16))
        || !valid(&v["basis"], validation::digest)
    {
        return Err("malformed actor, time, decision ID or basis".into());
    }
    if !v["authority"].is_null()
        && !exact(
            &v["authority"],
            &[
                "lease_id",
                "generation",
                "expires_at",
                "worktree",
                "task_instance_id",
            ],
        )
    {
        return Err("malformed authority provenance".into());
    }
    reference(&v["from"], "from")?;
    if (v["kind"] == "carry") == v["from"].is_null() {
        return Err("a carry names where it moves from; a draft acknowledgment does not".into());
    }
    reference(&viewed["working"], "viewed working")?;
    if viewed["working"].is_null() {
        return Err("a decision names the working revision that was read".into());
    }
    reference(&v["to"], "to")?;
    reference(&viewed["accepted"], "viewed accepted")?;
    v["reason"] = v["reason"]
        .as_str()
        .expect("validated reason")
        .trim_matches(python_space)
        .into();
    Ok(())
}

pub(super) fn record(value: &mut Value) -> Result<(), String> {
    if value.is_null() {
        return Ok(());
    }
    if !exact(
        value,
        &[
            "version",
            "task_identity",
            "basis",
            "binding",
            "carried",
            "draft_ack",
        ],
    ) || value["version"].as_f64() != Some(2.0)
    {
        return Err("a task design record is a version-2 object with exactly basis, binding, carried, draft_ack, task_identity, version".into());
    }
    identity(&value["task_identity"])?;
    if !valid(&value["basis"], validation::digest) {
        return Err("basis must be a sha256 digest".into());
    }
    binding(&value["binding"])?;
    let Some(carried) = value["carried"]
        .as_array_mut()
        .filter(|items| items.len() <= 64)
    else {
        return Err("carried must be a list of at most 64 decisions".into());
    };
    for item in carried.iter_mut() {
        decision(item)?;
    }
    if carried.iter().any(|item| item["kind"] != "carry") {
        return Err("carried holds carry decisions only".into());
    }
    if !value["draft_ack"].is_null() {
        decision(&mut value["draft_ack"])?;
        if value["draft_ack"]["kind"] != "draft" {
            return Err("draft_ack holds a draft acknowledgment".into());
        }
    }
    value["version"] = 2.into();
    value["binding"].as_object_mut().unwrap().retain(|k, _| {
        matches!(
            k.as_str(),
            "project" | "design" | "uid" | "revision" | "digest"
        )
    });
    Ok(())
}
