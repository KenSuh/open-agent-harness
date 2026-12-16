use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::{STAGES, StageAdvice};
use crate::app::Ctx;
use crate::config::{SourceConfig, SourceTable, SourceValue, Value as Setting};
use crate::design_records::RevisionInfo;
use crate::fsx::links::{Entry, inspect};
use crate::lease_document::{read_design_context, source_decode_reason};
use crate::net::{Client, NetError, Offline, jev_probe};
use crate::project_tools::jev_project::{design_stage_env, rerank_settings};
use crate::recommend_request::breaker::Breaker;
use crate::review::json::{canonical, pretty_bytes, sha256_hex};

mod cache;

const FIELD_BYTES: usize = 4096;
const PURPOSE: &str = "design-stage";

#[cfg(test)]
mod tests;

pub fn advise_stage(
    ctx: &Ctx<'_>,
    root: &Path,
    state: &Path,
    info: &RevisionInfo,
    design_text: &str,
    options: &BTreeMap<String, &'static str>,
    notice: impl Fn(&str),
) -> Result<StageAdvice, String> {
    let config = SourceConfig::load(root).map_err(|error| error.to_string())?;
    let settings = rerank_settings(&config).map_err(|error| error.to_string())?;
    let Some(SourceValue::Table(policy)) = settings.get("judgement") else {
        return Err(
            "OAH_CONFIG_INVALID: rerank.judgement must be a table with only supported settings"
                .into(),
        );
    };
    let rules = Rules::parse(policy)?;
    let mut end = FIELD_BYTES.min(design_text.len());
    while !design_text.is_char_boundary(end) {
        end -= 1;
    }
    let text = &design_text[..end];
    if text.is_empty() || !valid_options(options) {
        return Ok(unused("scope"));
    }
    if !rules.send_design_text {
        return Ok(unused("design-text-off"));
    }
    if !rules.enabled {
        return Ok(unused("judgement-off"));
    }
    let model = match settings.get("typesafe") {
        Some(SourceValue::Table(target)) => setting(target, "model")
            .and_then(Setting::as_str)
            .filter(|model| !model.is_empty())
            .unwrap_or("jev-latest"),
        _ => "jev-latest",
    };
    let payload = payload(model, options, text);
    let mut chars = 0;
    let mut flagged = false;
    scan_judgement_payload(&payload, &mut chars, &mut flagged);
    if rules.max_questions < 2 || chars > rules.max_state_chars {
        return Ok(unused("too-large"));
    }
    if flagged {
        return Ok(unused("secret"));
    }
    let (model, token) = match design_stage_env(ctx, root, &settings) {
        Ok(admitted) => admitted,
        Err(reason) => return Ok(unused(reason)),
    };
    let same_input = || {
        ctx.cancel.check().is_ok()
            && SourceConfig::load(root)
                .is_ok_and(|now| now.file().source_bytes() == config.file().source_bytes())
            && read_design_context(
                ctx.env,
                root,
                state,
                &info.project,
                &info.design,
                |context| {
                    let (now, texts) = context.current_snapshot();
                    now.revision == info.revision
                        && now.digest == info.digest
                        && now.uid == info.uid
                        && texts.get("design").is_some_and(|text| text == design_text)
                },
            )
            .unwrap_or(false)
    };
    if !same_input() {
        return Ok(unused("admission"));
    }
    let cache = cache::Cache::new(state, info, &payload, policy, options, text);
    if let Some(advice) = cache.as_ref().and_then(|cache| cache.load(options, &rules)) {
        if same_input()
            && design_stage_env(ctx, root, &settings).is_ok_and(|(current, _)| current == model)
        {
            return Ok(advice);
        }
        return Ok(unused("admission"));
    }
    let breaker = Breaker::new(state, &settings)?;
    if let Some(reason) = breaker.refusal() {
        return Ok(unused(reason));
    }
    if let Err(reason) = breaker.reserve() {
        return Ok(unused(reason));
    }
    let timeout = number(setting(&settings, "timeout_seconds"))
        .filter(|value| *value > 0.0 && *value <= 10.0)
        .unwrap_or(10.0);
    let deadline = Duration::from_secs_f64(timeout).max(Duration::from_nanos(1));
    let rerank = state.join("rerank");
    let folder = rerank.join("judgements");
    for (kind, message) in [
        (
            "public",
            "OAH_RERANK_JUDGEMENT_NOTICE: verified public excerpts and fixed labels go to the judge.",
        ),
        (
            "design",
            "OAH_RERANK_JUDGEMENT_DESIGN_NOTICE: permitted design excerpts also go to the judge.",
        ),
    ] {
        if [state, &rerank, &folder]
            .into_iter()
            .all(|path| matches!(inspect(path), Ok(Entry::Directory | Entry::Missing)))
            && std::fs::create_dir_all(&folder).is_ok()
            && crate::fsx::publish_new(
                &folder.join(format!("notice-{kind}.json")),
                b"{\n  \"shown\": true,\n  \"version\": 1\n}\n",
            )
            .is_ok()
        {
            notice(message);
        }
    }
    if !same_input()
        || !design_stage_env(ctx, root, &settings).is_ok_and(|(current, _)| current == model)
    {
        return Ok(unused("admission"));
    }
    let input = cache
        .as_ref()
        .map_or_else(|| digest(&payload), |cache| cache.key.clone());
    let Some(mut attempt) = Attempt::begin(state, info, &config, input) else {
        return Ok(unused("admission"));
    };
    if !same_input()
        || !design_stage_env(ctx, root, &settings).is_ok_and(|(current, _)| current == model)
    {
        attempt.finish("unknown", 0, &notice);
        return Ok(unused("admission"));
    }
    let transport = ctx.session.transport();
    let request = jev_probe::design_stage_request(&token, &payload, deadline);
    let response = Client::new(transport.as_ref()).send(&request);
    let result = match &response {
        Ok(reply) if (200..300).contains(&reply.status) => {
            read_reply(&reply.body, options, &rules).ok_or_else(|| "bad-response".into())
        }
        Ok(reply) => Err(http_reason(reply.status)),
        Err(NetError::Status { status, .. }) => Err(http_reason(*status)),
        Err(NetError::RateLimited { .. }) => Err("rate-limited".into()),
        Err(NetError::Offline {
            reason: Offline::Timeout,
            ..
        }) => Err("timeout".into()),
        Err(NetError::Offline { .. }) => Err("network".into()),
        Err(NetError::Tls { .. }) => Err("tls-handshake".into()),
        Err(NetError::TlsTrust { .. }) => Err("tls-trust".into()),
        Err(NetError::TlsCertificate { .. }) => Err("tls-certificate".into()),
        Err(_) => Err("bad-response".into()),
    };
    breaker.record(result.as_ref().map(|_| ()).map_err(String::as_str));
    attempt.finish(
        if result.is_ok() { "returned" } else { "failed" },
        1,
        &notice,
    );
    let mut advice = match result {
        Ok(advice) => advice,
        Err(reason) => return Ok(unused(&format!("error:{reason}"))),
    };
    if !same_input()
        || !design_stage_env(ctx, root, &settings).is_ok_and(|(current, _)| current == model)
    {
        advice.applied = false;
        advice.choice = None;
        advice.reason = Some("changed".into());
    } else if let (Some(cache), Ok(reply)) = (cache, response) {
        cache.save(&reply.body, &advice);
    }
    Ok(advice)
}

