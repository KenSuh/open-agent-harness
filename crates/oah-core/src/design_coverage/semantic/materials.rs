use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, value::RawValue};
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::design_records::{check_id, valid_digest};
use crate::intent::{normalize_newlines, python_space};
use crate::lease_document::{json_tokens, source_decode_reason};
use crate::review::json::python_float;

use super::{semantic_digest, sha256_hex};

const FENCE: &str = "```oah-materials";

pub fn materials_projection(texts: &BTreeMap<String, String>) -> Option<Box<RawValue>> {
    let Some(text) = texts.get("materials") else {
        return RawValue::from_string(r#"{"state":"absent"}"#.into()).ok();
    };
    let canonical = validated_materials(text)?;
    let input: BTreeMap<String, &RawValue> = serde_json::from_str(&canonical).ok()?;
    let project = |key: &str, fields: &[&str]| -> Option<String> {
        let items: Vec<BTreeMap<String, &RawValue>> =
            serde_json::from_str(input.get(key)?.get()).ok()?;
        let mut result = String::from("[");
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                result.push(',');
            }
            result.push('{');
            for (index, key) in fields.iter().enumerate() {
                if index > 0 {
                    result.push(',');
                }
                result.push_str(&format!("\"{key}\":"));
                result.push_str(item.get(*key).map_or("null", |raw| raw.get()));
            }
            result.push('}');
        }
        result.push(']');
        Some(result)
    };
    let decisions = project("decisions", &["id", "status", "chosen"])?;
    let materials = project(
        "materials",
        &["id", "decision", "choice", "source", "spec_digest"],
    )?;
    let digest = sha256_hex(
        input
            .get("decision_inputs")
            .map_or("null", |raw| raw.get())
            .as_bytes(),
    );
    RawValue::from_string(format!(
        r#"{{"state":"parsed","decision_inputs":"sha256:{digest}","decisions":{decisions},"materials":{materials}}}"#
    )).ok()
}

pub(crate) fn validated_materials(text: &str) -> Option<String> {
    let raw = data_block(text)?;
    let mut canonical = String::new();
    canonical_raw(&raw, &mut canonical, 32)?;
    let input = serde_json::from_str(&canonical).ok()?;
    validate_wire(&canonical, &input)?;
    Some(canonical)
}

fn data_block(text: &str) -> Option<Box<RawValue>> {
    if text.len() >= 1024 * 1024 {
        return None;
    }
    let normalized = text.replace("\r\n", "\n");
    let prefix = format!("{FENCE}\n");
    let body = normalized
        .rsplit_once(&format!("\n{prefix}"))
        .map(|(_, body)| body)
        .or_else(|| normalized.strip_prefix(&prefix))?;
    let mut lines = body.split('\n');
    let raw = lines.next()?;
    if lines.next() != Some("```")
        || lines.any(|line| !line.chars().all(python_space))
        || source_decode_reason(raw).is_some()
    {
        return None;
    }
    RawValue::from_string(raw.to_owned()).ok()
}

fn validate_wire(canonical: &str, fields: &BTreeMap<String, &RawValue>) -> Option<()> {
    let shape_only: String = json_tokens(canonical)
        .map(|token| {
            if wide_integer(token) {
                if token.starts_with('-') {
                    "-9223372036854775808"
                } else {
                    "18446744073709551615"
                }
            } else {
                token
            }
        })
        .collect();
    let record: Value = serde_json::from_str(&shape_only).ok()?;
    let decisions = record["decisions"].as_array()?;
    let materials = record["materials"].as_array()?;
    let stacks = record["stacks"].as_array()?;
    let version = &record["version"];
    if version == true || version.as_f64() == Some(1.0) {
        materials
            .iter()
            .all(|item| {
                id(&item["id"])
                    && id(&item["source"]["id"])
                    && digest(&item["snapshot"])
                    && digest(&item["spec_digest"])
            })
            .then_some(())
    } else if version.as_f64() == Some(2.0) {
        let envelopes: Vec<&RawValue> =
            serde_json::from_str(fields.get("portable_evidence")?.get()).ok()?;
        let envelopes: Vec<_> = envelopes
            .into_iter()
            .map(|item| {
                item.get()
                    .starts_with('{')
                    .then(|| format!("sha256:{}", sha256_hex(item.get().as_bytes())))
            })
            .collect::<Option<_>>()?;
        validate_v2(&record, decisions, materials, stacks, &envelopes)
    } else {
        None
    }
}

fn wide_integer(token: &str) -> bool {
    let digits = token.strip_prefix('-').unwrap_or(token);
    digits.len() >= 19
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && token.parse::<i64>().is_err()
        && token.parse::<u64>().is_err()
}

