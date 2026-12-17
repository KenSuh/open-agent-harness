//! Read-only compatibility with CPython 3.14 json.loads on UTF-8 JSONL.
//! Bounds count the final LF and the outer object. Unlike the integer conversion
//! limit, these two storage limits describe unsupported input, not damaged JSON.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};

use serde::Deserialize;
use serde_json::value::RawValue;

use super::{Envelope, Error, JOURNAL_LIMIT};

const LINE_BYTES: usize = 4 * JOURNAL_LIMIT;
const READ_BYTES: u64 = (LINE_BYTES + 1) as u64;
const CONTAINERS: usize = 256;
const INTEGER_DIGITS: usize = 4_300;

type Fields<'a> = BTreeMap<Cow<'a, [u8]>, Field<'a>>;

pub(super) struct Expected<'a> {
    id: &'a [u8],
    fields: Fields<'a>,
}

impl<'a> Expected<'a> {
    pub(super) fn new(envelope: &'a Envelope<'_>) -> Result<Self, Error> {
        Ok(Self {
            id: envelope.transaction_id.as_bytes(),
            fields: decode(envelope.event.get()).map_err(|_| Error::Event)?,
        })
    }

    pub(super) fn require_utf8_text(&self) -> Result<(), Error> {
        // Lone surrogates can compare equal in history but cannot be encoded as UTF-8.
        object_has_utf8_text(&self.fields)
            .then_some(())
            .ok_or(Error::Event)
    }
}

pub(super) fn recorded(file: &File, expected: Option<&Expected<'_>>) -> Result<bool, Error> {
    let mut matched = false;
    let mut conflict = false;
    scan(file, |_, fields| {
        if let Some(expected) = expected
            && let Some(Field::Text(id)) = fields.get(b"transaction_id".as_slice())
            && id.as_ref() == expected.id
        {
            // read_jsonl decodes the entire history before testing for conflicts.
            conflict |= matched || fields != expected.fields;
            matched = true;
        }
    })?;
    if conflict {
        Err(Error::Conflict)
    } else {
        Ok(matched)
    }
}

#[allow(dead_code)]
pub(super) fn has_finish_transport(file: &File) -> Result<bool, Error> {
    let mut seen = false;
    scan(file, |_, fields| {
        seen |= is_finish_transport(&fields);
    })?;
    Ok(seen)
}

#[allow(dead_code)]
pub(super) fn finish_transport_lines(file: &File) -> Result<Vec<Vec<u8>>, Error> {
    let mut lines = Vec::new();
    scan(file, |row, fields| {
        if is_finish_transport(&fields) {
            lines.push(row.to_vec());
        }
    })?;
    Ok(lines)
}

fn is_finish_transport(fields: &Fields<'_>) -> bool {
    matches!(fields.get(b"event".as_slice()), Some(Field::Text(kind))
        if matches!(kind.as_ref(), b"design_transport_origin" | b"design_transport_observation"))
}

fn scan(file: &File, mut visit: impl FnMut(&[u8], Fields<'_>)) -> Result<(), Error> {
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut bounded = (&mut reader).take(READ_BYTES);
        if bounded.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if line.len() > LINE_BYTES {
            return Err(Error::HistoryLimit {
                unit: "bytes",
                limit: LINE_BYTES,
            });
        }
        let row = line.strip_suffix(b"\n").ok_or(Error::Event)?;
        visit(
            row,
            decode(std::str::from_utf8(row).map_err(|_| Error::Event)?)?,
        );
    }
    Ok(())
}

#[derive(PartialEq)]
enum Field<'a> {
    Null,
    Number(Number<'a>),
    Text(Cow<'a, [u8]>),
    Array(Vec<Field<'a>>),
    Object(Fields<'a>),
}

impl Field<'_> {
    fn has_utf8_text(&self) -> bool {
        match self {
            Self::Null | Self::Number(_) => true,
            Self::Text(text) => std::str::from_utf8(text).is_ok(),
            Self::Array(items) => items.iter().all(Self::has_utf8_text),
            Self::Object(fields) => object_has_utf8_text(fields),
        }
    }
}

fn object_has_utf8_text(fields: &Fields<'_>) -> bool {
    fields
        .iter()
        .all(|(key, value)| std::str::from_utf8(key).is_ok() && value.has_utf8_text())
}

enum Number<'a> {
    Integer(&'a str),
    Float(f64),
    Nan,
}

impl PartialEq for Number<'_> {
    fn eq(&self, other: &Self) -> bool {
        use Number::*;
        match (self, other) {
            (Integer(a), Integer(b)) => a == b,
            (Float(a), Float(b)) => a == b,
            (Float(n), Integer(i)) | (Integer(i), Float(n)) => {
                // Python never rounds the integer to compare it with a float.
                n.fract() == 0.0 && format!("{n:.0}") == *i
            }
            // json.loads reuses a single NaN object, so container equality sees identity.
            (Nan, Nan) => true,
            (Nan, _) | (_, Nan) => false,
        }
    }
}

fn number(text: &str) -> Result<Number<'_>, Error> {
    if !text.contains(['.', 'e', 'E']) {
        if text.trim_start_matches('-').len() > INTEGER_DIGITS {
            return Err(Error::Event);
        }
        return Ok(Number::Integer(if text == "-0" { "0" } else { text }));
    }
    let n = decimal(text)?;
    Ok(if n == 0.0 {
        Number::Integer("0")
    } else {
        Number::Float(n)
    })
}

