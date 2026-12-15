use super::{DesignError, check_size};
use crate::fsx::Fingerprint;
use num_bigint::BigUint;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::value::RawValue;
use std::borrow::{Borrow, Cow};
use std::collections::BTreeMap;
use unicode_general_category::{GeneralCategory, get_general_category};

pub(crate) const MAX_DIGITS: usize = 4300;
const MAX_DEPTH: usize = 32_768;
const MAX_SEPARATORS: usize = 131_072;

pub(crate) fn decimal<S: Serializer>(n: &BigUint, serializer: S) -> Result<S::Ok, S::Error> {
    let raw = RawValue::from_string(n.to_string()).map_err(serde::ser::Error::custom)?;
    raw.serialize(serializer)
}

pub(super) fn digest(path: &str, value: &impl Serialize) -> Result<String, DesignError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|error| DesignError::corrupt(path, format!("cannot encode record ({error})")))?;
    Ok(format!("sha256:{}", Fingerprint::of(&bytes).to_hex()))
}

pub(crate) fn valid_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .and_then(Fingerprint::from_hex)
        .is_some()
}

pub(crate) fn valid_uid(uid: &str) -> bool {
    uid.len() == 32 && uid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn valid_event(event: &str) -> bool {
    event.len() <= 64
        && event
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && event
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(super) fn words(id: &str, limit: usize) -> bool {
    id.len() <= limit
        && id.split('-').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

pub(super) fn valid_id(id: &str, limit: usize) -> bool {
    words(id, limit)
        && !matches!(
            id.as_bytes(),
            b"con"
                | b"prn"
                | b"aux"
                | b"nul"
                | [b'c', b'o', b'm', b'1'..=b'9']
                | [b'l', b'p', b't', b'1'..=b'9']
        )
}

pub(super) fn quoted(text: &str) -> String {
    use GeneralCategory::*;
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut result = String::with_capacity(text.len() + 2);
    result.push(quote);
    for ch in text.chars() {
        match ch {
            '\n' => result.push_str("\\n"),
            '\t' => result.push_str("\\t"),
            '\r' => result.push_str("\\r"),
            c if c == quote || c == '\\' => {
                result.push('\\');
                result.push(c);
            }
            ' ' => result.push(' '),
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
                let n = u32::from(c);
                match n {
                    0..=0xff => result.push_str(&format!("\\x{n:02x}")),
                    0x100..=0xffff => result.push_str(&format!("\\u{n:04x}")),
                    _ => result.push_str(&format!("\\U{n:08x}")),
                }
            }
            c => result.push(c),
        }
    }
    result.push(quote);
    result
}

pub(crate) fn valid_branch(value: &str) -> bool {
    value.starts_with("refs/heads/")
        && !value.bytes().any(|b| {
            matches!(
                b,
                0..=0x20 | 0x7f | b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\'
            )
        })
        && !value.contains("..")
        && !value.contains("@{")
        && !value.ends_with('.')
        && value
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

pub(super) fn one_line(value: &str) -> bool {
    !value.trim().is_empty() && !value.bytes().any(|b| b.is_ascii_control())
}

fn timestamp(value: &str) -> bool {
    let [a, b, c, d, b'-', e, f, b'-', g, h, b'T', rest @ ..] = value.as_bytes() else {
        return false;
    };
    [a, b, c, d, e, f, g, h].into_iter().all(u8::is_ascii_digit)
        && !rest.is_empty()
        && rest
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b':' | b'.' | b'+' | b'-'))
}

fn invalid_json(path: &str, detail: impl std::fmt::Display) -> DesignError {
    DesignError::corrupt(path, format!("is not UTF-8 JSON ({detail})"))
}

// Python accepts these three non-JSON floats. No record field can use one,
// so a same-width non-integer zero preserves type rejection and byte offsets.
fn nonfinite(data: &[u8], start: usize) -> Option<&'static str> {
    if start > 0
        && !matches!(
            data[start - 1],
            b'[' | b',' | b':' | b' ' | b'\n' | b'\r' | b'\t'
        )
    {
        return None;
    }
    let tail = &data[start..];
    let replacement = if tail.starts_with(b"NaN") {
        "0.0"
    } else if tail.starts_with(b"Infinity") {
        "0.000000"
    } else if tail.starts_with(b"-Infinity") {
        "-0.000000"
    } else {
        return None;
    };
    match tail.get(replacement.len()) {
        None | Some(b']' | b'}' | b',' | b' ' | b'\n' | b'\r' | b'\t') => Some(replacement),
        _ => None,
    }
}

