use super::record::{
    self, FEATURES, INCONSISTENT, Object, Presence, Runs, UNKNOWN, Value, WRONG_TYPE,
};
use crate::config::TIERS;
use crate::fsx::Fingerprint;
use crate::review::json::python_float;
use crate::stored_models::packaged_model_names;
use crate::worker_effort;
use crate::worker_tier::{INTENSITY_SCORES, KIND_SCORES, REASONING_SCORES, RISK_SCORES};
use serde::Serialize;
use serde_json::{ser::Formatter, value::RawValue};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Write};

const FIELDS: &[&str] = &[
    "axes",
    "stage",
    "engine",
    "tier",
    "tier_source",
    "rule_tier",
    "jev_tier",
    "jev_confidence",
    "jev_status",
    "tier_floor_raised",
    "model_judge",
    "model_judge_confidence",
    "model_choice",
    "outcome",
];
const STATUSES: &[&str] = &[
    "created",
    "prepared",
    "queued",
    "running",
    "finished",
    "failed",
    "timed_out",
    "refused",
    "lost",
];
const UNUSED_REASONS: &[&str] = &[
    "not-configured",
    "not-enabled",
    "tier-given",
    "no status",
    "secret",
    "pinned",
    "floor-unresolved",
    "no-pool-for-tier",
    "disabled-by-brief",
    "unknown-provider",
    "no key",
    "no-consent",
    "consent-revoked",
    "consent-stale",
    "device-state",
    "destination",
    "key-locked",
    "key-denied",
    "key-store-unavailable",
    "no-text",
    "no-candidates",
    "one-candidate",
    "too-many-candidates",
    "circuit-open",
    "daily-limit",
    "circuit-busy",
];
const ERRORS: &[&str] = &[
    "internal",
    "provider",
    "bad-request",
    "bad-response",
    "key-name",
    "timeout",
    "network",
    "invalid-header",
    "insecure-url",
    "unauthorized",
    "rate-limited",
    "overloaded",
];

#[derive(Serialize)]
#[serde(untagged)]
enum Wire {
    Null,
    Text(String),
    Raw(Box<RawValue>),
    Array(Vec<Wire>),
    Object(BTreeMap<&'static str, Wire>),
}

impl Wire {
    fn text(value: impl Into<String>) -> Self {
        Self::Text(value.into())
    }

    fn raw(text: impl Into<String>) -> Self {
        Self::Raw(RawValue::from_string(text.into()).expect("validated JSON scalar"))
    }
}

type Read = Result<Wire, &'static str>;

struct Line<'a> {
    names: &'a HashSet<&'static str>,
    fields: BTreeMap<&'static str, Wire>,
    unreadable: BTreeMap<String, String>,
    not_recorded: Vec<&'static str>,
    hashed: Vec<String>,
}

impl<'a> Line<'a> {
    fn new(run_id: &str, names: &'a HashSet<&'static str>) -> Self {
        let mut fields: BTreeMap<_, _> = FIELDS.iter().map(|&field| (field, Wire::Null)).collect();
        fields.insert("format", Wire::raw("1"));
        fields.insert("run_id", Wire::text(run_id));
        Self {
            names,
            fields,
            unreadable: BTreeMap::new(),
            not_recorded: Vec::new(),
            hashed: Vec::new(),
        }
    }