fn decimal(text: &str) -> Result<f64, Error> {
    // Rust saturates very long exponents before adjusting for the decimal
    // point. Rebase long mantissas first so cancelling exponents stay exact.
    if let Some((mantissa, exponent)) = text.split_once(['e', 'E'])
        && mantissa.len() > 32 * 1024
    {
        let unsigned = mantissa.trim_start_matches('-');
        let point = unsigned.find('.').unwrap_or(unsigned.len());
        let digits = unsigned.replace('.', "");
        let significant = digits.trim_start_matches('0');
        if significant.is_empty() {
            return Ok(0.0);
        }
        let shift = i64::try_from(point).map_err(|_| Error::Event)?
            - i64::try_from(digits.len() - significant.len()).map_err(|_| Error::Event)?;
        let exponent = exponent
            .parse::<i64>()
            .unwrap_or(if exponent.starts_with('-') {
                i64::MIN
            } else {
                i64::MAX
            });
        let sign = if mantissa.starts_with('-') { "-" } else { "" };
        let adjusted = exponent.saturating_add(shift);
        return format!("{sign}0.{significant}e{adjusted}")
            .parse()
            .map_err(|_| Error::Event);
    }
    text.parse().map_err(|_| Error::Event)
}

fn decode(text: &str) -> Result<Fields<'_>, Error> {
    let mut input = Decoder(text);
    let Field::Object(fields) = input.value(0)? else {
        return Err(Error::Event);
    };
    input.space();
    if !input.0.is_empty() {
        return Err(Error::Event);
    }
    Ok(fields)
}

struct Decoder<'a>(&'a str);

impl<'a> Decoder<'a> {
    fn space(&mut self) {
        self.0 = self.0.trim_start_matches([' ', '\r', '\n', '\t']);
    }

    fn take(&mut self, token: &str) -> bool {
        self.space();
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn token<T: Deserialize<'a>>(&mut self) -> Result<T, Error> {
        let mut tokens = serde_json::Deserializer::from_str(self.0).into_iter::<T>();
        let value = tokens
            .next()
            .ok_or(Error::Event)?
            .map_err(|_| Error::Event)?;
        let (raw, rest) = self.0.split_at(tokens.byte_offset());
        if raw.bytes().any(|b| b < 0x20) {
            return Err(Error::Event);
        }
        self.0 = rest;
        Ok(value)
    }

    fn string(&mut self) -> Result<Cow<'a, [u8]>, Error> {
        // As in lease_document::json, deserialize_bytes retains escaped lone
        // surrogates as WTF-8. Its raw control bytes are checked in token().
        #[derive(Deserialize)]
        struct Text<'a>(#[serde(borrow)] Cow<'a, [u8]>);
        self.space();
        if !self.0.starts_with('"') {
            return Err(Error::Event);
        }
        Ok(self.token::<Text>()?.0)
    }

    fn value(&mut self, depth: usize) -> Result<Field<'a>, Error> {
        self.space();
        let first = *self.0.as_bytes().first().ok_or(Error::Event)?;
        if matches!(first, b'{' | b'[') && depth == CONTAINERS {
            return Err(Error::HistoryLimit {
                unit: "nested containers",
                limit: CONTAINERS,
            });
        }
        let n = match first {
            b'{' => return self.object(depth + 1),
            b'[' => return self.array(depth + 1),
            b'"' => return self.string().map(Field::Text),
            b'n' if self.take("null") => return Ok(Field::Null),
            b'f' if self.take("false") => Number::Integer("0"),
            b't' if self.take("true") => Number::Integer("1"),
            b'N' if self.take("NaN") => Number::Nan,
            b'I' if self.take("Infinity") => Number::Float(f64::INFINITY),
            b'-' if self.take("-Infinity") => Number::Float(f64::NEG_INFINITY),
            b'-' | b'0'..=b'9' => number(self.token::<&RawValue>()?.get())?,
            _ => return Err(Error::Event),
        };
        Ok(Field::Number(n))
    }

    fn object(&mut self, depth: usize) -> Result<Field<'a>, Error> {
        self.0 = &self.0[1..];
        let mut fields = Fields::new();
        if !self.take("}") {
            loop {
                let key = self.string()?;
                if !self.take(":") {
                    return Err(Error::Event);
                }
                fields.insert(key, self.value(depth)?);
                if self.take("}") {
                    break;
                }
                if !self.take(",") {
                    return Err(Error::Event);
                }
            }
        }
        Ok(Field::Object(fields))
    }

    fn array(&mut self, depth: usize) -> Result<Field<'a>, Error> {
        self.0 = &self.0[1..];
        let mut items = Vec::new();
        if !self.take("]") {
            loop {
                items.push(self.value(depth)?);
                if self.take("]") {
                    break;
                }
                if !self.take(",") {
                    return Err(Error::Event);
                }
            }
        }
        Ok(Field::Array(items))
    }
}
