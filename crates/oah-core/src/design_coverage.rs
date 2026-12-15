use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write};
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value, json, value::RawValue};

use crate::Coded;
use crate::design_records::valid_digest;
use crate::design_sources::escape_diff_text;
use crate::fsx::Fingerprint;
use crate::lease_document::{json_tokens, source_decode_reason};
use crate::models_records::ascii_json;

pub const PART: &str = "coverage";
pub const CATALOG: &str = "oah-design-stages/v1";
pub const MAX_BYTES: usize = 256 * 1024;
pub const INVALID_CODE: &str = "OAH_COVERAGE_INVALID";
pub const EDITED_CODE: &str = "OAH_COVERAGE_EDITED";

const FENCE: &str = "```oah-coverage";
const MAX_NEEDS: usize = 64;
const MAX_GAPS: usize = 64;
const MAX_AUX: usize = 128;
const LIST_LIMIT: usize = 32;
const CHECK_STATUSES: &[&str] = &["open", "answered", "proposed", "deferred", "not-applicable"];
const IMPACTS: &[&str] = &["minor", "outcome"];
const GAP_HANDLERS: &[&str] = &["oah-questions", "official-docs", "research"];
const RESOLVE_BY: &[&str] = &[
    "before-implementation",
    "before-release",
    "after-first-release",
];
const SEEDS: &[&str] = &[
    "M1", "M2", "O1", "S1", "S2", "W1", "W2", "W3", "W4", "P1", "W5", "W6", "M3", "M4", "M5", "M6",
    "M7", "O2",
];

struct Stage {
    id: &'static str,
    en: &'static str,
    ko: &'static str,
    may_be_na: bool,
    checks: &'static [&'static str],
}

const STAGES: &[Stage] = &[
    Stage {
        id: "purpose",
        en: "Purpose and scope",
        ko: "목적·범위",
        may_be_na: false,
        checks: &["users", "outcome", "first-scope", "terms", "open-decisions"],
    },
    Stage {
        id: "behavior",
        en: "Behavior",
        ko: "행동",
        may_be_na: false,
        checks: &[
            "normal-flow",
            "failure-flow",
            "cancel-flow",
            "resume-flow",
            "user-result",
        ],
    },
    Stage {
        id: "data",
        en: "Data",
        ko: "데이터",
        may_be_na: false,
        checks: &["entities", "ownership", "lifetime", "integrity"],
    },
    Stage {
        id: "access",
        en: "Access rules",
        ko: "권한",
        may_be_na: true,
        checks: &[
            "subjects",
            "rules",
            "cross-owner-counterexample",
            "enforcement-point",
        ],
    },
    Stage {
        id: "server",
        en: "Server and external work",
        ko: "서버·외부 작업",
        may_be_na: true,
        checks: &[
            "responsibilities",
            "api-contract",
            "secrets",
            "external-effects",
        ],
    },
    Stage {
        id: "payment",
        en: "Payment (optional)",
        ko: "결제(선택)",
        may_be_na: true,
        checks: &[
            "state-transitions",
            "failure-refund-cancel",
            "duplicate-out-of-order-missing",
            "server-confirmation",
            "reconciliation-owner",
        ],
    },
    Stage {
        id: "quality",
        en: "Quality and operations",
        ko: "품질·운영",
        may_be_na: false,
        checks: &[
            "platforms",
            "cost-performance",
            "observability",
            "deploy-rollback",
            "recovery-scenario",
            "accessibility",
        ],
    },
    Stage {
        id: "materials",
        en: "Materials and languages",
        ko: "재료·언어",
        may_be_na: false,
        checks: &[
            "stack-options",
            "sources-licenses",
            "adoption",
            "unverified",
            "first-scope-done",
            "module-boundaries",
        ],
    },
    Stage {
        id: "confirm",
        en: "Design confirmation",
        ko: "설계 확인",
        may_be_na: false,
        checks: &[
            "intent-alignment",
            "first-implementation-scope",
            "completion-criteria",
            "packet-ready",
        ],
    },
];

const TECH: &[(&str, &[&str])] = &[
    ("ui", &["web", "mobile", "desktop", "cli", "none"]),
    (
        "database",
        &["postgresql", "mysql", "sqlite", "mongodb", "none"],
    ),
    ("platform", &["supabase", "firebase", "none"]),
    (
        "auth",
        &["password", "oauth", "passkey", "magic-link", "none"],
    ),
    ("payment-provider", &["stripe", "toss", "paddle", "none"]),
    (
        "hosting",
        &["static", "server", "serverless", "local", "none"],
    ),
    ("durable-workflow", &["temporal", "none"]),
    (
        "runtime",
        &["python", "node", "rust", "go", "java", "dotnet", "other"],
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageError {
    code: &'static str,
    detail: String,
}

impl Coded for CoverageError {
    fn code(&self) -> &'static str {
        self.code
    }

    fn message(&self) -> String {
        self.detail.clone()
    }
}

impl fmt::Display for CoverageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for CoverageError {}

fn invalid(detail: impl Into<String>) -> CoverageError {
    CoverageError {
        code: INVALID_CODE,
        detail: detail.into(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageRecord(Value);

fn keys<'a>(
    value: &'a Value,
    expected: &[&str],
    what: &str,
) -> Result<&'a Map<String, Value>, CoverageError> {
    value
        .as_object()
        .filter(|object| {
            object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
        })
        .ok_or_else(|| {
            invalid(format!(
                "{what} must have exactly the keys {}",
                expected.join(", ")
            ))
        })
}

fn list<'a>(value: &'a Value, limit: usize, what: &str) -> Result<&'a [Value], CoverageError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .filter(|values| values.len() <= limit)
        .ok_or_else(|| invalid(format!("{what} must be a list of at most {limit} items")))
}

