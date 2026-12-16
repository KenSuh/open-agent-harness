//! Task need records for skills find and select. The caller supplies the verified packet, lease and design facts.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use crate::Coded;
use crate::design_coverage::{self as coverage, QUERY_TEMPLATES, query_templates};
use crate::design_records::valid_digest;
use crate::intent::{BEGIN, END, python_repr};
use crate::lease_document::source_decode_reason;
use crate::review::json::{canonical, sha256_hex};

pub const NEEDS_LIMIT: usize = 64;
pub const NEEDS_BYTES: usize = 65_536;
pub const INVALID_CODE: &str = "OAH_SKILL_NEEDS_INVALID";
pub const PLATFORM: &str = if cfg!(target_os = "macos") {
    "macos"
} else if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "linux") {
    "linux"
} else {
    "any"
};

const NEED_KEYS: &[&str] = &[
    "version",
    "id",
    "task",
    "subtask",
    "dispatch_stage",
    "kind",
    "risk",
    "packet",
    "scope",
    "requirement",
    "design",
    "tech",
    "platform",
    "compatibility",
    "required",
    "policy_digest",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsInvalid {
    reason: &'static str,
    detail: String,
}

impl NeedsInvalid {
    pub fn reason(&self) -> &'static str {
        self.reason
    }
}

impl Coded for NeedsInvalid {
    fn code(&self) -> &'static str {
        INVALID_CODE
    }

    fn message(&self) -> String {
        self.detail.clone()
    }
}

impl fmt::Display for NeedsInvalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{INVALID_CODE}({}): {}", self.reason, self.detail)
    }
}

impl std::error::Error for NeedsInvalid {}

fn invalid(reason: &'static str, detail: impl Into<String>) -> NeedsInvalid {
    NeedsInvalid {
        reason,
        detail: detail.into(),
    }
}

fn malformed(detail: impl Into<String>) -> NeedsInvalid {
    invalid("malformed", detail)
}

fn stale(detail: impl Into<String>) -> NeedsInvalid {
    invalid("stale", detail)
}

fn scope_error(scope: &[&str]) -> NeedsInvalid {
    invalid(
        "scope",
        format!(
            "a need's scope is inside the packet's scope ({})",
            scope.join(", ")
        ),
    )
}

pub struct TaskBasis<'a> {
    pub task: &'a str,
    pub text: &'a str,
    pub intent: &'a Value,
    pub scope: &'a [&'a str],
    pub axes: &'a BTreeMap<&'a str, (&'a str, &'a str)>,
    pub lease: (&'a str, u64),
    pub design: Option<DesignBasis<'a>>,
    pub platform: &'a str,
    /// A design binding may predate its first accepted coverage part.
    pub bound: bool,
}

pub struct DesignBasis<'a> {
    reference: &'a Value,
    coverage_basis: String,
    record: coverage::CoverageRecord,
}

impl<'a> DesignBasis<'a> {
    pub(super) fn coverage(&self) -> &coverage::CoverageRecord {
        &self.record
    }

