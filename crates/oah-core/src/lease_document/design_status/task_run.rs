use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use chrono::Utc;
use serde::Serialize;
use serde_json::Value;
use serde_json::value::{RawValue, to_raw_value};

use crate::intent::python_repr;
use crate::lease_document::{
    DesignField, LeaseStatusSnapshotError, core_decode_reason, ordered_wtf8_members,
    snapshot::{read_regular_state_file, with_regular_lease_status_entries},
    status_render::StatusJson,
    validation, write_python_json_float,
};
use crate::paths::{Env, Project, ProjectKind};

mod origin;

type ReadError = (u8, String);
const LOG_LIMIT: usize = 64 * 1024 * 1024;

pub fn read_task_design_run(
    env: &Env,
    project: &Project,
    task: &str,
    run: &str,
    json: bool,
) -> Result<String, ReadError> {
    let ProjectKind::Git { common_dir } = &project.kind else {
        return Err((
            69,
            format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                env.cwd().display()
            ),
        ));
    };
    crate::wiki::design_read_dir(&project.root)
        .map_err(|error| (error.exit_code(), error.to_string()))?;
    if !validation::task_id(task.as_bytes()) {
        return Err((
            1,
            format!(
                "OAH_TASK_INVALID: {}: use letters, digits, '.', '_' or '-' (max 64)",
                python_repr(task)
            ),
        ));
    }

    let state = project.state_dir.parent().expect("versioned state path");
    let override_dir = env.non_empty("OAH_STATE_DIR").map(Path::new);
    let path = state.join("events.jsonl");
    let display: PathBuf = override_dir.map_or_else(
        || path.clone(),
        |dir| {
            dir.join("events.jsonl")
                .components()
                .filter(|component| *component != Component::CurDir)
                .collect()
        },
    );
    let log = read_regular_state_file(&path, LOG_LIMIT)
        .map_err(|error| (69, error.status_diagnostic(override_dir)))?
        .unwrap_or_default();
    let readouts = views(&log, task, run, &display)?;
    let (instance, judgment) = if readouts.is_empty() {
        (None, None)
    } else {
        with_regular_lease_status_entries(
            state,
            || Utc::now().to_rfc3339(),
            |document, leases| {
                let lease = leases
                    .iter()
                    .find(|entry| entry.record.task == task.as_bytes() && !entry.stale)?;
                let DesignField::Valid { span } = &lease.record.design else {
                    return None;
                };
                let design: Value =
                    serde_json::from_slice(document.raw?.get(span.clone())?).ok()?;
                let instance = design["task_identity"]["task_instance_id"].as_str()?;
                let judgment = readouts
                    .iter()
                    .any(|view| view.instance() == Some(instance))
                    .then(|| lease.design_judgment(env, common_dir, state, document).0);
                Some((Some(instance.to_owned()), judgment))
            },
        )
        .map_err(|error| {
            (
                69,
                match error {
                    LeaseStatusSnapshotError::Storage(error) => {
                        error.status_diagnostic(override_dir)
                    }
                    error => error.to_string(),
                },
            )
        })?
        .unwrap_or_default()
    };

    let rows = readouts
        .iter()
        .map(|view| {
            let current = view.instance().is_some()
                && view.instance() == instance.as_deref()
                && (judgment == Some("current")
                    || (judgment == Some("needs-review") && view.operation() == Some("inspect")));
            view.summary(current)
        })
        .collect();
    let report = Report {
        task,
        run,
        origins: rows,
    };
    if json {
        let error = || {
            (
                69,
                "OAH_STATE_CORRUPT: the Design transport readout cannot be encoded as UTF-8 JSON"
                    .to_owned(),
            )
        };
        let mut output = Vec::new();
        StatusJson::from_value(&report)
            .ok_or_else(error)?
            .write_utf8(&mut output)
            .map_err(|_| error())?;
        Ok(String::from_utf8(output).expect("UTF-8 readout"))
    } else {
        Ok(report.text())
    }
}