struct Attempt {
    path: PathBuf,
    record: Value,
}

impl Attempt {
    fn begin(
        state: &Path,
        info: &RevisionInfo,
        config: &SourceConfig,
        input: String,
    ) -> Option<Self> {
        let skills = state.join("skills");
        let folder = skills.join("attempts");
        if ![state, &skills, &folder]
            .into_iter()
            .all(|path| matches!(inspect(path), Ok(Entry::Directory | Entry::Missing)))
        {
            return None;
        }
        std::fs::create_dir_all(&folder).ok()?;
        let mut random = [0; 16];
        getrandom::fill(&mut random).ok()?;
        let nonce = sha256_hex(&random);
        let path = folder.join(format!("{nonce}.json"));
        let preparation = digest(&json!({
            "operation": "design-inspect",
            "project": info.project, "design": info.design, "uid": info.uid, "digest": info.digest,
            "config": config.file().source_bytes().map(sha256_hex), "input": input,
        }));
        let record = json!({
            "version": 1, "attempt_id": format!("sha256:{nonce}"), "preparation_digest": preparation,
            "requests": [{"kind": "skill-judge", "input_digest": input, "state": "unknown",
                          "requests": null, "outcome_digest": null}],
            "omitted": 0, "usage": "unknown", "at": chrono::Utc::now().to_rfc3339(), "counted": false,
        });
        crate::fsx::publish_new(&path, pretty_bytes(&record, 2).as_bytes()).ok()?;
        Some(Self { path, record })
    }