    fn field(
        &mut self,
        key: &'static str,
        record: &Object<'_>,
        input: &str,
        reader: impl FnOnce(&mut Self, Value<'_>) -> Read,
    ) -> Wire {
        match record.get(input) {
            Some(value) => self.value(key, value, reader),
            None => {
                self.not_recorded.push(key);
                Wire::Null
            }
        }
    }

    fn value(
        &mut self,
        path: &str,
        value: Value<'_>,
        reader: impl FnOnce(&mut Self, Value<'_>) -> Read,
    ) -> Wire {
        if value.null() {
            return Wire::Null;
        }
        let string = value.string();
        if let Some(hash) = string.as_deref().filter(|bytes| record::hashed(bytes)) {
            self.hashed.push(path.into());
            return Wire::text(std::str::from_utf8(hash).unwrap());
        }
        match reader(self, value) {
            Ok(value) => value,
            Err(reason) => {
                self.unreadable.insert(path.into(), reason.into());
                string.map_or(Wire::Null, |bytes| self.fingerprint(path, &bytes))
            }
        }
    }

    fn fingerprint(&mut self, path: &str, bytes: &[u8]) -> Wire {
        self.hashed.push(path.into());
        Wire::text(format!("sha256:{}", Fingerprint::of(bytes).to_hex()))
    }

    fn model(&self, bytes: &[u8]) -> Result<&'static str, &'static str> {
        let model = std::str::from_utf8(bytes).map_err(|_| UNKNOWN)?;
        self.names.get(model).copied().ok_or(UNKNOWN)
    }

    fn unreadable(&mut self, path: &'static str, reason: &str) {
        self.fields.insert(path, Wire::Null);
        self.unreadable
            .entry(path.into())
            .or_insert_with(|| reason.into());
        self.hashed.retain(|field| field != path);
    }

    fn finish(mut self, out: &mut Vec<u8>) {
        self.not_recorded.sort_unstable();
        self.hashed.sort_unstable();
        self.fields.insert(
            "unreadable",
            Wire::Raw(RawValue::from_string(serialize(&self.unreadable)).unwrap()),
        );
        self.fields.insert(
            "not_recorded",
            Wire::Array(self.not_recorded.into_iter().map(Wire::text).collect()),
        );
        self.fields.insert(
            "hashed",
            Wire::Array(self.hashed.into_iter().map(Wire::text).collect()),
        );
        self.fields
            .serialize(&mut serde_json::Serializer::with_formatter(
                &mut *out,
                LineFormatter,
            ))
            .unwrap();
        out.push(b'\n');
    }

    fn project(&mut self, record: &Object<'_>, stage: &str, engine: &str) {
        self.fields.insert("stage", Wire::text(stage));
        self.fields.insert("engine", Wire::text(engine));
        let axes = self.field("axes", record, "axes", axes);
        self.fields.insert("axes", axes);
        let outcome = Wire::Object(BTreeMap::from([
            (
                "status",
                self.field("outcome.status", record, "status", |_, v| {
                    closed(v, STATUSES)
                }),
            ),
            (
                "exit_code",
                self.field("outcome.exit_code", record, "exit_code", |_, v| integer(v)),
            ),
            (
                "timed_out",
                self.field("outcome.timed_out", record, "timed_out", |_, v| flag(v)),
            ),
            (
                "duration_s",
                self.field("outcome.duration_s", record, "duration_s", |_, v| {
                    duration(v)
                }),
            ),
        ]));
        self.fields.insert("outcome", outcome);
        let tier = self.field("tier", record, "tier", |_, v| closed(v, &TIERS));
        let source = self.field("tier_source", record, "tier_source", |_, v| {
            closed(v, record::TIER_SOURCES)
        });
        self.fields.insert("tier", tier);
        self.fields.insert("tier_source", source);

        let features = record::features(record);
        for ((_, keys), presence) in FEATURES.into_iter().zip(features) {
            for &key in keys.iter().filter(|&&key| key != "jev_truncated") {
                match presence {
                    Presence::Absent => self.not_recorded.push(key),
                    Presence::Partial => self.unreadable(key, INCONSISTENT),
                    Presence::Complete => {
                        let value = self.value(key, record.value(key), |line, value| match key {
                            "rule_tier" | "jev_tier" => closed(value, &TIERS),
                            "jev_confidence" | "model_judge_confidence" => confidence(value),
                            "jev_status" | "model_judge" => status(value, key == "jev_status"),
                            "tier_floor_raised" => flag(value),
                            "model_choice" => choice(line, value),
                            _ => unreachable!(),
                        });
                        self.fields.insert(key, value);
                    }
                }
            }
        }
        if features[1] == Presence::Complete {
            self.check_pairs(record.value("model_choice"));
        }
        if features[0] == Presence::Complete {
            if record::jev_vs_rule(record) == Err(INCONSISTENT) {
                self.unreadable("jev_tier", INCONSISTENT);
                self.unreadable("rule_tier", INCONSISTENT);
            }
            self.check_confidence(record, true, "jev_confidence");
        }
        if features[2] == Presence::Complete {
            self.check_confidence(record, false, "model_judge_confidence");
        }
    }

    fn check_pairs(&mut self, value: Value<'_>) {
        let Err(reason) = record::model_change(value) else {
            return;
        };
        self.unreadable.insert("model_choice".into(), reason.into());
        if reason == WRONG_TYPE
            && let Some(choice) = value.object()
            && let Some(Wire::Object(output)) = self.fields.get_mut("model_choice")
        {
            for (key, path) in [
                ("deterministic", "model_choice.deterministic"),
                ("requested", "model_choice.requested"),
            ] {
                if let Err(reason) = record::pair(choice.value(key)) {
                    output.insert(key, Wire::Null);
                    self.unreadable.insert(path.into(), reason.into());
                    self.hashed.retain(|field| {
                        !field
                            .strip_prefix(path)
                            .is_some_and(|rest| rest.starts_with('.'))
                    });
                }
            }
        }
    }

    fn check_confidence(&mut self, record: &Object<'_>, jev: bool, field: &'static str) {
        if matches!(record::confidence_band(record, jev), Err(INCONSISTENT)) {
            self.unreadable(field, INCONSISTENT);
        }
    }
}

fn serialize<T: Serialize>(value: &T) -> String {
    let mut out = Vec::new();
    value
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut out,
            LineFormatter,
        ))
        .unwrap();
    String::from_utf8(out).unwrap()
}