fn views<'a>(
    bytes: &'a [u8],
    task: &str,
    run: &str,
    path: &Path,
) -> Result<Vec<View<'a>>, ReadError> {
    let corrupt = |reason: &str| {
        (
            69,
            format!(
                "OAH_STATE_CORRUPT: {} is not valid UTF-8 JSONL ({reason}). Repair the event log by hand; oah preserves its bytes.",
                path.display()
            ),
        )
    };
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let lines = bytes
        .strip_suffix(b"\n")
        .ok_or_else(|| corrupt("incomplete final event line (missing newline)"))?;
    let mut replay = Replay::default();
    let mut non_object = false;
    for line in lines.split(|&byte| byte == b'\n') {
        let text = std::str::from_utf8(line)
            .map_err(|error| corrupt(&crate::error::python_utf8_error(line, error)))?;
        let malformed = |error: serde_json::Error| {
            let reason = if text.starts_with('\u{feff}') {
                "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)".to_owned()
            } else {
                core_decode_reason(text).unwrap_or_else(|| error.to_string())
            };
            corrupt(&reason)
        };
        let raw: &RawValue = serde_json::from_str(text).map_err(malformed)?;
        if !raw.get().starts_with('{') {
            non_object = true;
            continue;
        }
        let kind =
            member(raw, "event").and_then(|kind| serde_json::from_str::<String>(kind.get()).ok());
        if let Some(kind @ ("design_transport_origin" | "design_transport_observation")) =
            kind.as_deref()
        {
            let event = serde_json::from_str(text).map_err(malformed)?;
            replay.event(raw, event, kind == "design_transport_origin");
        }
    }
    if non_object {
        return Err(corrupt("an event line is not a JSON object"));
    }
    Ok(replay
        .views
        .into_iter()
        .filter(|view| {
            (view.task == task || view.task.is_empty())
                && (view.record["run"] == run
                    || (view.problem.is_some() && !view.record["run"].is_string()))
        })
        .collect())
}

fn member<'a>(raw: &'a RawValue, name: &str) -> Option<&'a RawValue> {
    let (_, field) = ordered_wtf8_members(raw.get())?
        .into_iter()
        .rfind(|(key, _)| key.as_ref() == name.as_bytes())?;
    serde_json::from_str(field).ok()
}

fn digest(raw: &RawValue) -> String {
    fn write(raw: &str, out: &mut Vec<u8>) {
        match raw.as_bytes()[0] {
            b'{' => {
                let fields: std::collections::BTreeMap<String, &RawValue> =
                    serde_json::from_str(raw).expect("decoded event object");
                out.push(b'{');
                for (index, (key, value)) in fields.into_iter().enumerate() {
                    if index > 0 {
                        out.push(b',');
                    }
                    serde_json::to_writer(&mut *out, &key).expect("write to vector");
                    out.push(b':');
                    write(value.get(), out);
                }
                out.push(b'}');
            }
            b'[' => {
                let items: Vec<&RawValue> = serde_json::from_str(raw).expect("decoded event array");
                out.push(b'[');
                for (index, value) in items.into_iter().enumerate() {
                    if index > 0 {
                        out.push(b',');
                    }
                    write(value.get(), out);
                }
                out.push(b']');
            }
            b'"' => {
                let value: String = serde_json::from_str(raw).expect("decoded event string");
                serde_json::to_writer(out, &value).expect("write to vector");
            }
            b'-' if raw == "-0" => out.push(b'0'),
            b'-' | b'0'..=b'9' if raw.contains(['.', 'e', 'E']) => {
                write_python_json_float(out, raw.parse().expect("decoded event number"))
                    .expect("write to vector");
            }
            _ => out.extend_from_slice(raw.as_bytes()),
        }
    }
    let mut canonical = Vec::new();
    write(raw.get(), &mut canonical);
    super::digest(&canonical)
}

#[derive(Default)]
struct Replay<'a> {
    positions: HashMap<String, usize>,
    views: Vec<View<'a>>,
}