pub(super) fn record_text<'a>(data: &'a [u8], path: &str) -> Result<Cow<'a, str>, DesignError> {
    check_size(path, data.len())?;
    let mut text = Cow::Borrowed(
        std::str::from_utf8(data)
            .map_err(|error| invalid_json(path, crate::error::python_utf8_error(data, error)))?,
    );
    let mut depth = 0usize;
    let mut separators = 0;
    let mut quoted = false;
    let mut i = 0;
    while let Some(&byte) = data.get(i) {
        i += 1;
        match byte {
            b'"' => quoted = !quoted,
            b'\\' if quoted => i += 1,
            _ if quoted => {}
            b'N' | b'I' | b'-' => {
                let start = i - 1;
                if let Some(replacement) = nonfinite(data, start) {
                    i = start + replacement.len();
                    text.to_mut().replace_range(start..i, replacement);
                }
            }
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(invalid_json(path, "maximum nesting depth exceeded"));
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            b',' => {
                separators += 1;
                if separators > MAX_SEPARATORS {
                    return Err(DesignError::limit(path, "too many JSON entries"));
                }
            }
            b'0'..=b'9' => {
                let start = i - 1;
                let mut integer = true;
                while let Some(&next) = data.get(i) {
                    match next {
                        b'0'..=b'9' => {}
                        b'.' | b'e' | b'E' | b'+' | b'-' => integer = false,
                        _ => break,
                    }
                    i += 1;
                }
                if integer && i - start > MAX_DIGITS {
                    return Err(invalid_json(path, "integer exceeds the 4300-digit limit"));
                }
            }
            _ => {}
        }
    }
    Ok(text)
}

fn version_one(raw: &str) -> bool {
    if matches!(raw, "1" | "true") {
        return true;
    }
    if !raw.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return false;
    }

    // RawValue has checked the number syntax. An exponent outside i64 cannot
    // cancel a significand bounded by the record size.
    let (significand, exponent) = raw.split_once(['e', 'E']).unwrap_or((raw, "0"));
    let Ok(exponent) = exponent.parse::<i64>() else {
        return false;
    };
    let (whole, fraction) = significand.split_once('.').unwrap_or((significand, ""));
    let whole = whole.trim_start_matches('0');
    let (point, fraction) = if whole.is_empty() {
        let significant = fraction.trim_start_matches('0');
        (
            significant.len() as i64 - fraction.len() as i64,
            significant,
        )
    } else {
        (whole.len() as i64, fraction)
    };
    let fraction = fraction.trim_end_matches('0');
    let whole = if fraction.is_empty() {
        whole.trim_end_matches('0')
    } else {
        whole
    };
    if whole.is_empty() && fraction.is_empty() {
        return false;
    }

    // Both midpoints, 1 - 2^-54 and 1 + 2^-53, round to 1 under ties-to-even.
    // Compare significant digits lexically once the decimal point is aligned.
    let digits = whole.bytes().chain(fraction.bytes());
    match point.checked_add(exponent) {
        Some(0) => digits.ge("999999999999999944488848768742172978818416595458984375".bytes()),
        Some(1) => digits.le("100000000000000011102230246251565404236316680908203125".bytes()),
        _ => false,
    }
}

#[derive(Deserialize, Eq, Ord, PartialEq, PartialOrd)]
struct FieldName<'a>(#[serde(borrow)] Cow<'a, [u8]>);

impl Borrow<[u8]> for FieldName<'_> {
    fn borrow(&self) -> &[u8] {
        &self.0
    }
}