struct LineFormatter;

impl Formatter for LineFormatter {
    fn begin_array_value<W: ?Sized + Write>(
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
    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.begin_array_value(writer, first)
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }
}

fn closed(value: Value<'_>, words: &[&str]) -> Read {
    record::closed(value, words).map(Wire::text)
}

fn status(value: Value<'_>, jev: bool) -> Read {
    let shown = record::status(value, jev)?;
    if let Some(reason) = shown
        .strip_prefix("unused(")
        .and_then(|s| s.strip_suffix(')'))
    {
        if let Some(code) = reason.strip_prefix("error:") {
            let http = code.strip_prefix("http-").is_some_and(|digits| {
                digits.len() == 3 && digits.bytes().all(|byte| byte.is_ascii_digit())
            });
            if !ERRORS.contains(&code) && !http {
                return Ok(Wire::text("unused(error)"));
            }
        } else if !UNUSED_REASONS.contains(&reason) {
            return Err(UNKNOWN);
        }
    }
    Ok(Wire::text(shown))
}

fn confidence(value: Value<'_>) -> Read {
    record::confidence(value)
        .map(|number| number.map_or(Wire::Null, |n| Wire::raw(python_float(n))))
}

fn flag(value: Value<'_>) -> Read {
    record::flag(value).map(|flag| Wire::raw(if flag { "true" } else { "false" }))
}

fn integer(value: Value<'_>) -> Read {
    if !value.integer() {
        return Err(WRONG_TYPE);
    }
    Ok(Wire::raw(if value.0 == "-0" { "0" } else { value.0 }))
}

fn duration(value: Value<'_>) -> Read {
    if value.integer() {
        return if value.0.starts_with('-') && value.0 != "-0" {
            Err(WRONG_TYPE)
        } else {
            integer(value)
        };
    }
    value
        .number()
        .filter(|n| *n >= 0.0)
        .map(|n| Wire::raw(python_float(n)))
        .ok_or(WRONG_TYPE)
}