impl<'a> Replay<'a> {
    fn event(&mut self, raw: &'a RawValue, mut event: Value, registration: bool) {
        let payload = event["transport"].take();
        let origin = payload["origin"].as_str();
        let previous = origin.and_then(|origin| self.positions.get(origin).copied());
        let transport = member(raw, "transport");
        let record = transport.and_then(|raw| member(raw, "record"));
        let task = &event["task"];
        let valid_task = task
            .as_str()
            .filter(|task| validation::task_id(task.as_bytes()))
            .unwrap_or_default();
        let problem = if event["design_schema"].as_f64() != Some(2.0)
            || payload["version"].as_u64() != Some(1)
        {
            match previous {
                Some(index) => {
                    self.views[index].problem = Some("a malformed transport event");
                    return;
                }
                None => "a malformed transport event cannot establish origin absence",
            }
        } else if registration {
            if let Some(index) = previous {
                self.views[index].problem = Some("a duplicate or invalid origin registration");
                return;
            }
            if let (Some(origin), Some(raw)) = (origin, record)
                && origin::valid_origin(&payload["record"], raw, task)
                && origin == digest(raw)
            {
                self.insert(View::new(
                    origin.to_owned(),
                    valid_task,
                    record,
                    payload["record"].clone(),
                    None,
                ));
                return;
            }
            "an invalid origin registration cannot establish origin absence"
        } else if let Some(index) = previous {
            self.views[index].observe(raw, transport.expect("object transport"), task, &payload);
            return;
        } else {
            "an observation has no verified origin registration"
        };
        let (record, value) = if payload["record"].is_object() {
            (record, payload["record"].clone())
        } else {
            (None, Value::Null)
        };
        let key = format!("invalid:{}", digest(raw).trim_start_matches("sha256:"));
        self.insert(View::new(key, valid_task, record, value, Some(problem)));
    }

    fn insert(&mut self, view: View<'a>) {
        let index = *self
            .positions
            .entry(view.origin.clone())
            .or_insert(self.views.len());
        if index == self.views.len() {
            self.views.push(view);
        } else {
            self.views[index] = view;
        }
    }
}

struct View<'a> {
    origin: String,
    task: String,
    raw: Option<&'a RawValue>,
    record: Value,
    observations: Vec<Observation<'a>>,
    problem: Option<&'static str>,
}

impl<'a> View<'a> {
    fn new(
        origin: String,
        task: &str,
        raw: Option<&'a RawValue>,
        record: Value,
        problem: Option<&'static str>,
    ) -> Self {
        Self {
            origin,
            task: task.to_owned(),
            raw,
            record,
            observations: Vec::new(),
            problem,
        }
    }