    /// The caller supplies the accepted design ref and its original coverage text.
    pub fn from_accepted(
        reference: &'a Value,
        text: &str,
    ) -> Result<Self, coverage::CoverageError> {
        Ok(Self {
            reference,
            coverage_basis: sha(text.as_bytes()),
            record: coverage::parse(text)?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequirementSource {
    PacketIntent,
    PacketInstructions,
}

impl RequirementSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::PacketIntent => "packet-intent",
            Self::PacketInstructions => "packet-instructions",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RequirementRange {
    pub source: RequirementSource,
    pub offset: Option<usize>,
    pub length: Option<usize>,
}

impl Default for RequirementRange {
    fn default() -> Self {
        Self {
            source: RequirementSource::PacketIntent,
            offset: None,
            length: None,
        }
    }
}

impl TaskBasis<'_> {
    pub fn source_digest(&self) -> String {
        sha(self.text.as_bytes())
    }

    pub fn section(&self, source: RequirementSource) -> Result<Range<usize>, NeedsInvalid> {
        // Match Python splitlines(keepends=True) so only CR and LF may be trimmed from marker lines.
        static BREAK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\r\n|[\n\r\x0B\x0C\x1C-\x1E\u{85}\u{2028}\u{2029}]").unwrap()
        });
        let mut marks = Vec::with_capacity(2);
        let mut offset = 0;
        for end in BREAK
            .find_iter(self.text)
            .map(|part| part.end())
            .chain([self.text.len()])
        {
            let line = self.text[offset..end].trim_end_matches(['\r', '\n']);
            if matches!(line, BEGIN | END) {
                marks.push((line, offset, end));
            }
            offset = end;
        }
        let [(BEGIN, start, _), (END, _, end)] = marks.as_slice() else {
            return Err(stale("the packet has no single intent section"));
        };
        Ok(match source {
            RequirementSource::PacketIntent => *start..*end,
            RequirementSource::PacketInstructions => *end..self.text.len(),
        })
    }

    pub fn requirement(&self, range: RequirementRange) -> Result<Value, NeedsInvalid> {
        let section = self.section(range.source)?;
        let offset = range.offset.unwrap_or(section.start);
        let length = range.length.unwrap_or(section.len());
        let source = range.source.as_str();
        let end = offset
            .checked_add(length)
            .filter(|&end| offset >= section.start && length >= 1 && end <= section.end)
            .ok_or_else(|| range_error(source, offset, length))?;
        Ok(json!({
            "source": source, "offset": offset, "length": length,
            "sha256": sha(&self.text.as_bytes()[offset..end]),
        }))
    }

    fn packet(&self) -> Value {
        json!({"source_digest": self.source_digest(), "intent": self.intent})
    }
}

fn range_error(source: &str, offset: impl fmt::Display, length: impl fmt::Display) -> NeedsInvalid {
    stale(format!(
        "the requirement range {offset}+{length} is outside the packet's {source}"
    ))
}

#[derive(Debug, Default)]
pub struct NeedOptions<'a> {
    pub subtask: Option<&'a str>,
    pub requirement: RequirementRange,
    pub tech: &'a [(&'a str, &'a str)],
    pub constraints: &'a [&'a str],
    pub scope: Option<&'a [&'a str]>,
    pub required: bool,
    pub stage: Option<&'a str>,
    pub check: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct TaskSkillNeedV1(Value);

impl TaskSkillNeedV1 {
    pub fn as_value(&self) -> &Value {
        &self.0
    }
}

fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(bytes))
}

pub fn tech_entries(pairs: &[(&str, &str)]) -> Result<Vec<Value>, NeedsInvalid> {
    let mut entries = BTreeMap::new();
    for &(label, value) in pairs {
        let allowed = coverage::tech_values(label)
            .filter(|_| !entries.contains_key(label))
            .ok_or_else(|| {
                malformed(format!(
                    "technology label {} is unknown or named twice",
                    python_repr(label)
                ))
            })?;
        let catalogued = allowed.contains(&value);
        if !catalogued && !coverage::is_local_tech_value(value) {
            return Err(malformed(format!(
                "{label} is one of {} or other:<id>",
                allowed.join(", ")
            )));
        }
        let public = (catalogued && !matches!(value, "none" | "other")).then_some(value);
        entries.insert(
            label,
            json!({
                "label": label, "value": value, "public_token": public, "version_token": null,
            }),
        );
    }
    Ok(entries.into_values().collect())
}

fn within(path: &str, scope: &[&str]) -> bool {
    fn anchor(path: &str) -> &str {
        if path.starts_with("//") && !path.starts_with("///") {
            "//"
        } else if path.starts_with('/') {
            "/"
        } else {
            ""
        }
    }
    fn parts(path: &str) -> impl Iterator<Item = &str> {
        path.split('/').filter(|part| !matches!(*part, "" | "."))
    }
    scope.iter().any(|&entry| {
        entry == "repo"
            || (anchor(entry) == anchor(path) && {
                let mut inner = parts(path);
                parts(entry).all(|part| inner.next() == Some(part))
            })
    })
}

pub fn need(
    basis: &TaskBasis<'_>,
    dispatch_stage: &str,
    policy: &str,
    options: NeedOptions<'_>,
) -> Result<TaskSkillNeedV1, NeedsInvalid> {
    let constraints: BTreeSet<_> = options.constraints.iter().copied().collect();
    build(
        basis,
        dispatch_stage,
        policy,
        options,
        &sha(canonical(&json!(constraints)).as_bytes()),
    )
}