fn one_of<'a>(value: &'a Value, allowed: &[&str], what: &str) -> Result<&'a str, CoverageError> {
    value
        .as_str()
        .filter(|text| allowed.contains(text))
        .ok_or_else(|| invalid(format!("{what} is one of {}", allowed.join(", "))))
}

fn optional(
    value: &Value,
    check: impl FnOnce(&Value) -> Result<(), CoverageError>,
) -> Result<(), CoverageError> {
    if value.is_null() {
        Ok(())
    } else {
        check(value)
    }
}

fn single_line(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|text| !text.trim().is_empty() && !text.bytes().any(|b| b.is_ascii_control()))
}

fn text(value: &Value, limit: usize, what: &str) -> Result<(), CoverageError> {
    let text =
        single_line(value).ok_or_else(|| invalid(format!("{what} must be one line of text")))?;
    if text.len() > limit {
        return Err(invalid(format!("{what} is longer than {limit} bytes")));
    }
    Ok(())
}

fn note(value: &Value, what: &str) -> Result<(), CoverageError> {
    if value.is_null() || single_line(value).is_some_and(|text| text.chars().count() <= 200) {
        return Ok(());
    }
    Err(invalid(format!(
        "{what} must be one line of at most 200 characters"
    )))
}

fn words(text: &str, separators: &[char]) -> bool {
    text.split(separators).all(|word| {
        !word.is_empty()
            && word
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

fn ident(value: &Value, limit: usize, what: &str) -> Result<(), CoverageError> {
    if value
        .as_str()
        .is_some_and(|text| text.len() <= limit && words(text, &['-', '_', '.']))
    {
        return Ok(());
    }
    Err(invalid(format!(
        "{what} must be an ID of lowercase letters, digits and single - _ . separators"
    )))
}

fn hash(value: &Value, what: &str) -> Result<(), CoverageError> {
    if value.as_str().is_some_and(valid_digest) {
        return Ok(());
    }
    Err(invalid(format!(
        "{what} must be sha256: and 64 lowercase hex digits"
    )))
}

fn hex(value: &Value, width: usize, what: &str) -> Result<(), CoverageError> {
    if value.as_str().is_some_and(|text| {
        text.len() == width
            && text
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    }) {
        return Ok(());
    }
    Err(invalid(format!("{what} is {width} lowercase hex digits")))
}

fn when(value: &Value, what: &str) -> Result<(), CoverageError> {
    static UTC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,6})?(?:Z|\+00:00)\z").unwrap()
    });
    if value.as_str().is_some_and(|time| UTC.is_match(time)) {
        return Ok(());
    }
    Err(invalid(format!(
        "{what} must be a UTC time such as 2026-11-09T07:00:00+00:00"
    )))
}

fn boolean(value: &Value, what: &str) -> Result<bool, CoverageError> {
    value
        .as_bool()
        .ok_or_else(|| invalid(format!("{what} must be true or false")))
}

fn version_one(value: &Value) -> bool {
    value == true || value.as_f64() == Some(1.0)
}

fn stage(id: &str) -> Option<&'static Stage> {
    STAGES.iter().find(|stage| stage.id == id)
}

fn stage_of(value: &Value, what: &str) -> Result<&'static Stage, CoverageError> {
    value
        .as_str()
        .and_then(stage)
        .ok_or_else(|| invalid(format!("{what} must be a design stage ID")))
}

fn check_of(stage: &Stage, value: &Value) -> Result<(), CoverageError> {
    one_of(value, stage.checks, &format!("{} check", stage.id)).map(|_| ())
}

fn resolve_by(value: &Value, what: &str) -> Result<(), CoverageError> {
    if value
        .as_str()
        .is_some_and(|text| RESOLVE_BY.contains(&text) || stage(text).is_some())
    {
        return Ok(());
    }
    Err(invalid(format!(
        "{what} must be {} or a stage ID",
        RESOLVE_BY.join(", ")
    )))
}

fn relpath(value: &Value, what: &str) -> Result<(), CoverageError> {
    if value.as_str().is_some_and(|path| {
        path.chars().count() <= 512
            && !path.contains('\\')
            && !path.bytes().any(|b| b.is_ascii_control())
            && !matches!(path.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', ..])
            && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
    }) {
        return Ok(());
    }
    Err(invalid(format!(
        "{what} must be a normalized relative POSIX path"
    )))
}

fn answer_ref(value: &Value, what: &str) -> Result<(), CoverageError> {
    let reference = keys(value, &["part", "region", "sha256"], what)?;
    ident(&reference["part"], 32, &format!("{what} part"))?;
    if reference["part"] == PART || reference["part"] == "materials" {
        return Err(invalid(format!("{what}: name an authored part")));
    }
    if reference["region"] != "whole"
        && !reference["region"].as_str().is_some_and(|region| {
            region
                .split_once('.')
                .is_some_and(|(id, check)| stage(id).is_some_and(|row| row.checks.contains(&check)))
        })
    {
        return Err(invalid(format!(
            "{what}: region must be whole or <stage>.<check>"
        )));
    }
    hash(&reference["sha256"], &format!("{what} sha256"))
}

fn tech_values(label: &str) -> Option<&'static [&'static str]> {
    TECH.iter()
        .find_map(|(name, values)| (*name == label).then_some(*values))
}

fn tech_value(label: &str, value: &Value) -> Result<(), CoverageError> {
    let allowed =
        tech_values(label).ok_or_else(|| invalid(format!("unknown tech label {label}")))?;
    if value.as_str().is_some_and(|text| {
        allowed.contains(&text)
            || text
                .strip_prefix("other:")
                .is_some_and(|word| words(word, &['-']))
    }) {
        return Ok(());
    }
    Err(invalid(format!(
        "tech {label} is one of {} or other:<word>",
        allowed.join(", ")
    )))
}

