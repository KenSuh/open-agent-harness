use std::borrow::Cow;
use std::collections::HashSet;

use super::json::{self, Object};
use super::timestamp;

pub(super) const BASELINE_PATHS_LIMIT: usize = 2048;
pub(super) const BASELINE_BYTES_LIMIT: usize = 256 * 1024;
const DESIGN_DECISIONS_LIMIT: usize = 64;

pub(super) fn record<'a>(core: &Object<'a>) -> Option<Cow<'a, [u8]>> {
    let task = core.string("task")?;
    for key in ["id", "agent", "note", "worktree"] {
        core.string(key)?;
    }
    for key in ["created_at", "expires_at"] {
        if !timestamp::valid(&core.string(key)?) {
            return None;
        }
    }
    for key in ["branch", "head_at_start"] {
        if let Some(value) = non_null(core.get(key)) {
            json::string(value)?;
        }
    }
    if string_count(core.get("scope")?)? == 0 {
        return None;
    }
    if let Some(gates) = non_null(core.get("gates")) {
        string_count(gates)?;
    }
    if core
        .get("generation")
        .is_some_and(|value| !nonnegative_integer(value))
    {
        return None;
    }
    if let Some(intent) = non_null(core.get("intent")) {
        intent_binding(&json::object(intent).ok()?)?;
    }
    if let Some(dirty) = non_null(core.get("dirty_at_start")) {
        dirty_baseline(&json::object(dirty).ok()?)?;
    }
    Some(task)
}

fn string_count(raw: &str) -> Option<usize> {
    json::array(raw).ok()?.try_fold(0, |count, span| {
        json::string(&raw[span.ok()?]).map(|_| count + 1)
    })
}

fn non_null(value: Option<&str>) -> Option<&str> {
    value.filter(|value| *value != "null")
}