    fn finish(&mut self, outcome: &str, requests: u8, notice: &impl Fn(&str)) {
        let row = &mut self.record["requests"][0];
        row["state"] = json!(outcome);
        row["requests"] = json!(requests);
        if outcome == "returned" {
            row["outcome_digest"] = json!(digest(&json!({"status": "returned"})));
        }
        self.record["at"] = json!(chrono::Utc::now().to_rfc3339());
        if crate::fsx::write_atomic(&self.path, pretty_bytes(&self.record, 2).as_bytes()).is_err() {
            notice(
                "OAH_SKILLS_ATTEMPT_SAVE_FAILED: the request outcome could not be saved; the saved request count is unknown",
            );
        }
    }
}

fn digest(value: &Value) -> String {
    format!("sha256:{}", sha256_hex(canonical(value).as_bytes()))
}

fn unused(reason: &str) -> StageAdvice {
    StageAdvice {
        status: format!("unused({reason})"),
        applied: false,
        choice: None,
        reason: None,
    }
}

fn valid_options(options: &BTreeMap<String, &'static str>) -> bool {
    (2..=STAGES.len()).contains(&options.len())
        && options.iter().enumerate().all(|(i, (key, id))| {
            *key == format!("o{i}") && STAGES.iter().any(|stage| stage.id == *id)
        })
}

fn payload(model: &str, options: &BTreeMap<String, &'static str>, text: &str) -> Value {
    let mut fields = Map::new();
    let mut criteria = Map::new();
    for (key, stage) in options {
        fields.insert(format!("{key}:stage"), json!(stage));
        criteria.insert(
            key.clone(),
            json!(format!(
                "Option {key}: the fields whose role starts with `{key}:`."
            )),
        );
    }
    fields.insert("context".into(), json!(text));
    json!({
        "model": model,
        "state": {"purpose": PURPOSE, "fields": fields},
        "questions": {
            "choice": {"type": "choice", "instructions": "Which candidate design stage covers the unresolved decision in context?", "criteria": criteria},
            "fits": {"type": "noul", "instructions": "Does any candidate stage cover that unresolved decision?", "criteria": {
                "true": "At least one candidate's stage or its checks cover the unresolved decision.",
                "false": "The decision is outside every candidate stage."
            }}
        }
    })
}

pub(crate) fn scan_judgement_payload(value: &Value, chars: &mut usize, flagged: &mut bool) {
    static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+").unwrap()
    });
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                *chars += key.chars().count();
                *flagged |= EMAIL.is_match(key) || crate::privacy::screen_hit(key).is_some();
                scan_judgement_payload(value, chars, flagged);
            }
        }
        Value::Array(items) => {
            for item in items {
                scan_judgement_payload(item, chars, flagged);
            }
        }
        Value::String(text) => {
            *chars += text.chars().count();
            *flagged |= EMAIL.is_match(text) || crate::privacy::screen_hit(text).is_some();
        }
        _ => {}
    }
}

fn setting<'a>(table: &'a SourceTable, key: &str) -> Option<&'a Setting> {
    match table.get(key)? {
        SourceValue::Value(leaf) => Some(leaf.value()),
        _ => None,
    }
}

pub(crate) fn judgement_identity_settings(
    policy: &SourceTable,
) -> Result<serde_json::Map<String, Value>, String> {
    Rules::parse(policy)?;
    policy
        .keys()
        .map(|key| {
            let value = match setting(policy, key) {
                Some(Setting::Boolean(value)) => json!(value),
                Some(Setting::Integer(value)) => json!(value),
                Some(Setting::Float(value)) => json!(value),
                _ => return Err(invalid_setting(key)),
            };
            Ok((key.into(), value))
        })
        .collect()
}