fn valid_condition(value: &Value) -> bool {
    value.as_str().is_some_and(|condition| {
        condition.len() <= 200
            && condition.split(" AND ").all(|clause| {
                if let Some(id) = clause.strip_prefix("applies:") {
                    stage(id).is_some()
                } else if let Some((label, choices)) = clause
                    .strip_prefix("tech:")
                    .and_then(|text| text.split_once('='))
                {
                    tech_values(label).is_some_and(|values| {
                        choices.split(',').all(|choice| values.contains(&choice))
                    })
                } else if let Some((id, check)) = clause
                    .strip_prefix("check:")
                    .and_then(|text| text.strip_suffix("!=not-applicable"))
                    .and_then(|text| text.split_once('.'))
                {
                    stage(id).is_some_and(|row| row.checks.contains(&check))
                } else {
                    matches!(clause, "always" | "user-only")
                }
            })
    })
}

fn ordered(value: &Value, allowed: &[&str], what: &str) -> Result<(), CoverageError> {
    let values = list(value, allowed.len(), what)?;
    let mut remaining = allowed.iter();
    if values.is_empty()
        || !values
            .iter()
            .all(|entry| remaining.any(|choice| entry == *choice))
    {
        return Err(invalid(format!(
            "{what} is a nonempty list from {} in that order",
            allowed.join(", ")
        )));
    }
    Ok(())
}

fn digest(fields: &BTreeMap<&str, &Value>) -> String {
    let raw = serde_json::to_vec(fields).expect("JSON values serialize");
    format!("sha256:{}", Fingerprint::of(&raw).to_hex())
}

/// Derive the stable obligation ID. Resolution, review and gap are mutable and excluded.
pub fn need_id(need: &Value) -> String {
    digest(
        &[
            "version",
            "design_stage",
            "check",
            "condition",
            "required",
            "required_by",
            "scope",
            "dispatch_stages",
            "auxiliary",
            "host",
            "invocation",
        ]
        .into_iter()
        .map(|key| (key, &need[key]))
        .collect(),
    )
}

pub fn gap_id(gap: &Map<String, Value>) -> String {
    digest(
        &gap.iter()
            .filter(|(key, _)| *key != "id")
            .map(|(key, value)| (key.as_str(), value))
            .collect(),
    )
}

fn validate_need<'a>(value: &'a Value, stage: &Stage) -> Result<(&'a str, usize), CoverageError> {
    let need = keys(
        value,
        &[
            "version",
            "id",
            "design_stage",
            "check",
            "condition",
            "required",
            "required_by",
            "scope",
            "dispatch_stages",
            "resolution",
            "review",
            "gap",
            "auxiliary",
            "host",
            "invocation",
        ],
        "a skill need",
    )?;
    if !version_one(&need["version"]) {
        return Err(invalid("a skill need has version 1"));
    }
    if !need["design_stage"].is_null() && need["design_stage"] != stage.id {
        return Err(invalid(format!(
            "a need stored under {} names a different design stage",
            stage.id
        )));
    }
    optional(&need["check"], |value| check_of(stage, value))?;
    if !valid_condition(&need["condition"]) {
        return Err(invalid(
            "need condition is outside the closed condition grammar",
        ));
    }
    let required = boolean(&need["required"], "need required")?;
    let required_by = list(&need["required_by"], 16, "need required_by")?;
    for value in required_by {
        ident(value, 64, "need required_by")?;
    }
    if required && required_by.is_empty() {
        return Err(invalid(
            "a required need names what requires it (required_by)",
        ));
    }
    for value in list(&need["scope"], LIST_LIMIT, "need scope")? {
        relpath(value, "need scope path")?;
    }
    ordered(
        &need["dispatch_stages"],
        &["initial", "correction", "review"],
        "need dispatch_stages",
    )?;
    ordered(&need["host"], &["claude", "codex"], "need host")?;
    one_of(
        &need["invocation"],
        &["model", "user-only"],
        "need invocation",
    )?;
    let auxiliary = list(&need["auxiliary"], MAX_AUX, "need auxiliary")?;
    for value in auxiliary {
        let aux = keys(
            value,
            &["path", "required", "sha256"],
            "a need auxiliary file",
        )?;
        relpath(&aux["path"], "auxiliary path")?;
        if boolean(&aux["required"], "auxiliary required")? || !aux["sha256"].is_null() {
            hash(&aux["sha256"], "auxiliary sha256")?;
        }
    }
    match one_of(
        &need["resolution"],
        &["skill", "gap", "unresolved"],
        "need resolution",
    )? {
        "skill" if need["gap"].is_null() => hash(&need["review"], "need review")?,
        "skill" => {
            return Err(invalid(
                "a need resolved by a skill names its review and has no gap",
            ));
        }
        "gap" if need["review"].is_null() => {
            let gap = keys(
                &need["gap"],
                &["handler", "reason", "source_refs", "decision_ref"],
                "a need's gap",
            )?;
            let handler = one_of(&gap["handler"], GAP_HANDLERS, "gap handler")?;
            text(&gap["reason"], 4096, "gap reason")?;
            let refs = list(&gap["source_refs"], LIST_LIMIT, "gap source refs")?;
            for reference in refs {
                hash(reference, "gap source ref")?;
            }
            if refs.is_empty() && handler != "oah-questions" {
                return Err(invalid("only an oah-questions gap may have no source refs"));
            }
            answer_ref(&gap["decision_ref"], "gap decision_ref")?;
        }
        "gap" => return Err(invalid("a need resolved by a gap has no review")),
        _ if !need["review"].is_null() || !need["gap"].is_null() => {
            return Err(invalid("an unresolved need has no review and no gap"));
        }
        _ => {}
    }
    let expected = need_id(value);
    let id = need["id"]
        .as_str()
        .filter(|id| *id == expected)
        .ok_or_else(|| invalid("need id is not the hash of its obligation fields"))?;
    Ok((id, auxiliary.len()))
}