fn object(
    line: &mut Line<'_>,
    path: &str,
    value: Value<'_>,
    keys: &[&'static str],
    mut reader: impl FnMut(&mut Line<'_>, &str, &'static str, Value<'_>) -> Wire,
) -> Read {
    let input = value.object().ok_or(WRONG_TYPE)?;
    let mut fields = BTreeMap::new();
    for &key in keys {
        let path = format!("{path}.{key}");
        let value = match input.get(key) {
            Some(value) => reader(line, &path, key, value),
            None => {
                line.unreadable.insert(path, "missing".into());
                Wire::Null
            }
        };
        fields.insert(key, value);
    }
    Ok(Wire::Object(fields))
}

fn axes(line: &mut Line<'_>, value: Value<'_>) -> Read {
    object(
        line,
        "axes",
        value,
        &["kind", "intensity", "reasoning", "risk"],
        |line, path, key, value| {
            let words = match key {
                "kind" => KIND_SCORES,
                "intensity" => INTENSITY_SCORES,
                "reasoning" => REASONING_SCORES,
                _ => RISK_SCORES,
            };
            line.value(path, value, |_, value| {
                let bytes = value.string().ok_or(WRONG_TYPE)?;
                words
                    .iter()
                    .find(|(word, _)| word.as_bytes() == bytes.as_ref())
                    .map(|(word, _)| Wire::text(*word))
                    .ok_or(UNKNOWN)
            })
        },
    )
}

fn pair_component(line: &mut Line<'_>, path: &str, key: &str, value: Value<'_>) -> Wire {
    line.value(path, value, |line, value| {
        let read = value.string().ok_or(WRONG_TYPE)?;
        match key {
            "tier" => closed(value, &TIERS),
            "model" => line.model(&read).map(Wire::text),
            _ => {
                let effort = std::str::from_utf8(&read).map_err(|_| UNKNOWN)?;
                if worker_effort::rank(Some(effort)).is_some()
                    || matches!(effort, "ultra" | "highest")
                {
                    Ok(Wire::text(effort))
                } else {
                    Err(UNKNOWN)
                }
            }
        }
    })
}

fn pair(line: &mut Line<'_>, path: &str, value: Value<'_>) -> Wire {
    line.value(path, value, |line, value| {
        object(line, path, value, &["model", "effort"], pair_component)
    })
}

fn candidates(line: &mut Line<'_>, path: &str, value: Value<'_>) -> Read {
    let list = value.array().ok_or(WRONG_TYPE)?;
    Ok(Wire::Array(
        list.into_iter()
            .enumerate()
            .map(|(index, item)| {
                let entry = format!("{path}[{index}]");
                match item.array() {
                    Some(values) => match values.as_slice() {
                        &[model, effort] => Wire::Object(BTreeMap::from([
                            (
                                "model",
                                pair_component(line, &format!("{entry}.model"), "model", model),
                            ),
                            (
                                "effort",
                                pair_component(line, &format!("{entry}.effort"), "effort", effort),
                            ),
                        ])),
                        _ => {
                            line.unreadable.insert(entry, WRONG_TYPE.into());
                            Wire::Null
                        }
                    },
                    None => pair(line, &entry, item),
                }
            })
            .collect(),
    ))
}

fn excluded(line: &mut Line<'_>, path: &str, value: Value<'_>) -> Read {
    let items = value.object().ok_or(WRONG_TYPE)?;
    let mut last = HashMap::new();
    for (name, value) in &items.0 {
        last.insert(name.as_ref(), *value);
    }
    let entries = items
        .0
        .iter()
        .filter_map(|(model, _)| last.remove(model.as_ref()).map(|rule| (model, rule)));
    let values = entries
        .enumerate()
        .map(|(index, (model, rule))| {
            let model_path = format!("{path}[{index}].model");
            let model = if record::hashed(model) {
                line.hashed.push(model_path);
                Wire::text(std::str::from_utf8(model).unwrap())
            } else {
                match line.model(model) {
                    Ok(name) => Wire::text(name),
                    Err(reason) => {
                        line.unreadable.insert(model_path.clone(), reason.into());
                        line.fingerprint(&model_path, model)
                    }
                }
            };
            let rule_path = format!("{path}[{index}].rule");
            let rule = line.value(&rule_path, rule, |_, rule| {
                closed(rule, record::JUDGE_RULES)
            });
            Wire::Object(BTreeMap::from([("model", model), ("rule", rule)]))
        })
        .collect();
    Ok(Wire::Array(values))
}

fn choice(line: &mut Line<'_>, value: Value<'_>) -> Read {
    object(
        line,
        "model_choice",
        value,
        &[
            "mode",
            "floor",
            "candidates",
            "excluded",
            "deterministic",
            "proposal",
            "requested",
        ],
        |line, path, key, value| match key {
            "mode" => line.value(path, value, |_, value| {
                closed(value, &["ranked", "pools", "scored", "deterministic"])
            }),
            "floor" => line.value(path, value, |line, value| {
                object(
                    line,
                    path,
                    value,
                    &["tier", "model", "effort"],
                    pair_component,
                )
            }),
            "candidates" => line.value(path, value, |line, value| candidates(line, path, value)),
            "excluded" => line.value(path, value, |line, value| excluded(line, path, value)),
            _ => pair(line, path, value),
        },
    )
}

pub(super) fn lines(runs: Runs) -> (String, Option<&'static str>) {
    let names = packaged_model_names();
    let warning = names
        .is_none()
        .then_some("Note: the model list could not be read; model names will be hashed.");
    let names: HashSet<_> = names.into_iter().flatten().collect();
    let mut out = Vec::new();
    for path in runs.folders {
        let base = record::name(&path);
        let mut line = Line::new(&base, &names);
        if let Err(reason) = record::read_run(&path, |record, stage, engine| {
            line.project(record, stage, engine)
        }) {
            line.unreadable.insert("record".into(), reason);
        }
        line.finish(&mut out);
    }
    (String::from_utf8(out).unwrap(), warning)
}
