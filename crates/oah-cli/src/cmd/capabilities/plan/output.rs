use std::fmt::Write as _;
use std::io;

use oah_core::capabilities::{assess::Refusal, plan::Request};
use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Value, json, value::RawValue};

const PLAN: &[&str] = &[
    "version",
    "prep_id",
    "task",
    "design",
    "target",
    "inventory",
    "needs",
    "selected",
    "dependencies",
    "jev",
    "class_advice_refs",
    "entry_advice",
    "relay_refs",
    "policy_digest",
    "plan_id",
];
const RELAY: &[&str] = &[
    "version",
    "prep_id",
    "run",
    "task",
    "design",
    "target",
    "need_id",
    "capability_id",
    "parent_inventory_digest",
    "entry_digest",
    "schema_digest",
    "permission_digest",
    "result_kind",
    "max_bytes",
    "policy_digest",
    "created_at",
    "expires_at",
    "id",
];

fn order(context: &str) -> &'static [&'static str] {
    match context {
        "success" => &["plan"],
        "error" => &["refused", "requests"],
        "refused" => &["code", "reason", "message"],
        "requests" => RELAY,
        "plan" => PLAN,
        "task" => &["task", "lease", "intent"],
        "lease" => &["id", "generation"],
        "intent" => &["id", "revision", "digest"],
        "design" => &["project", "design", "revision", "digest"],
        "target" => &["engine", "stage", "route"],
        "inventory" => &["child", "parent", "effective"],
        "needs" => &["id", "class", "capability_id", "required", "origin"],
        "selected" => &[
            "id",
            "need_id",
            "required",
            "by",
            "entry_digest",
            "schema_digest",
            "route",
            "qualification",
            "enforcement",
            "reason",
            "relay",
        ],
        "jev" => &["status", "applied", "judgement_ref"],
        _ => &[],
    }
}

struct Wire<'a>(&'a Value, &'a str);

impl Serialize for Wire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(fields) => {
                let keys = order(self.1);
                let mut map = serializer.serialize_map(Some(fields.len()))?;
                for &key in keys {
                    if let Some(value) = fields.get(key) {
                        map.serialize_entry(key, &Wire(value, key))?;
                    }
                }
                let mut other: Vec<_> = fields
                    .iter()
                    .filter(|(key, _)| !keys.contains(&key.as_str()))
                    .collect();
                other.sort_by_key(|(key, _)| *key);
                for (key, value) in other {
                    let context = if self.1.is_empty() { "" } else { key };
                    map.serialize_entry(key, &Wire(value, context))?;
                }
                map.end()
            }
            Value::Array(items) => {
                serializer.collect_seq(items.iter().map(|value| Wire(value, self.1)))
            }
            value => value.serialize(serializer),
        }
    }
}

struct Spaced;

impl serde_json::ser::Formatter for Spaced {
    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }

    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }
}

fn value(record: &RawValue) -> Value {
    serde_json::from_str(record.get()).expect("assessment returned valid JSON")
}

pub(super) fn success(request: &Request<'_>, plan: Option<&RawValue>, as_json: bool) -> String {
    let plan = plan.map_or(Value::Null, value);
    if as_json {
        return pretty(&json!({"plan": plan}), "success");
    }
    let prefix = format!(
        "OAH_CAPABILITY_PLAN {} {} {}",
        request.task,
        request.stage.as_str(),
        request.engine.as_str()
    );
    if plan.is_null() {
        return format!("{prefix}: no capability needs\n");
    }
    let field = |name| plan[name].as_str().unwrap_or_default();
    let mut text = format!("{prefix}: prep {}\n", field("prep_id"));
    for row in plan["selected"].as_array().into_iter().flatten() {
        let field = |name| row[name].as_str().unwrap_or_default();
        let required = if row["required"] == true {
            "required"
        } else {
            "optional"
        };
        writeln!(
            text,
            "  {:40} {:18} {required:9} {}",
            field("id"),
            field("route"),
            field("reason")
        )
        .expect("writing to a String");
    }
    text
}

pub(super) fn refused(error: &Refusal, as_json: bool) -> String {
    let requests: Vec<_> = error.requests.iter().map(|item| value(item)).collect();
    if as_json {
        return pretty(
            &json!({
                "refused": {"code": error.code, "reason": error.reason, "message": error.message},
                "requests": requests,
            }),
            "error",
        );
    }
    let mut bytes = Vec::new();
    for request in &requests {
        Wire(request, "")
            .serialize(&mut serde_json::Serializer::with_formatter(
                &mut bytes, Spaced,
            ))
            .expect("relay requests serialize to JSON");
        bytes.push(b'\n');
    }
    String::from_utf8(bytes).expect("JSON is UTF-8")
}

fn pretty(value: &Value, context: &str) -> String {
    let text =
        serde_json::to_string_pretty(&Wire(value, context)).expect("plan serializes to JSON");
    format!("{text}\n")
}