fn matching_need<'a>(
    needs: &HashMap<&'a str, &'a Value>,
    value: &Value,
    what: &str,
) -> Result<(&'a Value, &'a str), CoverageError> {
    value
        .as_str()
        .and_then(|id| needs.get_key_value(id))
        .map(|(&id, &need)| (need, id))
        .ok_or_else(|| {
            invalid(format!(
                "{what} points at a need that is not stored in its stage"
            ))
        })
}

fn validate_link<'a>(
    value: &'a Value,
    needs: &HashMap<&'a str, &'a Value>,
) -> Result<(&'a str, &'a str), CoverageError> {
    let link = keys(
        value,
        &[
            "skill",
            "need_id",
            "required",
            "required_by",
            "seed",
            "review",
            "installed",
            "condition",
            "mode",
            "status",
            "reason",
            "pin",
            "license",
            "invocation",
        ],
        "a skill link",
    )?;
    ident(&link["skill"], 64, "link skill")?;
    let skill = link["skill"].as_str().unwrap();
    let (need, need_id) = matching_need(needs, &link["need_id"], "skill link")?;
    for key in ["required", "required_by", "condition", "review"] {
        if link[key] != need[key]
            && !(key == "required"
                && link[key].as_f64() == Some(f64::from(u8::from(need[key] == true))))
        {
            return Err(invalid(format!(
                "link {skill} and its need disagree on {key}"
            )));
        }
    }
    if need["resolution"] != "skill" {
        return Err(invalid(format!(
            "link {skill}: its need is not resolved by a skill"
        )));
    }
    optional(&link["seed"], |value| {
        one_of(value, SEEDS, "link seed").map(|_| ())
    })?;
    one_of(
        &link["mode"],
        &[
            "interview",
            "reference",
            "optional-reference",
            "conditional",
            "user-only",
        ],
        "link mode",
    )?;
    let status = one_of(
        &link["status"],
        &["linked", "omitted", "unavailable", "gap"],
        "link status",
    )?;
    optional(&link["reason"], |value| text(value, 4096, "link reason"))?;
    optional(&link["installed"], |value| {
        let installed = keys(value, &["origin", "digest16"], "link installed")?;
        ident(&installed["origin"], 64, "installed origin")?;
        hex(&installed["digest16"], 16, "installed digest16")
    })?;
    optional(&link["pin"], |value| {
        let pin = keys(
            value,
            &["locator", "commit", "path", "sha256", "lf_sha256"],
            "link pin",
        )?;
        text(&pin["locator"], 512, "pin locator")?;
        hex(&pin["commit"], 40, "pin commit")?;
        relpath(&pin["path"], "pin path")?;
        hash(&pin["sha256"], "pin sha256")?;
        hash(&pin["lf_sha256"], "pin lf_sha256")
    })?;
    optional(&link["license"], |value| {
        let license = keys(value, &["expression", "eligibility"], "link license")?;
        text(&license["expression"], 200, "license expression")?;
        ident(&license["eligibility"], 64, "license eligibility")
    })?;
    let invocation = keys(
        &link["invocation"],
        &["model", "user_only"],
        "link invocation",
    )?;
    optional(&invocation["model"], |value| {
        boolean(value, "invocation model").map(|_| ())
    })?;
    if boolean(&invocation["user_only"], "invocation user_only")?
        != (need["invocation"] == "user-only")
    {
        return Err(invalid(format!(
            "link {skill}: user_only disagrees with its need's invocation"
        )));
    }
    if status == "linked" && link["review"].is_null() {
        return Err(invalid(format!("link {skill} is linked without a review")));
    }
    Ok((need_id, skill))
}

fn validate_gap<'a>(
    value: &Value,
    stage: &Stage,
    needs: &HashMap<&'a str, &'a Value>,
) -> Result<&'a str, CoverageError> {
    let gap = keys(
        value,
        &[
            "version",
            "id",
            "need_id",
            "check",
            "handled_by",
            "note",
            "source_refs",
            "decision_ref",
        ],
        "a coverage gap",
    )?;
    if !version_one(&gap["version"]) {
        return Err(invalid("a coverage gap has version 1"));
    }
    check_of(stage, &gap["check"])?;
    let (need, need_id) = matching_need(needs, &gap["need_id"], "coverage gap")?;
    if need["resolution"] != "gap" {
        return Err(invalid(format!(
            "need {need_id} is not resolved by a gap in {}",
            stage.id
        )));
    }
    one_of(&gap["handled_by"], GAP_HANDLERS, "gap handled_by")?;
    text(&gap["note"], 4096, "gap note")?;
    for reference in list(&gap["source_refs"], LIST_LIMIT, "gap source refs")? {
        hash(reference, "gap source ref")?;
    }
    answer_ref(&gap["decision_ref"], "gap decision_ref")?;
    let mirror = &need["gap"];
    if [
        ("handler", "handled_by"),
        ("reason", "note"),
        ("source_refs", "source_refs"),
        ("decision_ref", "decision_ref"),
    ]
    .iter()
    .any(|&(key, mirrored_key)| mirror[key] != gap[mirrored_key])
    {
        return Err(invalid("gap does not mirror its need's gap exactly"));
    }
    if gap["id"] != gap_id(gap) {
        return Err(invalid("gap id is not the hash of the gap"));
    }
    Ok(need_id)
}

