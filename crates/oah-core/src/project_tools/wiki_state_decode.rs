//! Decode one wiki state value from already available bytes.
//!
//! The caller supplies an inclusive byte limit for the entire input, including
//! whitespace. The profile permits at most 64 open arrays or objects, including
//! the root container. Strings and keys contain Unicode scalars. Numbers are
//! integers in `i64` or `u64`, or finite binary64 floats.
//! Decimal tokens are limited to 32 KiB to keep exponent saturation in Rust's
//! float parser from affecting representable values with very long mantissas.
//!
//! Released Python accepts lone surrogate escapes, larger integers (subject to
//! its digit limit), deeper nesting (subject to its recursion limit), and
//! overflow to infinity. This profile refuses those values. Python's `NaN` and
//! `Infinity` literals are malformed JSON here. Every member must fit the
//! profile, including members overwritten by later keys.
//!
//! Absent or unreadable state, directory validation, and recovery from decode
//! errors are the future caller's responsibility.

use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::{Map, Number, Value, value::RawValue};

pub(super) const MAX_STATE_NESTING: usize = 64;
pub(super) const MAX_DECIMAL_BYTES: usize = 32 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DecodeError {
    TooLarge,
    InvalidUtf8,
    MalformedJson,
    NestingLimit,
    LoneSurrogate,
    IntegerOutOfRange,
    DecimalTooLong,
    NonFiniteFloat,
}

pub(super) fn decode_state_record(bytes: &[u8], max_bytes: usize) -> Result<Value, DecodeError> {
    if bytes.len() > max_bytes {
        return Err(DecodeError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| DecodeError::InvalidUtf8)?;
    // Validate the full grammar and trailing input without converting numbers.
    let raw = serde_json::from_str::<&RawValue>(text).map_err(|_| DecodeError::MalformedJson)?;
    decode_value(raw, 0)
}

fn decode_value(raw: &RawValue, enclosing: usize) -> Result<Value, DecodeError> {
    let text = raw.get();
    match text.as_bytes()[0] {
        b'[' | b'{' if enclosing == MAX_STATE_NESTING => Err(DecodeError::NestingLimit),
        b'[' => {
            let items: Vec<&RawValue> =
                serde_json::from_str(text).map_err(|_| DecodeError::MalformedJson)?;
            items
                .into_iter()
                .map(|item| decode_value(item, enclosing + 1))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array)
        }
        b'{' => {
            // Syntax has already passed. Decoding a key can still reject a lone surrogate.
            let Members(members) =
                serde_json::from_str(text).map_err(|_| DecodeError::LoneSurrogate)?;
            let mut object = Map::new();
            for (key, value) in members {
                object.insert(key, decode_value(value, enclosing + 1)?);
            }
            Ok(Value::Object(object))
        }
        b'"' => serde_json::from_str::<String>(text)
            .map(Value::String)
            .map_err(|_| DecodeError::LoneSurrogate),
        b'n' => Ok(Value::Null),
        b't' => Ok(Value::Bool(true)),
        b'f' => Ok(Value::Bool(false)),
        _ => decode_number(text).map(Value::Number),
    }
}

fn decode_number(text: &str) -> Result<Number, DecodeError> {
    if text.contains(['.', 'e', 'E']) {
        if text.len() > MAX_DECIMAL_BYTES {
            return Err(DecodeError::DecimalTooLong);
        }
        let value = text
            .parse::<f64>()
            .map_err(|_| DecodeError::MalformedJson)?;
        Number::from_f64(value).ok_or(DecodeError::NonFiniteFloat)
    } else if text.starts_with('-') {
        text.parse::<i64>()
            .map(Number::from)
            .map_err(|_| DecodeError::IntegerOutOfRange)
    } else {
        text.parse::<u64>()
            .map(Number::from)
            .map_err(|_| DecodeError::IntegerOutOfRange)
    }
}

// Keep all raw members so an overwritten value is still checked against the profile.
struct Members<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Members<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MemberVisitor;

        impl<'de> Visitor<'de> for MemberVisitor {
            type Value = Members<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry()? {
                    members.push(member);
                }
                Ok(Members(members))
            }
        }

        deserializer.deserialize_map(MemberVisitor)
    }
}