fn nonnegative_integer(text: &str) -> bool {
    text == "-0" || (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
}

pub(super) fn version_is(raw: Option<&str>, version: u8) -> bool {
    match raw {
        Some("true") => version == 1,
        Some(number) if number.contains(['.', 'e', 'E']) => {
            number.parse::<f64>() == Ok(f64::from(version))
        }
        Some(number) => number.parse::<u8>() == Ok(version),
        None => false,
    }
}

fn intent_binding(intent: &Object<'_>) -> Option<()> {
    let revision = intent.get("revision")?;
    let acs = intent.get("acs")?;
    if intent.string("source")?.is_empty()
        || !task_id(&intent.string("id")?)
        || !nonnegative_integer(revision)
        || matches!(revision, "0" | "-0")
        || !digest(&intent.string("digest")?)
    {
        return None;
    }
    let mut seen = HashSet::new();
    for span in json::array(acs).ok()? {
        let ac = json::string(&acs[span.ok()?])?;
        if !matches!(ac.as_ref(), [b'A', b'C', b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit))
            || !seen.insert(ac)
        {
            return None;
        }
    }
    (!seen.is_empty()).then_some(())
}

fn dirty_baseline(dirty: &Object<'_>) -> Option<()> {
    if dirty.members.len() > BASELINE_PATHS_LIMIT
        || dirty
            .members
            .iter()
            .map(|member| member.name.len())
            .sum::<usize>()
            > BASELINE_BYTES_LIMIT
    {
        return None;
    }
    dirty
        .members
        .iter()
        .all(|member| {
            json::string(&dirty.text[member.value.span.clone()])
                .is_some_and(|hash| lower_hex(&hash, 64))
        })
        .then_some(())
}

pub(super) fn task_design(object: &Object<'_>) -> bool {
    validate_task_design(object).is_some()
}

fn validate_task_design(object: &Object<'_>) -> Option<()> {
    if !object.has_exactly(&[
        "version",
        "task_identity",
        "basis",
        "binding",
        "carried",
        "draft_ack",
    ]) || !version_is(object.get("version"), 2)
        || !digest(&object.string("basis")?)
    {
        return None;
    }
    let identity = json::object(object.get("task_identity")?).ok()?;
    if !identity.has_exactly(&["repo_common_identity", "task_id", "task_instance_id"])
        || !digest(&identity.string("repo_common_identity")?)
        || !task_id(&identity.string("task_id")?)
        || !lower_hex(&identity.string("task_instance_id")?, 32)
    {
        return None;
    }
    let binding = json::object(object.get("binding")?).ok()?;
    if !design_id(&binding.string("project")?)
        || !design_id(&binding.string("design")?)
        || !lower_hex(&binding.string("uid")?, 32)
        || !design_revision(binding.get("revision")?)
        || !digest(&binding.string("digest")?)
    {
        return None;
    }
    let carried = object.get("carried")?;
    for (index, span) in json::array(carried).ok()?.enumerate() {
        if index >= DESIGN_DECISIONS_LIMIT {
            return None;
        }
        decision(&json::object(&carried[span.ok()?]).ok()?, b"carry")?;
    }
    if let Some(draft) = non_null(object.get("draft_ack")) {
        decision(&json::object(draft).ok()?, b"draft")?;
    }
    Some(())
}

fn decision(decision: &Object<'_>, kind: &[u8]) -> Option<()> {
    if !decision.has_exactly(&[
        "kind",
        "to",
        "from",
        "basis",
        "viewed",
        "reason",
        "actor",
        "at",
        "decision_id",
        "authority",
    ]) || decision.string("kind")? != kind
        || !reason(&decision.string("reason")?)
        || !named(&decision.string("actor")?, 32)
        || !decision_time(&decision.string("at")?)
        || !lower_hex(&decision.string("decision_id")?, 16)
        || !digest(&decision.string("basis")?)
    {
        return None;
    }
    if let Some(authority) = non_null(decision.get("authority"))
        && !json::object(authority).ok()?.has_exactly(&[
            "lease_id",
            "generation",
            "expires_at",
            "worktree",
            "task_instance_id",
        ])
    {
        return None;
    }
    let from = decision.get("from")?;
    if (kind == b"carry") != (from != "null") {
        return None;
    }
    design_ref(from)?;
    design_ref(decision.get("to")?)?;
    let viewed = json::object(decision.get("viewed")?).ok()?;
    if !viewed.has_exactly(&["accepted", "working"]) || viewed.get("working") == Some("null") {
        return None;
    }
    design_ref(viewed.get("working")?)?;
    design_ref(viewed.get("accepted")?)
}

fn design_ref(raw: &str) -> Option<()> {
    if raw == "null" {
        return Some(());
    }
    let reference = json::object(raw).ok()?;
    (reference.has_exactly(&["revision", "digest"])
        && design_revision(reference.get("revision")?)
        && digest(&reference.string("digest")?))
    .then_some(())
}

fn design_revision(text: &str) -> bool {
    text.parse::<u32>()
        .is_ok_and(|revision| (1..=999_999_999).contains(&revision))
}

pub(super) fn task_id(text: &[u8]) -> bool {
    text.first().is_some_and(u8::is_ascii_alphanumeric) && named(text, 64)
}

pub(super) fn named(text: &[u8], limit: usize) -> bool {
    !text.is_empty()
        && text.len() <= limit
        && text
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub(super) fn design_id(text: &[u8]) -> bool {
    text.len() <= 40
        && text.split(|byte| *byte == b'-').all(|part| {
            !part.is_empty()
                && part
                    .iter()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
        && !matches!(
            text,
            b"con"
                | b"prn"
                | b"aux"
                | b"nul"
                | [b'c', b'o', b'm', b'1'..=b'9']
                | [b'l', b'p', b't', b'1'..=b'9']
        )
}

pub(super) fn reason(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let trimmed =
        text.trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '\u{1c}'..='\u{1f}'));
    !trimmed.is_empty()
        && trimmed.chars().count() <= 200
        && !trimmed.bytes().any(|byte| matches!(byte, 0..=0x1f | 0x7f))
}

pub(super) fn decision_time(time: &[u8]) -> bool {
    let time = time.strip_suffix(b"Z").unwrap_or(time);
    if let [a, b, c, d, b'-', e, f, b'-', g, h, b'T', rest @ ..] = time {
        [a, b, c, d, e, f, g, h].into_iter().all(u8::is_ascii_digit)
            && !rest.is_empty()
            && rest
                .iter()
                .all(|byte| matches!(byte, b'0'..=b'9' | b':' | b'.' | b'+' | b'-'))
    } else {
        false
    }
}

pub(super) fn digest(text: &[u8]) -> bool {
    text.strip_prefix(b"sha256:")
        .is_some_and(|hex| lower_hex(hex, 64))
}

pub(super) fn lower_hex(text: &[u8], width: usize) -> bool {
    text.len() == width
        && text
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}
