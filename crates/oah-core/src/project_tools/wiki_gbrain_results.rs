//! Resolve gbrain query rows against a supplied wiki manifest before reading notes.
//!
//! The caller supplies the active record's validated string digest and the current
//! validated repository-relative wiki directory. The digest is compared exactly.
//! Entry IDs, slugs and paths are Unicode scalar strings compared without
//! normalization. The path prefix check is lexical. Before opening anything, a
//! caller still needs safe path handling and verification of the mirror bytes
//! against the selected entry and object format. The caller also owns text fallback.
//!
//! The response is one complete UTF-8 JSON value. Python's banner recovery,
//! non-finite numbers, numbers beyond the decoder's range, lone surrogate
//! escapes and inputs beyond serde_json's nesting limit are outside this profile.
//! Duplicate object keys use the last value. Inside list and object diagnostics,
//! string representation uses the crate's Unicode 14 category data.

use std::{collections::HashMap, fmt};

use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, SeqAccess, Visitor},
};
use serde_json::{Value, value::RawValue};
use unicode_general_category::{GeneralCategory, get_general_category};

const MAX_DEGRADED: usize = 8;
const MAX_FLAG_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GbrainResultError {
    InvalidManifest,
    InvalidResponse,
}

impl GbrainResultError {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::InvalidManifest => "OAH_WIKI_INDEX_STATE",
            Self::InvalidResponse => "OAH_WIKI_INDEX_TOOL_FAILED",
        }
    }
}

pub(super) struct CheckedManifest<'manifest> {
    by_id: HashMap<&'manifest str, ManifestEntry<'manifest>>,
    object_format: Option<&'manifest str>,
}

struct ManifestEntry<'manifest> {
    path: &'manifest str,
    oid: Option<&'manifest str>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ResolvedRow<'manifest, 'response> {
    pub(super) row_index: usize,
    pub(super) id: &'manifest str,
    pub(super) path: &'manifest str,
    pub(super) oid: Option<&'manifest str>,
    pub(super) row_json: &'response str,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ResolvedResults<'manifest, 'response> {
    pub(super) rows: Vec<ResolvedRow<'manifest, 'response>>,
    pub(super) object_format: Option<&'manifest str>,
    pub(super) dropped: usize,
    pub(super) degraded: Vec<String>,
}

impl<'manifest> CheckedManifest<'manifest> {
    /// Check the record before obtaining or decoding the gbrain response.
    pub(super) fn check(
        manifest: &'manifest Value,
        active_digest: &str,
    ) -> Result<Self, GbrainResultError> {
        let entries = manifest
            .get("entries")
            .and_then(Value::as_array)
            .filter(|_| manifest.get("digest").and_then(Value::as_str) == Some(active_digest))
            .ok_or(GbrainResultError::InvalidManifest)?;
        let by_id = entries
            .iter()
            .filter_map(|entry| {
                let id = entry.get("id")?.as_str()?;
                let path = entry.get("path")?.as_str()?;
                let oid = entry.get("oid").and_then(Value::as_str);
                Some((id, ManifestEntry { path, oid }))
            })
            .collect();
        let object_format = manifest
            .get("source")
            .and_then(|source| source.get("object_format"))
            .and_then(Value::as_str);
        Ok(Self {
            by_id,
            object_format,
        })
    }

    pub(super) fn resolve<'response>(
        &self,
        stdout: &'response str,
        stderr: &str,
        wiki_dir: &str,
        is_excluded: impl Fn(&str) -> bool,
    ) -> Result<ResolvedResults<'manifest, 'response>, GbrainResultError> {
        let _: StrictJson = decode(stdout)?;
        let mut degraded = Vec::new();
        let rows: Vec<&RawValue> = match stdout.trim_ascii_start().as_bytes().first() {
            Some(b'[') => decode(stdout)?,
            Some(b'{') => {
                let raw_fields: HashMap<String, &RawValue> = decode(stdout)?;
                let rows = decode(
                    raw_fields
                        .get("results")
                        .ok_or(GbrainResultError::InvalidResponse)?
                        .get(),
                )?;
                if let Some(flags) = raw_fields
                    .get("degraded")
                    .filter(|v| v.get().starts_with('['))
                {
                    let flags: Vec<&RawValue> = decode(flags.get())?;
                    for flag in flags.into_iter().take(MAX_DEGRADED) {
                        let mut text = String::new();
                        write_flag(&mut text, flag, false)?;
                        degraded.push(text.chars().take(MAX_FLAG_CHARS).collect());
                    }
                }
                rows
            }
            _ => return Err(GbrainResultError::InvalidResponse),
        };
        degraded.extend(
            stderr_flags(stderr)
                .take(MAX_DEGRADED - degraded.len())
                .map(str::to_owned),
        );

        let prefix = format!("{wiki_dir}/");
        let mut resolved = Vec::new();
        for (row_index, row) in rows.iter().enumerate() {
            if !row.get().starts_with('{') {
                continue;
            }
            let fields: HashMap<String, &RawValue> = decode(row.get())?;
            let Some(slug) = fields.get("slug").filter(|v| v.get().starts_with('"')) else {
                continue;
            };
            let slug: String = decode(slug.get())?;
            let id = slug.rsplit_once('/').map_or(slug.as_str(), |(_, id)| id);
            let Some((id, entry)) = self.by_id.get_key_value(id) else {
                continue;
            };
            let path = entry.path;
            if path
                .strip_prefix(&prefix)
                .is_some_and(|relative| !is_excluded(relative))
            {
                resolved.push(ResolvedRow {
                    row_index,
                    id,
                    path,
                    oid: entry.oid,
                    row_json: row.get(),
                });
            }
        }

        Ok(ResolvedResults {
            dropped: rows.len() - resolved.len(),
            rows: resolved,
            object_format: self.object_format,
            degraded,
        })
    }
}