pub(super) struct Fields<'a> {
    path: &'a str,
    members: BTreeMap<FieldName<'a>, &'a RawValue>,
}

impl<'a> Fields<'a> {
    pub fn record(text: &'a str, path: &'a str, kind: &str) -> Result<Self, DesignError> {
        let wrong_record = || format!("not a version-1 {kind} record");
        let fields = Self::parse(text, path, wrong_record)?;
        if !fields.version_one() || fields.get::<String>("kind").as_deref() != Some(kind) {
            return Err(fields.error(wrong_record()));
        }
        Ok(fields)
    }

    pub(super) fn parse(
        text: &'a str,
        path: &'a str,
        wrong_record: impl FnOnce() -> String,
    ) -> Result<Self, DesignError> {
        let raw: &RawValue = serde_json::from_str(text).map_err(|error| {
            let reason = if text.starts_with('\u{feff}') {
                crate::lease_document::source_decode_reason(text)
            } else {
                crate::lease_document::core_decode_reason(text)
            };
            invalid_json(path, reason.unwrap_or_else(|| error.to_string()))
        })?;
        if !raw.get().starts_with('{') {
            return Err(DesignError::corrupt(path, wrong_record()));
        }
        let members = serde_json::from_str(raw.get()).map_err(|error| invalid_json(path, error))?;
        Ok(Self { path, members })
    }

    pub(super) fn version_one(&self) -> bool {
        self.raw("version").is_some_and(version_one)
    }

    pub(super) fn raw(&self, key: &str) -> Option<&'a str> {
        self.members.get(key.as_bytes()).map(|v| v.get())
    }

    pub(super) fn get<T: Deserialize<'a>>(&self, key: &str) -> Option<T> {
        serde_json::from_str(self.raw(key)?).ok()
    }

    pub fn required<T: Deserialize<'a>>(&self, key: &str) -> Result<T, DesignError> {
        self.get(key)
            .ok_or_else(|| self.error(format!("{key} is missing or malformed")))
    }

    // A JSON string containing a lone surrogate fails at its semantic check.
    pub fn string(&self, key: &str) -> Result<Option<String>, DesignError> {
        let raw = self
            .raw(key)
            .filter(|v| v.starts_with('"'))
            .ok_or_else(|| self.error(format!("{key} is missing or malformed")))?;
        Ok(serde_json::from_str(raw).ok())
    }

    pub fn object(&self, key: &str) -> Result<Self, DesignError> {
        Ok(Self {
            path: self.path,
            members: self.required(key)?,
        })
    }

    pub fn optional(&self, key: &str) -> Result<Option<Self>, DesignError> {
        match self.raw(key) {
            None | Some("null") => Ok(None),
            _ => self
                .object(key)
                .map(Some)
                .map_err(|_| self.error(format!("{key} is malformed"))),
        }
    }

    pub fn error(&self, problem: impl Into<String>) -> DesignError {
        DesignError::corrupt(self.path, problem)
    }

    pub fn id(&self, key: &str) -> Result<String, DesignError> {
        self.get::<String>(key)
            .filter(|id| valid_id(id, 40))
            .ok_or_else(|| self.error(format!("{key} is not a valid ID")))
    }

    pub fn number(&self, key: &str) -> Result<BigUint, DesignError> {
        self.raw(key)
            .filter(|s| !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| self.error(format!("{key} is not a whole number from 1")))
    }

    pub fn digest(&self, key: &str) -> Result<String, DesignError> {
        self.get::<String>(key)
            .filter(|s| valid_digest(s))
            .ok_or_else(|| self.error(format!("{key} is not a sha256 digest")))
    }

    pub fn text(&self, key: &str) -> Result<String, DesignError> {
        self.get::<String>(key)
            .filter(|s| one_line(s) && s.chars().count() <= 200)
            .ok_or_else(|| self.error(format!("{key} is not a one-line text")))
    }

    pub fn when(&self, key: &str) -> Result<String, DesignError> {
        self.get::<String>(key)
            .filter(|s| timestamp(s))
            .ok_or_else(|| self.error(format!("{key} is not a UTC time")))
    }
}