fn validate_check(value: &Value, stage: &Stage, expected: &str) -> Result<(), CoverageError> {
    let where_ = format!("{}.{}", stage.id, expected);
    let check = keys(
        value,
        &[
            "id",
            "status",
            "impact",
            "note",
            "decision",
            "reason",
            "resolve_by",
            "answer_refs",
        ],
        &where_,
    )?;
    if check["id"] != expected {
        return Err(invalid(format!(
            "{} checks must be in catalog order",
            stage.id
        )));
    }
    let status = one_of(
        &check["status"],
        CHECK_STATUSES,
        &format!("{where_}: status"),
    )?;
    optional(&check["impact"], |value| {
        one_of(value, IMPACTS, &format!("{where_}: impact")).map(|_| ())
    })?;
    note(&check["note"], &format!("{where_} note"))?;
    optional(&check["decision"], |value| {
        ident(value, 64, &format!("{where_} decision"))
    })?;
    optional(&check["reason"], |value| {
        text(value, 4096, &format!("{where_} reason"))
    })?;
    optional(&check["resolve_by"], |value| {
        resolve_by(value, &format!("{where_} resolve_by"))
    })?;
    let refs = list(
        &check["answer_refs"],
        LIST_LIMIT,
        &format!("{where_} answer refs"),
    )?;
    for reference in refs {
        answer_ref(reference, &format!("{where_} answer ref"))?;
    }
    if matches!(status, "answered" | "proposed") == refs.is_empty() {
        return Err(invalid(format!(
            "{where_}: answer refs disagree with {status} status"
        )));
    }
    match status {
        "proposed" if check["impact"].is_null() => Err(invalid(format!(
            "{where_}: a proposal says its impact (minor or outcome)"
        ))),
        "deferred"
            if ["reason", "resolve_by", "impact"]
                .iter()
                .any(|key| check[*key].is_null()) =>
        {
            Err(invalid(format!(
                "{where_}: a deferral needs a reason, resolve_by and impact"
            )))
        }
        "not-applicable" if check["reason"].is_null() => {
            Err(invalid(format!("{where_}: not-applicable needs a reason")))
        }
        _ if status != "deferred" && !check["resolve_by"].is_null() => Err(invalid(format!(
            "{where_}: only a deferred check has resolve_by"
        ))),
        _ => Ok(()),
    }
}

fn validate_stage(
    value: &Value,
    index: usize,
    wide_revision: bool,
) -> Result<(usize, usize, usize), CoverageError> {
    let stage = &STAGES[index];
    let id = stage.id;
    let row = keys(
        value,
        &[
            "id",
            "applicability",
            "reason",
            "deferral",
            "checks",
            "confirmation",
            "recheck",
            "needs",
            "skills",
            "gaps",
        ],
        &format!("stage {id}"),
    )?;
    let applicability = one_of(
        &row["applicability"],
        &["applies", "not-applicable", "undecided"],
        &format!("{id}: applicability"),
    )?;
    if !stage.may_be_na && applicability != "applies" {
        return Err(invalid(format!(
            "{id} always applies; only access, server and payment may be not-applicable"
        )));
    }
    if applicability == "not-applicable" {
        text(&row["reason"], 4096, &format!("{id} not-applicable reason"))?;
    } else if !row["reason"].is_null() {
        return Err(invalid(format!(
            "{id}: only a not-applicable stage has a reason"
        )));
    }
    optional(&row["deferral"], |value| {
        let deferral = keys(
            value,
            &["reason", "resolve_by", "impact"],
            &format!("{id} deferral"),
        )?;
        text(&deferral["reason"], 4096, &format!("{id} deferral reason"))?;
        resolve_by(
            &deferral["resolve_by"],
            &format!("{id} deferral resolve_by"),
        )?;
        one_of(
            &deferral["impact"],
            IMPACTS,
            &format!("{id} deferral impact"),
        )
        .map(|_| ())
    })?;
    let checks = list(&row["checks"], LIST_LIMIT, &format!("{id} checks"))?;
    if checks.len() != stage.checks.len() {
        return Err(invalid(format!(
            "{id} lists checks {}, in that order",
            stage.checks.join(", ")
        )));
    }
    for (check, expected) in checks.iter().zip(stage.checks) {
        validate_check(check, stage, expected)?;
    }
    optional(&row["confirmation"], |value| {
        let confirmation = keys(
            value,
            &["revision", "basis", "at"],
            &format!("{id} confirmation"),
        )?;
        if !wide_revision
            && !confirmation["revision"]
                .as_u64()
                .is_some_and(|revision| revision > 0)
        {
            return Err(invalid(format!(
                "{id} confirmation revision is a positive number"
            )));
        }
        // The six stages from data through materials share one influence cycle.
        let basis_end = match id {
            "purpose" | "behavior" | "confirm" => index + 1,
            _ => STAGES.len() - 1,
        };
        let basis_ids: Vec<_> = STAGES[..basis_end].iter().map(|row| row.id).collect();
        let basis = keys(
            &confirmation["basis"],
            &basis_ids,
            &format!("{id} confirmation basis"),
        )?;
        for name in basis_ids {
            hash(&basis[name], &format!("{id} confirmation basis {name}"))?;
        }
        when(&confirmation["at"], &format!("{id} confirmation at"))
    })?;
    for value in list(&row["recheck"], 64, &format!("{id} recheck"))? {
        let recheck = keys(
            value,
            &["because", "from", "to", "noted_at"],
            &format!("{id} recheck note"),
        )?;
        text(&recheck["because"], 200, "recheck because")?;
        optional(&recheck["from"], |value| text(value, 200, "recheck from"))?;
        optional(&recheck["to"], |value| text(value, 200, "recheck to"))?;
        when(&recheck["noted_at"], "recheck noted_at")?;
    }
    let mut needs = HashMap::new();
    let mut aux_total = 0;
    for value in list(&row["needs"], MAX_NEEDS, &format!("{id} needs"))? {
        let (need, aux_count) = validate_need(value, stage)?;
        if needs.insert(need, value).is_some() {
            return Err(invalid(format!("{id} stores need {need} twice")));
        }
        aux_total += aux_count;
    }
    let mut links = HashSet::new();
    for value in list(&row["skills"], MAX_NEEDS, &format!("{id} skills"))? {
        if !links.insert(validate_link(value, &needs)?) {
            return Err(invalid(format!("{id} lists one skill link twice")));
        }
    }
    let mut gaps = HashSet::new();
    for value in list(&row["gaps"], MAX_GAPS, &format!("{id} gaps"))? {
        if !gaps.insert(validate_gap(value, stage, &needs)?) {
            return Err(invalid(format!("{id} stores two gaps for one need")));
        }
    }
    for (&need_id, need) in &needs {
        if need["resolution"] == "gap" && !gaps.contains(need_id) {
            return Err(invalid(format!(
                "{id}: need {need_id} is resolved by a gap that is not stored"
            )));
        }
    }
    Ok((needs.len(), gaps.len(), aux_total))
}