    fn latest(&self) -> Latest<'_> {
        self.observations.last().map_or(
            Latest {
                sequence: 0,
                record_digest: &self.origin,
            },
            Observation::latest,
        )
    }

    fn observe(&mut self, event: &'a RawValue, raw: &'a RawValue, task: &Value, payload: &Value) {
        let expected = self.latest();
        let predecessor = &payload["predecessor"];
        let sequence = expected.sequence + 1;
        let numeric_sequence = predecessor["sequence"].as_f64().or_else(|| {
            predecessor["sequence"]
                .as_bool()
                .map(|value| if value { 1.0 } else { 0.0 })
        });
        let validated = || {
            if payload["sequence"].as_u64() != Some(sequence)
                || !super::design_events::exact(predecessor, &["sequence", "record_digest"])
                || numeric_sequence != Some(expected.sequence as f64)
                || predecessor["record_digest"] != expected.record_digest
                || task != &self.task
                || !payload["kind"].is_string()
                || !payload["fact"].is_object()
            {
                return None;
            }
            let field = |key| member(raw, key).expect("decoded observation member");
            let fact = field("fact");
            let digest_input = to_raw_value(&ObservationDigest {
                origin: &self.origin,
                sequence,
                predecessor: field("predecessor"),
                kind: field("kind"),
                fact,
            })
            .ok()?;
            let record_digest = payload["record_digest"].as_str()?.to_owned();
            if record_digest != digest(&digest_input) {
                return None;
            }
            Some(Observation {
                sequence,
                kind: serde_json::from_str(field("kind").get()).ok()?,
                fact,
                record_digest,
                ts: member(event, "ts"),
            })
        };
        match validated() {
            Some(item) => self.observations.push(item),
            None => self.problem = Some("the origin's observation chain is broken"),
        }
    }

    fn raw_member(&self, key: &str) -> Option<&RawValue> {
        self.raw.and_then(|raw| member(raw, key))
    }

    fn instance(&self) -> Option<&str> {
        self.record["task_identity"]["task_instance_id"].as_str()
    }

    fn operation(&self) -> Option<&str> {
        self.record["profile"]["operation"].as_str()
    }

    fn summary(&self, current: bool) -> Row<'_> {
        let last = |kind: &str| {
            self.observations
                .iter()
                .rev()
                .find(|item| item.kind == kind)
        };
        let resolution = last("verified-cleaned").or_else(|| last("ack-retained"));
        let quiescent = self.observations.iter().any(|item| {
            matches!(
                item.kind.as_str(),
                "exit-observed" | "failed" | "aborted" | "no-spawn" | "boot-settled"
            ) && item.fact_is("quiescent", "true")
        });
        let exposure = self
            .observations
            .iter()
            .find(|item| {
                item.kind == "exposure"
                    && matches!(
                        item.fact_text("state").as_deref(),
                        Some("committed" | "staged")
                    )
            })
            .map(|item| item.fact);
        let delivered = last("delivery-complete").is_some();
        let retired = last("retired").is_some();
        let ack_retained = last("retirement-ack-retained").is_some();
        let state = if self.problem.is_some() {
            "unknown"
        } else if let Some(item) = last("boot-settled").filter(|_| resolution.is_none()) {
            if item.fact_text("settle").as_deref() == Some("failed") {
                "FAILED"
            } else {
                "ABORTED"
            }
        } else {
            [
                ("retired", "RETIRED"),
                ("retirement-ack-retained", "ACK_RETAINED"),
                ("verified-cleaned", "VERIFIED_CLEANED"),
                ("ack-retained", "ACK_RETAINED"),
                ("cleanup-intent", "CLEANUP_INTENT"),
                ("delivery-complete", "DELIVERY_COMPLETE"),
                ("aborted", "ABORTED"),
                ("failed", "FAILED"),
                ("no-spawn", "ABORTED"),
                ("exit-observed", "EXIT_OBSERVED"),
                ("running", "RUNNING"),
                ("spawn-intent", "SPAWN_INTENT"),
            ]
            .into_iter()
            .find_map(|(kind, state)| last(kind).map(|_| state))
            .unwrap_or("PREPARED")
        };
        let mut blocked_by = Vec::new();
        if !quiescent {
            blocked_by.push("no recorded exit or settlement".to_owned());
        }
        if let Some(fact) = exposure {
            blocked_by.push(format!(
                "sticky exposure ({})",
                field_text(member(fact, "state"))
            ));
        }
        if resolution.is_some() {
            blocked_by.push(format!("already {state}"));
        }
        if !current {
            blocked_by.push(
                "no checked current unexpired authority on the origin's task instance".to_owned(),
            );
        }

        Row {
            origin: &self.origin,
            task: &self.task,
            run: self.raw_member("run"),
            manifest: self.raw_member("manifest"),
            state,
            latest: self.latest(),
            quiescent,
            delivered,
            exposure,
            task_basis_digest: self.raw_member("task_basis_digest"),
            task_instance_id: self
                .raw_member("task_identity")
                .and_then(|raw| member(raw, "task_instance_id")),
            operation: self
                .raw_member("profile")
                .and_then(|raw| member(raw, "operation")),
            problem: self.problem,
            retirement: Retirement {
                plan_sha256: self
                    .raw_member("retirement")
                    .and_then(|raw| member(raw, "sha256")),
                checkpoint: last("retirement-checkpoint"),
                retired,
                ack_retained,
            },
            eligibility: Eligibility {
                current_authority: current,
                cleanup: if blocked_by.is_empty() {
                    "eligible"
                } else {
                    "blocked"
                },
                blocked_by,
            },
            history: self
                .observations
                .iter()
                .map(|item| HistoryItem {
                    sequence: item.sequence,
                    kind: &item.kind,
                    record_digest: &item.record_digest,
                })
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct ObservationDigest<'a> {
    origin: &'a str,
    sequence: u64,
    predecessor: &'a RawValue,
    kind: &'a RawValue,
    fact: &'a RawValue,
}

#[derive(Serialize)]
struct Observation<'a> {
    sequence: u64,
    kind: String,
    fact: &'a RawValue,
    record_digest: String,
    ts: Option<&'a RawValue>,
}

impl Observation<'_> {
    fn latest(&self) -> Latest<'_> {
        Latest {
            sequence: self.sequence,
            record_digest: &self.record_digest,
        }
    }

    fn fact_text(&self, key: &str) -> Option<String> {
        serde_json::from_str(member(self.fact, key)?.get()).ok()
    }

    fn fact_is(&self, key: &str, value: &str) -> bool {
        member(self.fact, key).is_some_and(|raw| raw.get() == value)
    }
}