fn build(
    basis: &TaskBasis<'_>,
    dispatch_stage: &str,
    policy: &str,
    options: NeedOptions<'_>,
    constraints_digest: &str,
) -> Result<TaskSkillNeedV1, NeedsInvalid> {
    let (kind, risk) = basis.axes.get(dispatch_stage).ok_or_else(|| {
        malformed(format!(
            "dispatch stage {} is one of {}",
            python_repr(dispatch_stage),
            basis.axes.keys().copied().collect::<Vec<_>>().join(", "),
        ))
    })?;
    if options.subtask.is_some_and(|id| {
        id.len() > 64
            || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    }) {
        return Err(malformed(
            "a subtask id is 1-64 letters, digits, dots, underscores or hyphens",
        ));
    }
    let entries = tech_entries(options.tech)?;
    let runtime = entries
        .iter()
        .find(|entry| entry["label"] == "runtime")
        .and_then(|entry| entry["public_token"].as_str());
    let design = if let Some(design) = &basis.design {
        if !options
            .stage
            .is_some_and(|stage| coverage::stage_has_check(stage, options.check))
        {
            return Err(malformed(
                "a design-bound task's need names its design stage and one of that stage's checks",
            ));
        }
        json!({"ref": design.reference, "coverage_basis": design.coverage_basis,
               "stage": options.stage, "check": options.check})
    } else {
        if options.stage.is_some() || options.check.is_some() {
            return Err(malformed(
                "a task without a design names no design stage or check",
            ));
        }
        Value::Null
    };
    let paths: BTreeSet<_> = options
        .scope
        .unwrap_or(basis.scope)
        .iter()
        .copied()
        .collect();
    if paths.is_empty() || !paths.iter().all(|path| within(path, basis.scope)) {
        return Err(scope_error(basis.scope));
    }
    let mut record = json!({
        "version": 1, "task": basis.task, "subtask": options.subtask,
        "dispatch_stage": dispatch_stage, "kind": kind, "risk": risk,
        "packet": basis.packet(), "scope": paths, "requirement": basis.requirement(options.requirement)?,
        "design": design, "tech": entries, "platform": basis.platform,
        "compatibility": {"runtime": runtime, "constraints_digest": constraints_digest},
        "required": options.required, "policy_digest": policy,
    });
    record["id"] = json!(sha(canonical(&record).as_bytes()));
    Ok(TaskSkillNeedV1(record))
}

pub fn derive(
    basis: &TaskBasis<'_>,
    dispatch_stage: &str,
    policy: &str,
) -> Result<Vec<TaskSkillNeedV1>, NeedsInvalid> {
    let Some(design) = &basis.design else {
        return if basis.bound {
            Ok(Vec::new())
        } else {
            Ok(vec![need(
                basis,
                dispatch_stage,
                policy,
                NeedOptions::default(),
            )?])
        };
    };
    let record = design.record.as_value();
    let mut wanted = Vec::new();
    for row in record["stages"]
        .as_array()
        .expect("validated coverage stages")
    {
        let stage = row["id"].as_str().expect("validated coverage stage");
        for item in row["needs"].as_array().expect("validated coverage needs") {
            let stages = item["dispatch_stages"]
                .as_array()
                .expect("validated dispatch stages");
            let condition = item["condition"]
                .as_str()
                .expect("validated coverage condition");
            if !stages.iter().any(|stage| stage == dispatch_stage)
                || item["invocation"] == "user-only"
                || design.record.condition_holds(condition) == Some(false)
            {
                continue;
            }
            let key = (stage, item["check"].as_str());
            let required = version_one(&item["required"]);
            if let Some((_, existing)) = wanted.iter_mut().find(|(entry, _)| *entry == key) {
                *existing |= required;
            } else {
                wanted.push((key, required));
            }
        }
    }
    wanted
        .into_iter()
        .take(NEEDS_LIMIT)
        .map(|((stage, check), required)| {
            let tech: Vec<_> = query_templates(stage, check)
                .iter()
                .filter_map(|&(label, _)| {
                    record["tech"][label]["value"]
                        .as_str()
                        .map(|value| (label, value))
                })
                .collect();
            need(
                basis,
                dispatch_stage,
                policy,
                NeedOptions {
                    tech: &tech,
                    required,
                    stage: Some(stage),
                    check,
                    ..Default::default()
                },
            )
        })
        .collect()
}

