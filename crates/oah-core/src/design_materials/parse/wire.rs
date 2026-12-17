use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};

use crate::design_records::valid_digest;
use crate::lease_document::{json_tokens, ordered_wtf8_members, source_string};

use super::{MAX_DEPTH, Result, decode_value, fields::id, invalid, json_value, parse};

pub(super) struct Fields<'a>(Vec<(Cow<'a, [u8]>, &'a str)>);

impl<'a> Fields<'a> {
    fn read(text: &'a str) -> Option<Self> {
        ordered_wtf8_members(text).map(Self)
    }

    fn get(&self, key: &str) -> &'a str {
        self.0
            .iter()
            .find_map(|(name, value)| (name.as_ref() == key.as_bytes()).then_some(*value))
            .unwrap_or("null")
    }
}

pub(super) fn legacy(raw: &RawValue) -> Option<Fields<'_>> {
    let fields = Fields::read(raw.get())?;
    let version = fields.get("version");
    (version == "true" || version.parse::<f64>() == Ok(1.0)).then_some(fields)
}

pub(super) fn validate_legacy(raw: &RawValue, record: &Fields<'_>) -> Result<()> {
    let mut depth = 1;
    for token in json_tokens(raw.get()) {
        match token {
            "]" | "}" => depth -= 1,
            ":" | "," => {}
            _ if depth > MAX_DEPTH => {
                return Err(invalid(format!("nests deeper than {MAX_DEPTH} levels")));
            }
            "[" | "{" => depth += 1,
            _ => {}
        }
    }
    for key in ["decisions", "materials", "stacks"] {
        if !record.get(key).starts_with('[') {
            return Err(invalid(format!(
                "the version-1 data block has no {key} list"
            )));
        }
    }
    for item in json_value::<Vec<&RawValue>>(record.get("materials"))? {
        let bad_material =
            || invalid("a version-1 material has no source, snapshot or spec digest");
        let material = Fields::read(item.get()).ok_or_else(bad_material)?;
        let source = Fields::read(material.get("source")).ok_or_else(bad_material)?;
        for key in ["snapshot", "spec_digest"] {
            if !serde_json::from_str::<String>(material.get(key))
                .is_ok_and(|hash| valid_digest(&hash))
            {
                return Err(bad_material());
            }
        }
        for (field, what) in [
            (material.get("id"), "material"),
            (source.get("id"), "source"),
        ] {
            id(&decode_value(json_value(field)?, MAX_DEPTH)?, what)?;
        }
    }
    Ok(())
}

pub(super) fn legacy_decisions(raw: &RawValue) -> Result<Vec<(Box<RawValue>, Box<RawValue>)>> {
    let record = Fields::read(raw.get()).expect("validated legacy record");
    json_value::<Vec<&RawValue>>(record.get("decisions"))?
        .into_iter()
        .filter_map(|item| Fields::read(item.get()))
        .map(|item| Ok((json_value(item.get("id"))?, json_value(item.get("status"))?)))
        .collect()
}

#[derive(Serialize)]
struct Reference<'a> {
    locator: &'a RawValue,
    snapshot: String,
    source: String,
    spec_digest: String,
}

/// Return distinct external references in source and snapshot order, with
/// original order for ties. A legacy locator may be any JSON value.
pub fn refs_of(text: &str) -> Result<Vec<Box<RawValue>>> {
    let record = parse(text)?;
    let fields = Fields::read(record.get()).expect("validated record object");
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let mut seen = HashSet::new();
    for item in json_value::<Vec<&RawValue>>(fields.get("materials"))? {
        let material = Fields::read(item.get()).expect("validated material object");
        let source = Fields::read(material.get("source")).expect("validated source object");
        if source_string(source.get("provider")).as_deref() == Some(b"authored") {
            continue;
        }
        let locator: &RawValue = json_value(source.get("locator"))?;
        let source: String = json_value(source.get("id"))?;
        let snapshot: String = json_value(material.get("snapshot"))?;
        let spec_digest: String = json_value(material.get("spec_digest"))?;
        let key = (source.clone(), snapshot.clone());
        if seen.insert((key.clone(), spec_digest.clone(), LocatorKey::read(locator)?)) {
            let wire = to_raw_value(&Reference {
                locator,
                snapshot,
                source,
                spec_digest,
            })
            .expect("a reference contains only validated JSON");
            groups.entry(key).or_default().push(wire);
        }
    }
    Ok(groups.into_values().flatten().collect())
}

#[derive(PartialEq, Eq, Hash)]
enum LocatorKey<'a> {
    Null,
    Integer(i128),
    Float(u64),
    String(Cow<'a, [u8]>),
    Array(Vec<Self>),
    Object(BTreeMap<Cow<'a, [u8]>, Self>),
}

impl<'a> LocatorKey<'a> {
    fn read(raw: &'a RawValue) -> Result<Self> {
        let text = raw.get();
        match text.as_bytes()[0] {
            b'n' => Ok(Self::Null),
            b't' => Ok(Self::Integer(1)),
            b'f' => Ok(Self::Integer(0)),
            b'"' => Ok(Self::String(
                source_string(text).expect("validated JSON string"),
            )),
            b'[' => json_value::<Vec<&RawValue>>(text)?
                .into_iter()
                .map(Self::read)
                .collect::<Result<_>>()
                .map(Self::Array),
            b'{' => Fields::read(text)
                .expect("validated JSON object")
                .0
                .into_iter()
                .map(|(key, value)| Ok((key, Self::read(json_value(value)?)?)))
                .collect::<Result<_>>()
                .map(Self::Object),
            _ => {
                if let Ok(integer) = text.parse::<i128>() {
                    return Ok(Self::Integer(integer));
                }
                let number: f64 = text.parse().expect("validated JSON number");
                if number.fract() == 0.0 && number.abs() < 1e20 {
                    Ok(Self::Integer(number as i128))
                } else {
                    Ok(Self::Float(number.to_bits()))
                }
            }
        }
    }
}