fn number(value: Option<&Setting>) -> Option<f64> {
    let value = value?;
    value
        .as_float()
        .or_else(|| value.as_integer().map(|n| n as f64))
}

struct Rules {
    enabled: bool,
    send_design_text: bool,
    yes: f64,
    no: f64,
    choice_min: f64,
    max_questions: usize,
    max_state_chars: usize,
}

impl Rules {
    fn parse(policy: &SourceTable) -> Result<Self, String> {
        let flag = |key| {
            setting(policy, key)
                .and_then(Setting::as_bool)
                .ok_or_else(|| invalid_setting(key))
        };
        let integer = |key, min, max| {
            setting(policy, key)
                .and_then(Setting::as_integer)
                .filter(|v| (min..=max).contains(v))
                .map(|value| value as usize)
                .ok_or_else(|| invalid_setting(key))
        };
        let bounded = |key, max| {
            number(setting(policy, key))
                .filter(|v| (0.0..=max).contains(v))
                .ok_or_else(|| invalid_setting(key))
        };
        let result = Self {
            enabled: flag("enabled")?,
            send_design_text: flag("send_design_text")?,
            yes: bounded("yes", 1.0)?,
            no: bounded("no", 1.0)?,
            choice_min: bounded("choice_min", 1.0)?,
            max_questions: integer("max_questions", 1, 64)?,
            max_state_chars: integer("max_state_chars", 1000, 32000)?,
        };
        flag("send_task_text")?;
        bounded("level_min", 1.0)?;
        bounded("cache_hours", 720.0)?;
        if result.no >= result.yes {
            return Err("OAH_CONFIG_INVALID: rerank.judgement.no must be less than yes".into());
        }
        Ok(result)
    }
}

fn invalid_setting(key: &str) -> String {
    format!("OAH_CONFIG_INVALID: rerank.judgement.{key} is outside its supported type or range")
}

fn http_reason(status: u16) -> String {
    match status {
        401 => "unauthorized".into(),
        429 => "rate-limited".into(),
        529 => "overloaded".into(),
        _ => format!("http-{status}"),
    }
}

fn read_reply(
    body: &[u8],
    options: &BTreeMap<String, &'static str>,
    rules: &Rules,
) -> Option<StageAdvice> {
    static MODEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,64}$").unwrap());
    let raw = std::str::from_utf8(body).ok()?;
    if source_decode_reason(raw).is_some() {
        return None;
    }
    let reply: Value = serde_json::from_str(raw).ok()?;
    if reply.get("model").is_some_and(|model| {
        !model.is_null() && !model.as_str().is_some_and(|model| MODEL.is_match(model))
    }) {
        return None;
    }
    let answers = reply["answers"].as_object()?;
    let fits = answers.get("fits")?.as_object()?;
    let choice = answers.get("choice")?.as_object()?;
    if answers.len() != 2
        || fits.len() != 2
        || fits.get("type")?.as_str()? != "noul"
        || choice.len() != 4
        || choice.get("type")?.as_str()? != "choice"
    {
        return None;
    }
    let probability = |value: &Value| value.as_f64().filter(|v| (0.0..=1.0).contains(v));
    let fit = probability(fits.get("noul")?)?;
    probability(choice.get("confidence")?)?;
    let picked = choice.get("choice")?.as_str()?;
    let probabilities = choice.get("probabilities")?.as_object()?;
    let confidence = probability(probabilities.get(picked)?)?;
    if !options.contains_key(picked) || probabilities.len() != options.len() {
        return None;
    }
    let mut sum = 0.0;
    for key in options.keys() {
        let p = probability(probabilities.get(key)?)?;
        if p > confidence {
            return None;
        }
        sum += p;
    }
    if (sum - 1.0).abs() > 0.01 {
        return None;
    }
    let reason = if fit <= rules.no {
        Some("no-match")
    } else if fit < rules.yes || confidence < rules.choice_min {
        Some("uncertain")
    } else {
        None
    };
    Some(StageAdvice {
        status: "used".into(),
        applied: reason.is_none(),
        choice: reason.is_none().then(|| picked.into()),
        reason: reason.map(str::to_owned),
    })
}