pub(super) fn canonical_raw(value: &RawValue, output: &mut String, remaining: usize) -> Option<()> {
    let nested = remaining.checked_sub(1)?;
    let raw = value.get();
    match raw.as_bytes().first()? {
        b'{' => {
            let fields: BTreeMap<String, &RawValue> = serde_json::from_str(raw).ok()?;
            output.push('{');
            for (index, (key, value)) in fields.into_iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                output.push_str(&serde_json::to_string(&key).ok()?);
                output.push(':');
                canonical_raw(value, output, nested)?;
            }
            output.push('}');
        }
        b'[' => {
            let items: Vec<&RawValue> = serde_json::from_str(raw).ok()?;
            output.push('[');
            for (index, item) in items.into_iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                canonical_raw(item, output, nested)?;
            }
            output.push(']');
        }
        b'"' => {
            let text: String = serde_json::from_str(raw).ok()?;
            output.push_str(&serde_json::to_string(&text).ok()?);
        }
        b'-' | b'0'..=b'9' if raw.contains(['.', 'e', 'E']) => {
            let number = raw.parse::<f64>().ok().filter(|value| value.is_finite())?;
            output.push_str(&python_float(number));
        }
        b'-' | b'0'..=b'9' => {
            if raw.trim_start_matches('-').len() > 20 {
                return None;
            }
            output.push_str(if raw == "-0" { "0" } else { raw });
        }
        _ => output.push_str(raw),
    }
    Some(())
}

fn fields(value: &Value, names: &[&str]) -> bool {
    value.as_object().is_some_and(|map| {
        map.len() == names.len() && names.iter().all(|key| map.contains_key(*key))
    })
}

fn id(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|id| check_id(id, "materials").is_ok())
}

fn digest(value: &Value) -> bool {
    value.as_str().is_some_and(valid_digest)
}

fn unsafe_char(ch: char) -> bool {
    (ch.is_ascii_control() && !matches!(ch, '\t' | '\n'))
        || matches!(
            get_general_category(ch),
            GeneralCategory::Format
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
        )
}

fn line(value: &Value, limit: usize, optional: bool) -> bool {
    value.as_str().is_some_and(|text| {
        (optional || !text.is_empty())
            && text.chars().count() <= limit
            && !text.chars().any(unsafe_char)
            && text
                .split(python_space)
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
                == text
    })
}

fn lines(value: &Value, max_items: usize, limit: usize) -> bool {
    value.as_array().is_some_and(|items| {
        items.len() <= max_items && items.iter().all(|item| line(item, limit, false))
    })
}

fn list_of(value: &Value, valid: impl Fn(&Value) -> bool) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(valid))
}

fn nullable(value: &Value, valid: impl Fn(&Value) -> bool) -> bool {
    value.is_null() || valid(value)
}

fn narrative(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        text.len() <= 64 * 1024
            && normalize_newlines(text) == text
            && text.trim_matches('\n') == text
            && !text.chars().any(unsafe_char)
            && text.split('\n').all(|line| {
                let line = line.trim_start_matches(python_space);
                !line.to_lowercase().starts_with("<!-- oah") && !line.starts_with(FENCE)
            })
    })
}

fn ordered<T: Ord>(mut values: impl Iterator<Item = T>) -> bool {
    let Some(mut previous) = values.next() else {
        return true;
    };
    values.all(|value| {
        let increasing = previous < value;
        previous = value;
        increasing
    })
}

fn ids(items: &[Value]) -> Option<Vec<&str>> {
    let names: Vec<_> = items
        .iter()
        .map(|item| item["id"].as_str())
        .collect::<Option<_>>()?;
    (items.iter().all(|item| id(&item["id"])) && ordered(names.iter().copied())).then_some(names)
}