fn validate_record(record: &Value, wide_revisions: &[bool; 9]) -> Result<(), CoverageError> {
    keys(
        record,
        &["version", "catalog", "lang", "tech", "stages", "discovery"],
        "the coverage record",
    )?;
    if !version_one(&record["version"]) || record["catalog"] != CATALOG {
        return Err(invalid(format!(
            "the coverage record is version 1 of {CATALOG}"
        )));
    }
    one_of(&record["lang"], &["en", "ko"], "the coverage lang")?;
    let tech = record["tech"]
        .as_object()
        .ok_or_else(|| invalid("tech is an object of label -> {value, decision, note}"))?;
    for (label, value) in tech {
        let where_ = format!("tech {label}");
        let entry = keys(value, &["value", "decision", "note"], &where_)?;
        tech_value(label, &entry["value"])?;
        optional(&entry["decision"], |value| {
            ident(value, 64, &format!("{where_} decision"))
        })?;
        note(&entry["note"], &format!("{where_} note"))?;
    }
    let rows = list(&record["stages"], STAGES.len(), "stages")?;
    if rows.len() != STAGES.len()
        || rows
            .iter()
            .zip(STAGES)
            .any(|(row, stage)| row["id"] != stage.id)
    {
        let order: Vec<_> = STAGES.iter().map(|row| row.id).collect();
        return Err(invalid(format!(
            "stages must be exactly {} in that order",
            order.join(", ")
        )));
    }
    let (mut needs, mut gaps, mut auxiliary) = (0, 0, 0);
    for (index, row) in rows.iter().enumerate() {
        let (stage_needs, stage_gaps, stage_aux) =
            validate_stage(row, index, wide_revisions[index])?;
        needs += stage_needs;
        gaps += stage_gaps;
        auxiliary += stage_aux;
    }
    if needs > MAX_NEEDS || gaps > MAX_GAPS || auxiliary > MAX_AUX {
        return Err(invalid(format!(
            "the record holds more than {MAX_NEEDS} needs, {MAX_GAPS} gaps or {MAX_AUX} auxiliary files"
        )));
    }
    for value in list(&record["discovery"], 64, "discovery")? {
        let entry = keys(
            value,
            &["design_stage", "check", "tech", "query_ids", "last"],
            "a discovery entry",
        )?;
        check_of(
            stage_of(&entry["design_stage"], "discovery design_stage")?,
            &entry["check"],
        )?;
        let tech = entry["tech"]
            .as_object()
            .ok_or_else(|| invalid("discovery tech is an object"))?;
        for (label, value) in tech {
            tech_value(label, value)?;
        }
        for item in list(&entry["query_ids"], 8, "discovery query_ids")? {
            hash(item, "discovery query id")?;
        }
        optional(&entry["last"], |value| {
            let last = keys(
                value,
                &["provider", "outcome", "at", "result_ref"],
                "discovery last",
            )?;
            ident(&last["provider"], 64, "discovery provider")?;
            ident(&last["outcome"], 64, "discovery outcome")?;
            when(&last["at"], "discovery at")?;
            optional(&last["result_ref"], |value| {
                hash(value, "discovery result_ref")
            })
        })?;
    }
    Ok(())
}

pub fn validate(record: Value) -> Result<CoverageRecord, CoverageError> {
    validate_record(&record, &[false; 9])?;
    Ok(CoverageRecord(record))
}

pub fn empty(lang: &str) -> Result<CoverageRecord, CoverageError> {
    if !matches!(lang, "en" | "ko") {
        return Err(invalid("the coverage lang is en or ko"));
    }
    let stages: Vec<_> = STAGES.iter().map(|stage| {
        let checks: Vec<_> = stage.checks.iter().map(|check| json!({
            "id": check, "status": "open", "impact": null, "note": null, "decision": null,
            "reason": null, "resolve_by": null, "answer_refs": [],
        })).collect();
        json!({
            "id": stage.id, "applicability": if stage.may_be_na { "undecided" } else { "applies" },
            "reason": null, "deferral": null, "confirmation": null, "recheck": [], "needs": [], "skills": [],
            "gaps": [], "checks": checks,
        })
    }).collect();
    Ok(CoverageRecord(json!({
        "version": 1, "catalog": CATALOG, "lang": lang, "tech": {}, "stages": stages, "discovery": [],
    })))
}

pub fn canonical_json(record: &CoverageRecord) -> String {
    let value = &record.0;
    let json = serde_json::to_string(value).expect("JSON values serialize");
    if !array(&value["stages"])
        .iter()
        .any(|row| row["confirmation"]["revision"].is_string())
    {
        return ascii_json(&json);
    }

    let mut out = String::with_capacity(json.len());
    let mut tokens = json_tokens(&json).peekable();
    while let Some(token) = tokens.next() {
        out.push_str(token);
        if token == "\"revision\"" && tokens.peek() == Some(&":") {
            out.push(':');
            tokens.next();
            out.push_str(
                tokens
                    .next()
                    .expect("confirmation revision")
                    .trim_matches('"'),
            );
        }
    }
    ascii_json(&out)
}

fn cell(text: &str) -> String {
    escape_diff_text(text)
        .replace('\\', "\\\\")
        .replace('|', "\\|")
}