#[derive(Serialize)]
struct Latest<'a> {
    sequence: u64,
    record_digest: &'a str,
}

#[derive(Serialize)]
struct HistoryItem<'a> {
    sequence: u64,
    kind: &'a str,
    record_digest: &'a str,
}

#[derive(Serialize)]
struct Eligibility {
    current_authority: bool,
    cleanup: &'static str,
    blocked_by: Vec<String>,
}

#[derive(Serialize)]
struct Retirement<'a> {
    plan_sha256: Option<&'a RawValue>,
    checkpoint: Option<&'a Observation<'a>>,
    retired: bool,
    ack_retained: bool,
}

#[derive(Serialize)]
struct Row<'a> {
    origin: &'a str,
    task: &'a str,
    run: Option<&'a RawValue>,
    manifest: Option<&'a RawValue>,
    state: &'static str,
    latest: Latest<'a>,
    quiescent: bool,
    delivered: bool,
    exposure: Option<&'a RawValue>,
    task_basis_digest: Option<&'a RawValue>,
    task_instance_id: Option<&'a RawValue>,
    operation: Option<&'a RawValue>,
    problem: Option<&'static str>,
    retirement: Retirement<'a>,
    eligibility: Eligibility,
    history: Vec<HistoryItem<'a>>,
}

#[derive(Serialize)]
struct Report<'a> {
    task: &'a str,
    run: &'a str,
    origins: Vec<Row<'a>>,
}

impl Report<'_> {
    fn text(&self) -> String {
        let task = self.task;
        let run = self.run;
        if self.origins.is_empty() {
            return format!(
                "OAH_DESIGN_TASK_RUN task={task} run={run} origins=0: the run delivered its design inline (or had none), so it has no design transport origin\n"
            );
        }
        let mut text = String::new();
        for row in &self.origins {
            let origin = row.origin;
            writeln!(text, "OAH_DESIGN_TASK_RUN task={task} run={run} origin={origin} state={} quiescent={} delivered={}", row.state, row.quiescent, row.delivered).unwrap();
            let expect = format!(
                "--evidence-plan {} --expect-origin {origin} --expect-record {}:{} --expect-task-basis {}",
                field_text(row.manifest),
                row.latest.sequence,
                row.latest.record_digest,
                field_text(row.task_basis_digest)
            );
            writeln!(text, "  expect: {expect}").unwrap();
            let settle = if row.quiescent {
                ""
            } else {
                " --settle aborted"
            };
            writeln!(
                text,
                "  run: oah design task {task} --run {run} --transport-cleanup {expect}{settle}"
            )
            .unwrap();
            if !row.quiescent {
                text.push_str("  note: only after confirming the original runner stopped; use failed for a failed run\n");
            }
            if let Some(exposure) = row.exposure {
                writeln!(
                    text,
                    "  exposure: {} — {} (sticky)",
                    field_text(member(exposure, "state")),
                    field_text(member(exposure, "why"))
                )
                .unwrap();
            }
            write!(text, "  cleanup: {}", row.eligibility.cleanup).unwrap();
            if !row.eligibility.blocked_by.is_empty() {
                write!(text, " ({})", row.eligibility.blocked_by.join("; ")).unwrap();
            }
            text.push('\n');
            for item in &row.history {
                writeln!(text, "  {:>3} {}", item.sequence, item.kind).unwrap();
            }
        }
        text
    }
}