fn validate_v2(
    record: &Value,
    decisions: &[Value],
    materials: &[Value],
    stacks: &[Value],
    envelopes: &[String],
) -> Option<()> {
    if !fields(
        record,
        &[
            "version",
            "lang",
            "narrative",
            "decision_inputs",
            "decisions",
            "materials",
            "stacks",
            "portable_evidence",
        ],
    ) || !matches!(record["lang"].as_str(), Some("en" | "ko"))
        || !narrative(&record["narrative"])
    {
        return None;
    }
    let inputs = record["decision_inputs"].as_object()?;
    let decision_ids = ids(decisions)?;
    let materials_by_id: BTreeMap<_, _> = ids(materials)?.into_iter().zip(materials).collect();
    ids(stacks)?;
    if !ordered(envelopes.iter()) || inputs.len() != decisions.len() {
        return None;
    }
    let known_materials = |value: &Value| {
        value.as_array().is_some_and(|names| {
            let names: Option<Vec<_>> = names.iter().map(Value::as_str).collect();
            names.is_some_and(|names| {
                ordered(names.iter().copied())
                    && names.iter().all(|name| materials_by_id.contains_key(name))
            })
        })
    };
    for (decision, ident) in decisions.iter().zip(&decision_ids) {
        let input = inputs.get(*ident)?;
        let status = decision["status"].as_str()?;
        let allowed = &decision["alternatives"];
        let chosen = &decision["chosen"];
        if !fields(
            input,
            &["need", "constraints", "platform", "kind", "compatibility"],
        ) || !line(&input["need"], 1000, false)
            || !line(&input["kind"], 64, true)
            || !["constraints", "platform", "compatibility"]
                .iter()
                .all(|key| lines(&input[*key], 32, 200))
            || !fields(
                decision,
                &[
                    "id",
                    "need",
                    "status",
                    "chosen",
                    "alternatives",
                    "reason",
                    "based_on",
                    "unverified",
                    "input_basis",
                    "supported_bases",
                    "resolutions",
                ],
            )
            || decision["need"] != input["need"]
            || !matches!(status, "open" | "proposed" | "selected")
            || !line(&decision["reason"], 1000, true)
            || !lines(&decision["unverified"], 32, 200)
            || !design_ref(&decision["based_on"])
            || !input_basis(&decision["input_basis"])
            || !known_materials(allowed)
            || !list_of(&decision["resolutions"], |item| resolution(item, ident))
        {
            return None;
        }
        let supported = decision["supported_bases"].as_array()?;
        let mut seen = HashSet::new();
        if supported.is_empty()
            || !supported
                .iter()
                .all(|item| digest(item) && seen.insert(item.as_str()))
        {
            return None;
        }
        if !chosen.is_null() {
            let chosen = materials_by_id.get(chosen.as_str()?)?;
            if status == "selected"
                && (chosen["decision"] != *ident || chosen["choice"] != "selected")
            {
                return None;
            }
        } else if status == "selected" {
            return None;
        }
    }
    if !materials.iter().all(|item| {
        material(item, envelopes)
            && if item["decision"].is_null() {
                item["choice"] != "selected"
            } else {
                item["decision"]
                    .as_str()
                    .is_some_and(|name| decision_ids.contains(&name))
            }
    }) {
        return None;
    }
    stacks
        .iter()
        .all(|stack| {
            fields(
                stack,
                &[
                    "id",
                    "languages",
                    "materials",
                    "compatibility",
                    "evidence",
                    "learning_cost",
                    "operating_cost",
                    "reason",
                    "chosen",
                ],
            ) && lines(&stack["languages"], 16, 40)
                && stack["languages"]
                    .as_array()
                    .is_some_and(|languages| !languages.is_empty())
                && known_materials(&stack["materials"])
                && runs(&stack["evidence"], &stack["compatibility"])
                && line(&stack["learning_cost"], 200, true)
                && line(&stack["operating_cost"], 200, true)
                && line(&stack["reason"], 1000, true)
                && stack["chosen"].is_boolean()
        })
        .then_some(())
}

fn design_ref(value: &Value) -> bool {
    fields(value, &["project", "uid", "design", "revision", "digest"])
        && id(&value["project"])
        && id(&value["design"])
        && line(&value["uid"], 80, false)
        && value["revision"].as_u64().is_some_and(|n| n > 0)
        && digest(&value["digest"])
}

fn input_basis(value: &Value) -> bool {
    fields(
        value,
        &[
            "version",
            "project",
            "uid",
            "design",
            "title",
            "parts",
            "decision_inputs_digest",
        ],
    ) && (value["version"] == true || value["version"].as_f64() == Some(1.0))
        && id(&value["project"])
        && id(&value["design"])
        && line(&value["uid"], 80, false)
        && value["title"].is_string()
        && digest(&value["decision_inputs_digest"])
        && value["parts"].as_object().is_some_and(|parts| {
            parts
                .iter()
                .all(|(name, value)| name != "materials" && digest(value))
        })
}

fn time(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        text.len() == 25
            && text.ends_with("+00:00")
            && chrono::DateTime::parse_from_rfc3339(text)
                .ok()
                .is_some_and(|time| {
                    time.format("%Y-%m-%dT%H:%M:%S+00:00").to_string() == text
                        && &text[..4] != "0000"
                        && &text[17..19] != "60"
                })
    })
}