fn array(value: &Value) -> &[Value] {
    value.as_array().expect("validated coverage array")
}

fn string(value: &Value) -> &str {
    value.as_str().expect("validated coverage string")
}

fn open_items<'a>(record: &Value, row: &'a Value) -> Vec<&'a str> {
    if row["applicability"] == "not-applicable" {
        return Vec::new();
    }
    let ui = record["tech"]["ui"]["value"].as_str();
    array(&row["checks"])
        .iter()
        .filter_map(|check| {
            let id = string(&check["id"]);
            if id == "accessibility" && !matches!(ui, None | Some("web" | "mobile" | "desktop")) {
                return None;
            }
            let status = string(&check["status"]);
            (status == "open"
                || (matches!(status, "proposed" | "deferred") && check["impact"] == "outcome"))
                .then_some(id)
        })
        .collect()
}

fn dash(text: &str) -> &str {
    if text.is_empty() { "-" } else { text }
}

pub fn render(record: &CoverageRecord) -> String {
    let value = &record.0;
    let ko = value["lang"] == "ko";
    let mut out = if ko {
        "# 설계 범위 점검\n\n아홉 설계 단계의 기록이다. 지금 상태와 재확인, 막힌 항목은 이 설계에 `oah design coverage` 를 실행해 본다.\n\n| 단계 | 상태 | 남은 항목 | 전문 스킬 | 공백 |\n"
    } else {
        "# Coverage\n\nThe nine design stages, as recorded. Live status, re-checks and blocking items: run `oah design coverage` for this design.\n\n| Stage | Status | Open items | Specialist skills | Gaps |\n"
    }.to_owned();
    out.push_str("|---|---|---|---|---|\n");
    let mut details = String::new();
    for (stage, row) in STAGES.iter().zip(array(&value["stages"])) {
        let name = cell(if ko { stage.ko } else { stage.en });
        let items = open_items(value, row);
        let (status, detail) = if row["applicability"] == "not-applicable" {
            let reason = string(&row["reason"]);
            if ko {
                ("해당 없음", format!("해당 없음 — {reason}"))
            } else {
                ("not applicable", format!("not applicable: {reason}"))
            }
        } else if !row["deferral"].is_null() {
            let deferral = &row["deferral"];
            let (until, impact, reason) = (
                string(&deferral["resolve_by"]),
                string(&deferral["impact"]),
                string(&deferral["reason"]),
            );
            if ko {
                ("보류", format!("보류({until}, 영향 {impact}) — {reason}"))
            } else {
                (
                    "deferred",
                    format!("deferred ({until}, {impact} impact): {reason}"),
                )
            }
        } else if !row["confirmation"].is_null() {
            let revision = &row["confirmation"]["revision"];
            let revision = revision
                .as_str()
                .map_or_else(|| revision.to_string(), str::to_owned);
            if ko {
                ("확인됨", format!("{revision}번째 판에서 확인함"))
            } else {
                ("confirmed", format!("confirmed at revision {revision}"))
            }
        } else {
            let untouched = array(&row["checks"])
                .iter()
                .all(|check| check["status"] == "open");
            let count = items.len();
            if ko {
                (
                    if untouched {
                        "검토 전"
                    } else {
                        "진행 중"
                    },
                    format!("남은 항목 {count}개"),
                )
            } else {
                (
                    if untouched {
                        "unreviewed"
                    } else {
                        "in progress"
                    },
                    format!("{count} open"),
                )
            }
        };
        let skills = array(&row["skills"])
            .iter()
            .map(|link| format!("{} ({})", string(&link["skill"]), string(&link["status"])))
            .collect::<Vec<_>>()
            .join(", ");
        let gaps = array(&row["gaps"])
            .iter()
            .map(|gap| format!("{} ({})", string(&gap["check"]), string(&gap["handled_by"])))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(
            out,
            "| {name} | {status} | {} | {} | {} |",
            cell(dash(&items.join(", "))),
            cell(dash(&skills)),
            cell(dash(&gaps))
        )
        .unwrap();
        writeln!(details, "- {name}: {}", cell(&detail)).unwrap();
    }
    out.push('\n');
    out.push_str(&details);
    let tech = value["tech"].as_object().expect("validated tech labels");
    if !tech.is_empty() {
        let labels = tech
            .iter()
            .map(|(key, entry)| format!("{key} = {}", string(&entry["value"])))
            .collect::<Vec<_>>()
            .join("; ");
        writeln!(
            out,
            "\n{}: {}",
            if ko { "기술" } else { "Technology" },
            cell(&labels)
        )
        .unwrap();
    }
    write!(out, "\n{FENCE}\n{}\n```\n", canonical_json(record)).unwrap();
    out
}

fn data_block(text: &str) -> Result<&str, CoverageError> {
    let Some((_, block)) = text.rsplit_once(&format!("\n{FENCE}\n")) else {
        return text.strip_prefix(&format!("{FENCE}\n")).map_or_else(
            || {
                Err(invalid(
                    "the coverage text has no ```oah-coverage data block",
                ))
            },
            closed_block,
        );
    };
    closed_block(block)
}

fn closed_block(block: &str) -> Result<&str, CoverageError> {
    let mut lines = block.split('\n');
    let data = lines.next().expect("split yields at least one line");
    if lines.next() != Some("```")
        || lines.any(|line| {
            !line
                .chars()
                .all(|ch| ch.is_whitespace() || matches!(ch, '\u{1c}'..='\u{1f}'))
        })
    {
        return Err(invalid(
            "the ```oah-coverage data block is not one closed JSON line at the end of the part",
        ));
    }
    Ok(data)
}

#[derive(Deserialize)]
struct WireStages<'a> {
    #[serde(borrow)]
    stages: Vec<WireStage<'a>>,
}