fn exact_keys(value: &Value, keys: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == keys.len() && keys.iter().all(|key| object.contains_key(*key))
    })
}

fn version_one(value: &Value) -> bool {
    value == true || value.as_f64() == Some(1.0)
}

fn wire_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| wire_eq(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| wire_eq(a, b)))
        }
        (Value::Bool(a), Value::Number(b)) | (Value::Number(b), Value::Bool(a)) => {
            b.as_f64() == Some(if *a { 1.0 } else { 0.0 })
        }
        (Value::Number(a), Value::Number(b)) if a.is_f64() != b.is_f64() => {
            let (float, integer) = if a.is_f64() { (a, b) } else { (b, a) };
            float.as_f64().is_some_and(|n| {
                n.fract() == 0.0 && integer.to_string().parse::<i128>().ok() == Some(n as i128)
            })
        }
        _ => a == b,
    }
}

fn repr(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), python_repr)
}

fn optional_text<'a>(value: &'a Value, detail: &str) -> Result<Option<&'a str>, NeedsInvalid> {
    if value.is_null() {
        Ok(None)
    } else {
        value.as_str().map(Some).ok_or_else(|| malformed(detail))
    }
}

fn read_range(req: &Value) -> Result<RequirementRange, NeedsInvalid> {
    let shape = || {
        malformed(
            "requirement is {source, offset, length, sha256} over packet-intent or packet-instructions",
        )
    };
    if !exact_keys(req, &["source", "offset", "length", "sha256"]) {
        return Err(shape());
    }
    let source = match req["source"].as_str() {
        Some("packet-intent") => RequirementSource::PacketIntent,
        Some("packet-instructions") => RequirementSource::PacketInstructions,
        _ => return Err(shape()),
    };
    let offset = &req["offset"];
    let length = &req["length"];
    if [offset, length].iter().any(|v| !v.is_i64() && !v.is_u64()) {
        return Err(shape());
    }
    let to_size = |value: &Value| {
        value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| range_error(source.as_str(), offset, length))
    };
    Ok(RequirementRange {
        source,
        offset: Some(to_size(offset)?),
        length: Some(to_size(length)?),
    })
}