fn resolution(value: &Value, ident: &str) -> bool {
    let references = &value["old_and_new_design_refs"];
    let dependencies = &value["source_dependencies"];
    fields(
        value,
        &[
            "kind",
            "decision_id",
            "from_basis",
            "to_basis",
            "old_and_new_design_refs",
            "source_dependencies",
            "policy_digest",
            "reason",
            "actor",
            "at",
        ],
    ) && matches!(value["kind"].as_str(), Some("carry" | "reselected"))
        && value["decision_id"] == ident
        && ["from_basis", "to_basis", "policy_digest"]
            .iter()
            .all(|key| digest(&value[*key]))
        && fields(references, &["old", "new"])
        && design_ref(&references["old"])
        && design_ref(&references["new"])
        && dependencies.as_array().is_some_and(|items| {
            items.len() <= 64
                && items.iter().all(|item| {
                    fields(
                        item,
                        &[
                            "material",
                            "source",
                            "spec_digest",
                            "snapshot",
                            "registered_spec",
                            "head",
                        ],
                    ) && id(&item["material"])
                        && id(&item["source"])
                        && digest(&item["spec_digest"])
                        && digest(&item["snapshot"])
                        && nullable(&item["registered_spec"], digest)
                        && nullable(&item["head"], digest)
                })
                && items.windows(2).all(|pair| {
                    let key = |index: usize| {
                        (
                            pair[index]["material"].as_str(),
                            pair[index]["source"].as_str(),
                        )
                    };
                    key(0) <= key(1)
                })
        })
        && line(&value["reason"], 1000, false)
        && line(&value["actor"], 200, false)
        && time(&value["at"])
}

fn runs(value: &Value, status: &Value) -> bool {
    let Some(items) = value.as_array() else {
        return false;
    };
    let compatible = match status.as_str() {
        Some("untested") => true,
        Some("incompatible") => !items.is_empty(),
        Some("tested") => !items.is_empty() && items.iter().all(|item| item["exit"] == 0),
        _ => false,
    };
    compatible
        && items.len() <= 8
        && items.iter().all(|item| {
            fields(
                item,
                &["environment", "command", "exit", "at", "output_sha256"],
            ) && line(&item["environment"], 200, false)
                && line(&item["command"], 500, false)
                && integer(&item["exit"])
                && time(&item["at"])
                && item["output_sha256"].as_str().is_some_and(|sha| {
                    sha.len() == 64 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                })
        })
}

fn integer(value: &Value) -> bool {
    value.is_i64() || value.is_u64()
}

fn material(value: &Value, envelopes: &[String]) -> bool {
    let source = &value["source"];
    let package = &value["package"];
    let integration = &value["integration"];
    let checked = &value["checked"];
    if !fields(
        value,
        &[
            "id",
            "decision",
            "choice",
            "source",
            "spec_digest",
            "snapshot",
            "observation",
            "reviewed",
            "release",
            "package",
            "license",
            "integration",
            "services",
            "checked",
            "unverified",
            "notes",
            "portable_evidence_id",
        ],
    ) || !matches!(
        value["choice"].as_str(),
        Some("candidate" | "proposed" | "selected")
    ) || !matches!(
        value["observation"].as_str(),
        Some("verified" | "unverified")
    ) || !id(&source["id"])
        || !digest(&value["spec_digest"])
        || !digest(&value["snapshot"])
        || !nullable(&value["decision"], id)
        || !strings(
            checked,
            &["historical", "freshness_when_recorded"],
            &[
                "observation",
                "attempted_at",
                "observed_at",
                "verified_at",
                "confirmed_at",
            ],
            &[],
        )
        || !fields(integration, &["method", "status", "evidence", "claim"])
        || !matches!(
            integration["method"].as_str(),
            Some("dependency" | "vendored" | "reference" | "service")
        )
        || integration["claim"] != "reported"
        || !runs(&integration["evidence"], &integration["status"])
        || !lines(&value["services"], 32, 200)
        || !lines(&value["unverified"], 32, 200)
        || !line(&value["notes"], 1000, true)
        || !nullable(package, |p| {
            fields(p, &["ecosystem", "name", "version", "registry"])
                && line(&p["ecosystem"], 40, false)
                && line(&p["name"], 200, false)
                && line(&p["version"], 64, false)
                && p["registry"] == "unverified"
        })
    {
        return false;
    }
    if source["provider"] == "authored" {
        authored(value, source)
    } else {
        strings(
            source,
            &[
                "id",
                "provider",
                "locator",
                "track",
                "tag_prefix",
                "channel",
                "verification_policy",
            ],
            &["ref", "manifest_path", "release_order", "selection_policy"],
            &["paths"],
        ) && list_of(&source["paths"], Value::is_string)
            && value["portable_evidence_id"]
                .as_str()
                .is_some_and(|hash| envelopes.iter().any(|item| item == hash))
            && nullable(&value["reviewed"], reviewed)
            && nullable(&value["release"], release)
            && nullable(&value["license"], license)
    }
}