fn field_text(raw: Option<&RawValue>) -> String {
    let value = raw.and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok());
    match value {
        Some(Value::String(text)) => text,
        other => crate::review::license::python_repr(other.as_ref()),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TransportObservation {
    #[allow(dead_code)]
    pub sequence: u64,
    pub kind: String,
    pub fact: Value,
    #[allow(dead_code)]
    pub record_digest: String,
    pub ts: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct TransportView {
    pub origin: String,
    pub task: String,
    pub record: Value,
    pub observations: Vec<TransportObservation>,
    pub problem: Option<&'static str>,
}

impl TransportView {
    pub(crate) fn last(&self, kinds: &[&str]) -> Option<&TransportObservation> {
        self.observations
            .iter()
            .rev()
            .find(|item| kinds.contains(&item.kind.as_str()))
    }

    pub(crate) fn spawned(&self) -> bool {
        self.observations
            .iter()
            .any(|item| item.kind == "spawn-intent")
    }

    pub(crate) fn quiescent(&self) -> bool {
        self.observations.iter().any(|item| {
            matches!(
                item.kind.as_str(),
                "exit-observed" | "failed" | "aborted" | "no-spawn" | "boot-settled"
            ) && item.fact.get("quiescent") == Some(&Value::Bool(true))
        })
    }

    pub(crate) fn exposure(&self) -> Option<&Value> {
        self.observations
            .iter()
            .find(|item| {
                item.kind == "exposure"
                    && matches!(
                        item.fact.get("state").and_then(Value::as_str),
                        Some("committed" | "staged")
                    )
            })
            .map(|item| &item.fact)
    }

    pub(crate) fn delivered(&self) -> bool {
        self.observations
            .iter()
            .any(|item| item.kind == "delivery-complete")
    }

    pub(crate) fn resolution(&self) -> Option<&TransportObservation> {
        self.last(&["verified-cleaned", "ack-retained"])
    }

    pub(crate) fn has_retirement(&self) -> bool {
        self.record.get("retirement").is_some_and(|value| {
            !value.is_null() && value.as_object().is_none_or(|map| !map.is_empty())
        })
    }

    pub(crate) fn state(&self) -> &'static str {
        if self.problem.is_some() {
            return "unknown";
        }
        let has = |kind: &str| self.observations.iter().any(|item| item.kind == kind);
        if let Some(settled) = self.last(&["boot-settled"])
            && self.resolution().is_none()
        {
            return if settled.fact.get("settle").and_then(Value::as_str) == Some("failed") {
                "FAILED"
            } else {
                "ABORTED"
            };
        }
        for (kind, name) in [
            ("retired", "RETIRED"),
            ("retirement-ack-retained", "ACK_RETAINED"),
            ("verified-cleaned", "VERIFIED_CLEANED"),
            ("ack-retained", "ACK_RETAINED"),
            ("cleanup-intent", "CLEANUP_INTENT"),
            ("delivery-complete", "DELIVERY_COMPLETE"),
            ("aborted", "ABORTED"),
            ("failed", "FAILED"),
            ("no-spawn", "ABORTED"),
            ("exit-observed", "EXIT_OBSERVED"),
            ("running", "RUNNING"),
            ("spawn-intent", "SPAWN_INTENT"),
        ] {
            if has(kind) {
                return name;
            }
        }
        "PREPARED"
    }
}

pub(crate) fn replay_transport_lines(lines: &[Vec<u8>]) -> Vec<TransportView> {
    let mut replay = Replay::default();
    let mut fallback = Vec::new();
    for line in lines {
        let Ok(text) = std::str::from_utf8(line) else {
            fallback.push(TransportView {
                origin: format!(
                    "invalid:{}",
                    super::digest(line).trim_start_matches("sha256:")
                ),
                task: String::new(),
                record: Value::Null,
                observations: Vec::new(),
                problem: Some("a malformed transport event cannot establish origin absence"),
            });
            continue;
        };
        let (Ok(raw), Ok(event)) = (
            serde_json::from_str::<&RawValue>(text),
            serde_json::from_str::<Value>(text),
        ) else {
            fallback.push(TransportView {
                origin: format!(
                    "invalid:{}",
                    super::digest(line).trim_start_matches("sha256:")
                ),
                task: String::new(),
                record: Value::Null,
                observations: Vec::new(),
                problem: Some("a malformed transport event cannot establish origin absence"),
            });
            continue;
        };
        let kind =
            member(raw, "event").and_then(|kind| serde_json::from_str::<String>(kind.get()).ok());
        if let Some(kind @ ("design_transport_origin" | "design_transport_observation")) =
            kind.as_deref()
        {
            replay.event(raw, event, kind == "design_transport_origin");
        }
    }
    let mut views: Vec<TransportView> = replay
        .views
        .into_iter()
        .map(|view| TransportView {
            origin: view.origin,
            task: view.task,
            record: view.record,
            observations: view
                .observations
                .into_iter()
                .map(|obs| TransportObservation {
                    sequence: obs.sequence,
                    kind: obs.kind,
                    fact: serde_json::from_str(obs.fact.get()).unwrap_or(Value::Null),
                    record_digest: obs.record_digest,
                    ts: obs
                        .ts
                        .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok()),
                })
                .collect(),
            problem: view.problem,
        })
        .collect();
    views.extend(fallback);
    views
}