pub fn verify(
    item: &Value,
    basis: &TaskBasis<'_>,
    policy: &str,
) -> Result<TaskSkillNeedV1, NeedsInvalid> {
    if !exact_keys(item, NEED_KEYS) {
        return Err(malformed("a need has exactly the TaskSkillNeedV1 fields"));
    }
    if !version_one(&item["version"]) {
        return Err(malformed(format!(
            "need version {} is not 1",
            repr(&item["version"])
        )));
    }
    if item["task"] != basis.task {
        return Err(invalid(
            "foreign",
            format!(
                "the need is for task {}, not {}",
                repr(&item["task"]),
                basis.task
            ),
        ));
    }
    if !wire_eq(&item["packet"], &basis.packet()) {
        return Err(stale(
            "the packet or its accepted intent changed since the need was written; derive the needs again with oah skills find --task",
        ));
    }
    let req = &item["requirement"];
    let requirement = read_range(req)?;
    if basis.requirement(requirement)?["sha256"] != req["sha256"] {
        return Err(stale(
            "the packet bytes at the requirement range changed; oah never takes replacement text from a needs file",
        ));
    }
    let shape = || malformed("tech is a list of {label, value, public_token, version_token}");
    let tech = item["tech"]
        .as_array()
        .filter(|entries| {
            entries.iter().all(|entry| {
                exact_keys(entry, &["label", "value", "public_token", "version_token"])
            })
        })
        .ok_or_else(shape)?;
    if tech.iter().any(|entry| !entry["version_token"].is_null()) {
        return Err(malformed(
            "this release catalogues no public version terms; keep versions in local constraints",
        ));
    }
    let design = &item["design"];
    let (stage, check) = if design.is_null() {
        if basis.design.is_some() {
            return Err(stale(
                "the task is now bound to an accepted design; derive its needs again",
            ));
        }
        (None, None)
    } else {
        if !exact_keys(design, &["ref", "coverage_basis", "stage", "check"]) {
            return Err(malformed(
                "design is {ref, coverage_basis, stage, check} or null",
            ));
        }
        if !basis.design.as_ref().is_some_and(|basis| {
            wire_eq(&design["ref"], basis.reference)
                && design["coverage_basis"] == basis.coverage_basis
        }) {
            return Err(stale(
                "the task's accepted design or its coverage changed since the need was written",
            ));
        }
        let detail =
            "a design-bound task's need names its design stage and one of that stage's checks";
        (
            optional_text(&design["stage"], detail)?,
            optional_text(&design["check"], detail)?,
        )
    };
    let compatibility = &item["compatibility"];
    let constraints_digest = compatibility["constraints_digest"]
        .as_str()
        .filter(|value| valid_digest(value))
        .filter(|_| exact_keys(compatibility, &["runtime", "constraints_digest"]))
        .ok_or_else(|| malformed("compatibility is {runtime, constraints_digest}"))?;
    if item["platform"] != basis.platform {
        return Err(stale(format!(
            "the need is for platform {}, this machine is {}",
            repr(&item["platform"]),
            basis.platform
        )));
    }
    if item["policy_digest"] != policy {
        return Err(stale(
            "the discovery settings changed since the need was written",
        ));
    }
    let shape = || malformed("required is true or false and scope is a list of paths");
    let required = item["required"].as_bool().ok_or_else(shape)?;
    let scope: Vec<_> = item["scope"]
        .as_array()
        .ok_or_else(shape)?
        .iter()
        .map(|path| path.as_str().ok_or_else(|| scope_error(basis.scope)))
        .collect::<Result<_, _>>()?;
    let tech: Vec<_> = tech
        .iter()
        .map(|entry| {
            let label = entry["label"]
                .as_str()
                .ok_or_else(|| malformed("a technology label must be a string"))?;
            let value = entry["value"]
                .as_str()
                .ok_or_else(|| malformed("a technology value must be a string"))?;
            Ok((label, value))
        })
        .collect::<Result<_, _>>()?;
    let dispatch_stage = item["dispatch_stage"]
        .as_str()
        .ok_or_else(|| malformed("a dispatch stage must be a string"))?;
    let subtask = optional_text(
        &item["subtask"],
        "a subtask id is 1-64 letters, digits, dots, underscores or hyphens",
    )?;
    let rebuilt = build(
        basis,
        dispatch_stage,
        policy,
        NeedOptions {
            subtask,
            requirement,
            tech: &tech,
            scope: Some(&scope),
            required,
            stage,
            check,
            ..Default::default()
        },
        constraints_digest,
    )?;
    if !wire_eq(rebuilt.as_value(), item) {
        return Err(stale(
            "the need does not match the task as it is now (kind, risk, scope, technology or its id); derive the needs again with oah skills find --task",
        ));
    }
    Ok(rebuilt)
}

pub fn parse_needs(
    raw: &[u8],
    basis: &TaskBasis<'_>,
    policy: &str,
) -> Result<Vec<TaskSkillNeedV1>, NeedsInvalid> {
    if raw.len() > NEEDS_BYTES {
        return Err(malformed(format!(
            "a needs file is at most {NEEDS_BYTES} bytes"
        )));
    }
    let text = std::str::from_utf8(raw).map_err(|_| malformed("is not UTF-8"))?;
    let json_error = |reason: &str| {
        malformed(format!(
            "is not valid JSON ({})",
            reason.chars().take(80).collect::<String>()
        ))
    };
    if let Some(reason) = source_decode_reason(text) {
        return Err(json_error(&reason));
    }
    let data: Value = serde_json::from_str(text).map_err(|error| {
        if error.to_string().starts_with("recursion limit exceeded") {
            malformed("nests too deeply")
        } else {
            json_error(&error.to_string())
        }
    })?;
    let mut pending = vec![(&data, 1)];
    while let Some((value, depth)) = pending.pop() {
        if depth > 32 {
            return Err(malformed("nests deeper than 32 levels"));
        }
        match value {
            Value::Object(object) => {
                pending.extend(object.values().map(|child| (child, depth + 1)))
            }
            Value::Array(items) => pending.extend(items.iter().map(|child| (child, depth + 1))),
            _ => {}
        }
    }
    resolve_needs(&data, basis, policy)
}

