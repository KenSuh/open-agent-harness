use super::{CheckError, read, repr};
use num_bigint::{BigInt, ToBigInt};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

pub(super) fn check(
    path: &Path,
    key: Option<&str>,
    expected: Option<&str>,
) -> Result<String, CheckError> {
    let expected = expected.map(parse).transpose().map_err(|error| {
        CheckError::Usage(format!(
            "--equals must be JSON, such as '\"text\"', 3 or true ({error})"
        ))
    })?;
    let contents = read(path)?;
    let data = parse(&contents).map_err(|error| {
        CheckError::Failed(format!(
            "json: {} is not valid JSON ({error})",
            path.display()
        ))
    })?;
    let key = key.filter(|key| !key.is_empty());
    let mut selected = &data;
    if let Some(key) = key {
        for part in key.split('.') {
            selected = selected.child(part).ok_or_else(|| {
                CheckError::Failed(format!(
                    "json: key {key} is not present (stopped at {})",
                    repr(part)
                ))
            })?;
        }
    }
    if let Some(expected) = expected
        && (std::mem::discriminant(&selected.value) != std::mem::discriminant(&expected.value)
            || !selected.equal(&expected))
    {
        let location = key.unwrap_or("the document");
        return Err(CheckError::Failed(format!(
            "json: {location} is {}, expected {}",
            selected.source.chars().take(200).collect::<String>(),
            expected.source.chars().take(200).collect::<String>(),
        )));
    }
    let mut detail = path.display().to_string();
    if let Some(key) = key {
        detail.push(' ');
        detail.push_str(key);
    }
    Ok(detail)
}

struct Json<'a> {
    source: &'a str,
    value: Value<'a>,
}

enum Value<'a> {
    Null,
    Bool(bool),
    Integer(BigInt),
    Float(f64),
    String(String),
    Array(Vec<Json<'a>>),
    Object(BTreeMap<String, Json<'a>>),
}

fn parse(input: &str) -> Result<Json<'_>, String> {
    let raw: &RawValue = deserialize(input)?;
    Json::from_raw(raw, 0)
}

fn deserialize<'a, T: Deserialize<'a>>(input: &'a str) -> Result<T, String> {
    serde_json::from_str(input).map_err(|error| error.to_string())
}

impl<'a> Json<'a> {
    fn from_raw(raw: &'a RawValue, depth: usize) -> Result<Self, String> {
        if depth >= 128 {
            return Err("JSON nesting exceeds the native limit of 128".into());
        }
        let source = raw.get();
        let value = match source.as_bytes()[0] {
            b'n' => Value::Null,
            b't' | b'f' => Value::Bool(source == "true"),
            b'"' => Value::String(deserialize(source)?),
            b'[' => Value::Array(
                deserialize::<Vec<&RawValue>>(source)?
                    .into_iter()
                    .map(|raw| Self::from_raw(raw, depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            b'{' => {
                let mut values = BTreeMap::new();
                for (name, raw) in deserialize::<ObjectEntries<'_>>(source)?.0 {
                    values.insert(name, Self::from_raw(raw, depth + 1)?);
                }
                Value::Object(values)
            }
            _ if source.contains(['.', 'e', 'E']) => Value::Float(
                source
                    .parse()
                    .map_err(|_| "unrepresentable floating-point number")?,
            ),
            _ => {
                if source.trim_start_matches('-').len() > 4300 {
                    return Err("integer exceeds Python's default limit of 4300 digits".into());
                }
                Value::Integer(source.parse().map_err(|_| "unrepresentable integer")?)
            }
        };
        Ok(Self { source, value })
    }

    fn child(&self, part: &str) -> Option<&Self> {
        match &self.value {
            Value::Object(fields) => fields.get(part),
            Value::Array(items) if part == "0" => items.first(),
            Value::Array(items)
                if part.starts_with(|c| ('1'..='9').contains(&c))
                    && part.bytes().all(|b| b.is_ascii_digit()) =>
            {
                items.get(part.parse::<usize>().ok()?)
            }
            _ => None,
        }
    }

    fn equal(&self, other: &Self) -> bool {
        use Value::*;
        match (&self.value, &other.value) {
            (Null, Null) => true,
            (Bool(a), Bool(b)) => a == b,
            (String(a), String(b)) => a == b,
            (Integer(a), Integer(b)) => a == b,
            (Float(a), Float(b)) => a == b,
            (Integer(integer), Float(float)) | (Float(float), Integer(integer)) => {
                float.fract() == 0.0 && float.to_bigint().as_ref() == Some(integer)
            }
            (Bool(flag), Integer(integer)) | (Integer(integer), Bool(flag)) => {
                *integer == BigInt::from(u8::from(*flag))
            }
            (Bool(flag), Float(float)) | (Float(float), Bool(flag)) => {
                *float == f64::from(u8::from(*flag))
            }
            (Array(a), Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.equal(b)),
            (Object(a), Object(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(key, a)| b.get(key).is_some_and(|b| a.equal(b)))
            }
            _ => false,
        }
    }
}

struct ObjectEntries<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for ObjectEntries<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;

        impl<'de> Visitor<'de> for Entries {
            type Value = ObjectEntries<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> Result<Self::Value, M::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = access.next_entry()? {
                    entries.push(entry);
                }
                Ok(ObjectEntries(entries))
            }
        }

        deserializer.deserialize_map(Entries)
    }
}