fn authored(value: &Value, source: &Value) -> bool {
    let Some(text) = source["text"].as_str() else {
        return false;
    };
    let mut spec = source.clone();
    spec.as_object_mut()
        .expect("authored source is an object")
        .remove("text");
    fields(
        source,
        &[
            "id",
            "provider",
            "kind",
            "locator",
            "revision",
            "author",
            "at",
            "limitations",
            "evidence",
            "text",
        ],
    ) && source["id"] == value["id"]
        && matches!(
            source["kind"].as_str(),
            Some("authored" | "local-unverified")
        )
        && line(&source["locator"], 1000, false)
        && line(&source["author"], 200, true)
        && line(&source["revision"], 200, true)
        && nullable(&source["at"], time)
        && lines(&source["limitations"], 32, 200)
        && source["limitations"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        && lines(&source["evidence"], 32, 200)
        && narrative(&source["text"])
        && !text.is_empty()
        && value["spec_digest"] == semantic_digest(&spec)
        && value["snapshot"] == format!("sha256:{}", sha256_hex(text.as_bytes()))
        && value["observation"] == "unverified"
        && ["reviewed", "release", "license", "portable_evidence_id"]
            .iter()
            .all(|key| value[*key].is_null())
        && value["checked"]["historical"] == "unverified"
        && [
            "observation",
            "attempted_at",
            "observed_at",
            "verified_at",
            "confirmed_at",
        ]
        .iter()
        .all(|key| value["checked"][*key].is_null())
}

fn strings(value: &Value, required: &[&str], optional: &[&str], other: &[&str]) -> bool {
    value.as_object().is_some_and(|map| {
        map.len() == required.len() + optional.len() + other.len()
            && required.iter().all(|key| value[*key].is_string())
            && optional.iter().all(|key| {
                map.get(*key)
                    .is_some_and(|item| nullable(item, Value::is_string))
            })
            && other.iter().all(|key| map.contains_key(*key))
    })
}

fn reviewed(value: &Value) -> bool {
    (strings(
        value,
        &[],
        &["commit", "ref", "tree", "tag_object"],
        &["files"],
    ) && list_of(&value["files"], |file| {
        strings(file, &["path", "mode", "blob", "sha256"], &[], &["size"]) && integer(&file["size"])
    })) || (strings(
        value,
        &["url", "final_url", "content_type", "sha256", "text_sha256"],
        &[],
        &["bytes", "text_bytes"],
    ) && integer(&value["bytes"])
        && integer(&value["text_bytes"]))
}

fn release(value: &Value) -> bool {
    strings(
        value,
        &[
            "tag",
            "commit",
            "tree",
            "channel",
            "metadata_digest",
            "release_observation",
            "selection",
        ],
        &[
            "tag_object",
            "created_at",
            "published_at",
            "updated_at",
            "html_url",
        ],
        &["id", "prerelease", "notes", "limitations"],
    ) && integer(&value["id"])
        && value["prerelease"].is_boolean()
        && nullable(&value["notes"], |item| {
            strings(item, &["sha256"], &[], &["bytes"]) && integer(&item["bytes"])
        })
        && list_of(&value["limitations"], Value::is_string)
}

fn license(value: &Value) -> bool {
    strings(
        value,
        &["form", "eligibility", "policy_digest", "reason"],
        &["expression", "usable_under"],
        &[
            "ids",
            "alternatives",
            "strict",
            "policy",
            "evidence",
            "notices",
            "declared",
            "scopes",
            "problems",
        ],
    ) && value["strict"].is_boolean()
        && ["ids", "alternatives", "policy", "problems"]
            .iter()
            .all(|key| list_of(&value[*key], Value::is_string))
        && list_of(&value["evidence"], |item| {
            strings(item, &["path", "blob", "sha256"], &["spdx"], &["strict"])
                && item["strict"].is_boolean()
        })
        && list_of(&value["notices"], |item| {
            strings(item, &["path", "blob", "sha256"], &[], &[])
        })
        && nullable(&value["declared"], |item| {
            strings(item, &["path", "field", "value"], &[], &[])
        })
        && list_of(&value["scopes"], |item| {
            strings(item, &["path"], &["level"], &["files", "nested"])
                && list_of(&item["files"], Value::is_string)
                && list_of(&item["nested"], Value::is_string)
        })
}