fn decode<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, GbrainResultError> {
    serde_json::from_str(text).map_err(|_| GbrainResultError::InvalidResponse)
}

// RawValue preserves the wire text but skips scalar and nesting checks.
struct StrictJson;

impl<'de> Deserialize<'de> for StrictJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Self)
    }
}

impl<'de> Visitor<'de> for StrictJson {
    type Value = Self;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self, S::Error> {
        while seq.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self, M::Error> {
        while map.next_entry::<String, Self>()?.is_some() {}
        Ok(self)
    }
}

fn stderr_flags(mut stderr: &str) -> impl Iterator<Item = &str> {
    const PREFIX: &str = "[gbrain degraded: ";
    std::iter::from_fn(move || {
        while let Some(start) = stderr.find(PREFIX) {
            let payload = &stderr[start + PREFIX.len()..];
            stderr = payload;
            if let Some((end, ']')) = payload
                .char_indices()
                .take(MAX_FLAG_CHARS + 1)
                .find(|(_, c)| matches!(c, ']' | '\n'))
                && end > 0
            {
                stderr = &payload[end + 1..];
                return Some(&payload[..end]);
            }
        }
        None
    })
}

fn write_flag(out: &mut String, raw: &RawValue, nested: bool) -> Result<(), GbrainResultError> {
    let raw = raw.get();
    match raw.as_bytes()[0] {
        b'"' => {
            let text: String = decode(raw)?;
            if nested {
                write_quoted(out, &text);
            } else {
                out.push_str(&text);
            }
        }
        b'[' => {
            let items: Vec<&RawValue> = decode(raw)?;
            out.push('[');
            for (index, item) in items.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_flag(out, item, true)?;
            }
            out.push(']');
        }
        b'{' => {
            let fields: OrderedFields<'_> = decode(raw)?;
            out.push('{');
            for (index, (key, value)) in fields.0.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_quoted(out, &key);
                out.push_str(": ");
                write_flag(out, value, true)?;
            }
            out.push('}');
        }
        b'n' => out.push_str("None"),
        b't' => out.push_str("True"),
        b'f' => out.push_str("False"),
        _ if raw.contains(['.', 'e', 'E']) => {
            let number = raw
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or(GbrainResultError::InvalidResponse)?;
            out.push_str(&python_float(number));
        }
        _ => out.push_str(if raw == "-0" { "0" } else { raw }),
    }
    Ok(())
}

struct OrderedFields<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for OrderedFields<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;

        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = OrderedFields<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut fields: Vec<(String, &RawValue)> = Vec::new();
                let mut positions = HashMap::new();
                while let Some((key, value)) = map.next_entry::<String, &RawValue>()? {
                    let index = *positions.entry(key.clone()).or_insert(fields.len());
                    if index == fields.len() {
                        fields.push((key, value));
                    } else {
                        fields[index].1 = value;
                    }
                }
                Ok(OrderedFields(fields))
            }
        }

        deserializer.deserialize_map(ObjectVisitor)
    }
}

fn write_quoted(out: &mut String, text: &str) {
    use GeneralCategory::*;

    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    out.push(quote);
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote || c == '\\' => {
                out.push('\\');
                out.push(c);
            }
            ' ' => out.push(c),
            c if matches!(
                get_general_category(c),
                Control
                    | Format
                    | Unassigned
                    | PrivateUse
                    | LineSeparator
                    | ParagraphSeparator
                    | SpaceSeparator
            ) =>
            {
                match u32::from(c) {
                    code @ 0..=0xff => out.push_str(&format!("\\x{code:02x}")),
                    code @ 0x100..=0xffff => out.push_str(&format!("\\u{code:04x}")),
                    code => out.push_str(&format!("\\U{code:08x}")),
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
}

fn python_float(number: f64) -> String {
    let shortest = format!("{number:e}");
    let (mantissa, exponent) = shortest.split_once('e').expect("finite float");
    let exponent: i32 = exponent.parse().expect("float exponent");
    let precision = mantissa.bytes().filter(u8::is_ascii_digit).count() - 1;

    // Use the shortest digit count with ties-to-even rounding at that precision.
    if (-4..16).contains(&exponent) {
        let places = (precision as i32 - exponent).max(1) as usize;
        format!("{number:.places$}")
    } else {
        let rounded = format!("{number:.precision$e}");
        let (mantissa, exponent) = rounded.split_once('e').expect("finite float");
        let exponent: i32 = exponent.parse().expect("float exponent");
        format!("{mantissa}e{exponent:+03}")
    }
}