#[derive(Deserialize)]
struct WireStage<'a> {
    #[serde(borrow)]
    confirmation: Option<WireConfirmation<'a>>,
}

#[derive(Deserialize)]
struct WireConfirmation<'a> {
    #[serde(borrow)]
    revision: &'a RawValue,
}

fn preserve_wide_revisions(raw: &str, value: &mut Value) -> [bool; 9] {
    // The source format accepts 20 digits while serde_json's exact integers stop at u64.
    let mut wide = [false; 9];
    let Some(rows) = value.get_mut("stages").and_then(Value::as_array_mut) else {
        return wide;
    };
    if rows.len() != STAGES.len()
        || !rows
            .iter()
            .any(|row| row["confirmation"]["revision"].is_f64())
    {
        return wide;
    }
    let Ok(wire) = serde_json::from_str::<WireStages<'_>>(raw) else {
        return wide;
    };
    for (index, (row, wire)) in rows.iter_mut().zip(wire.stages).enumerate() {
        if let Some(confirmation) = wire.confirmation {
            let revision = confirmation.revision.get();
            if revision
                .parse::<u128>()
                .is_ok_and(|number| number > u64::MAX.into())
            {
                row["confirmation"]["revision"] = Value::String(revision.to_owned());
                wide[index] = true;
            }
        }
    }
    wide
}

pub fn parse(text: &str) -> Result<CoverageRecord, CoverageError> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let normalized = normalized.strip_prefix('\u{feff}').unwrap_or(&normalized);
    let normalized = normalized.trim_end_matches('\n');
    if normalized.len() >= MAX_BYTES {
        return Err(invalid(format!(
            "the coverage part is over {MAX_BYTES} bytes"
        )));
    }
    let normalized = format!("{normalized}\n");
    let raw = data_block(&normalized)?;
    let invalid_json = |reason: &str| {
        invalid(format!(
            "is not valid JSON ({})",
            reason.chars().take(80).collect::<String>()
        ))
    };
    if let Some(reason) = source_decode_reason(raw) {
        return Err(invalid_json(&reason));
    }
    let mut value: Value = serde_json::from_str(raw).map_err(|error| {
        if error.to_string().starts_with("recursion limit exceeded") {
            invalid("nests deeper than 32 levels")
        } else {
            invalid_json(&error.to_string())
        }
    })?;
    let mut pending = vec![(&value, 1)];
    while let Some((child, depth)) = pending.pop() {
        if depth > 32 {
            return Err(invalid("nests deeper than 32 levels"));
        }
        match child {
            Value::Object(map) => pending.extend(map.values().map(|value| (value, depth + 1))),
            Value::Array(items) => pending.extend(items.iter().map(|value| (value, depth + 1))),
            _ => {}
        }
    }
    let wide = preserve_wide_revisions(raw, &mut value);
    validate_record(&value, &wide)?;
    let record = CoverageRecord(value);
    if render(&record) != normalized {
        return Err(CoverageError {
            code: EDITED_CODE,
            detail: "the human section of the coverage part differs from its JSON block; fold the intended change into the JSON with `oah design coverage edit`, then save again".into(),
        });
    }
    Ok(record)
}

pub fn read(texts: &BTreeMap<String, String>, lang: &str) -> Result<CoverageRecord, CoverageError> {
    match texts.get(PART) {
        Some(text) => parse(text),
        None => empty(lang),
    }
}

pub fn check_envelope(value: &Value) -> Result<(), CoverageError> {
    let envelope = keys(value, &["version", "expected", "ops"], "the coverage edit")?;
    if !version_one(&envelope["version"]) {
        return Err(invalid("the coverage edit is version 1"));
    }
    let expected = keys(
        &envelope["expected"],
        &["project", "design", "revision", "digest"],
        "the coverage edit's expected design",
    )?;
    ident(&expected["project"], usize::MAX, "expected project")?;
    ident(&expected["design"], usize::MAX, "expected design")?;
    if !expected["revision"]
        .as_u64()
        .is_some_and(|revision| revision > 0)
    {
        return Err(invalid("expected revision is a positive number"));
    }
    hash(&expected["digest"], "expected digest")?;
    let ops = list(&envelope["ops"], 256, "ops")?;
    let mut confirmed = HashSet::new();
    let mut clear = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let name = op["op"].as_str().unwrap_or_default();
        let fields: &[&str] = match name {
            "set-applicability" => &["op", "stage", "value", "reason"],
            "set-check" => &[
                "op",
                "stage",
                "check",
                "status",
                "impact",
                "note",
                "decision",
                "reason",
                "resolve_by",
                "answer_refs",
            ],
            "defer-stage" => &["op", "stage", "deferral"],
            "confirm-stage" => &["op", "stage", "user_confirmation"],
            "set-tech" => &["op", "label", "value", "decision", "note"],
            "link-skill" => &["op", "stage", "need", "link"],
            "unlink-skill" => &["op", "stage", "need_id", "skill", "reason"],
            "add-gap" => &[
                "op",
                "stage",
                "need_id",
                "check",
                "handled_by",
                "note",
                "source_refs",
                "decision_ref",
            ],
            "clear-recheck" => &["op", "stage"],
            _ => {
                return Err(invalid(format!(
                    "op {}: unknown coverage operation",
                    index + 1
                )));
            }
        };
        keys(op, fields, &format!("op {} ({name})", index + 1))?;
        if fields.contains(&"stage") {
            let stage = stage_of(&op["stage"], &format!("op {} stage", index + 1))?.id;
            if name == "confirm-stage" {
                confirmed.insert(stage);
            }
            if name == "clear-recheck" {
                clear.push(stage);
            }
        }
    }
    for stage in clear {
        if !confirmed.contains(stage) {
            return Err(invalid(format!(
                "clear-recheck {stage} is valid only with confirm-stage {stage} in the same edit; it never repairs a mismatch by itself"
            )));
        }
    }
    Ok(())
}