pub fn resolve_needs(
    data: &Value,
    basis: &TaskBasis<'_>,
    policy: &str,
) -> Result<Vec<TaskSkillNeedV1>, NeedsInvalid> {
    let needs = data["needs"]
        .as_array()
        .filter(|items| !items.is_empty() && items.len() <= NEEDS_LIMIT)
        .filter(|_| {
            exact_keys(data, &["version", "task", "needs"]) && version_one(&data["version"])
        })
        .ok_or_else(|| {
            malformed(format!(
                "a needs file is {{version: 1, task, needs: [1 to {NEEDS_LIMIT} needs]}}"
            ))
        })?;
    if data["task"] != basis.task {
        return Err(invalid(
            "foreign",
            format!(
                "the needs file is for task {}, not {}",
                repr(&data["task"]),
                basis.task
            ),
        ));
    }
    let result: Vec<_> = needs
        .iter()
        .map(|item| verify(item, basis, policy))
        .collect::<Result<_, _>>()?;
    let ids: HashSet<_> = result
        .iter()
        .map(|item| item.0["id"].as_str().expect("built need id"))
        .collect();
    if ids.len() != result.len() {
        return Err(malformed("the needs file names one need twice"));
    }
    Ok(result)
}

pub fn needs_file(task: &str, needs: &[TaskSkillNeedV1]) -> Value {
    json!({"version": 1, "task": task, "needs": needs})
}

pub fn queries(item: &TaskSkillNeedV1) -> (Vec<Value>, Vec<Value>) {
    let tech = item.0["tech"].as_array().expect("built need technology");
    let tokens: BTreeMap<_, _> = tech
        .iter()
        .map(|entry| {
            (
                entry["label"].as_str().expect("built need label"),
                entry["public_token"].as_str(),
            )
        })
        .collect();
    let design = &item.0["design"];
    let templates: Vec<_> = if design.is_null() {
        QUERY_TEMPLATES
            .iter()
            .flat_map(|(_, _, templates)| templates.iter().copied())
            .filter(|(label, _)| tokens.contains_key(label))
            .collect()
    } else {
        query_templates(
            design["stage"].as_str().expect("built need design stage"),
            design["check"].as_str(),
        )
        .to_vec()
    };
    let (mut public, mut local, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    for (label, phrase) in templates {
        let defer = || {
            let labels: Vec<_> = (!label.is_empty()).then_some(label).into_iter().collect();
            let template = if label.is_empty() {
                phrase.to_owned()
            } else {
                format!("{{{label}}} {phrase}")
            };
            json!({"template": template, "reason": "public-term-required", "labels": labels})
        };
        let (text, used) = if label.is_empty() {
            (phrase.to_owned(), json!({}))
        } else if let Some(Some(token)) = tokens.get(label) {
            (format!("{token} {phrase}"), json!({label: token}))
        } else {
            local.push(defer());
            continue;
        };
        // Both the phrase and any substituted token come from the closed public catalog.
        if seen.insert(text.clone()) {
            if text.len() <= 60 {
                public.push(json!({"text": text, "used": used}));
            } else {
                local.push(defer());
            }
        }
    }
    (public, local)
}

pub fn answerable(item: &TaskSkillNeedV1) -> bool {
    let (public, local) = queries(item);
    !public.is_empty() || !local.is_empty() || !item.0["design"].is_null()
}

pub fn installed_terms(needs: &[TaskSkillNeedV1]) -> Vec<String> {
    let mut terms = BTreeSet::new();
    for need in needs {
        for query in queries(need).0 {
            let text = query["text"].as_str().expect("built public query");
            terms.extend(text.split_whitespace().map(str::to_owned));
        }
        for entry in need.0["tech"].as_array().expect("built need technology") {
            let value = entry["value"]
                .as_str()
                .expect("built need technology value");
            if !matches!(value, "none" | "other") {
                terms.insert(value.strip_prefix("other:").unwrap_or(value).to_owned());
            }
        }
    }
    terms.into_iter().collect()
}
