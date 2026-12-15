use super::{CheckError, normalized_path, repr};
use num_bigint::{BigInt, ToBigInt};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

const ROOT: usize = 0;
const PREVIEW_LEN: usize = 200;
const MAX_INTEGER_DIGITS: usize = 4300;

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
    let mut selected = ROOT;
    if let Some(key) = key {
        for part in key.split('.') {
            selected = data.child(selected, part).ok_or_else(|| {
                CheckError::Failed(format!(
                    "json: key {key} is not present (stopped at {})",
                    repr(part)
                ))
            })?;
        }
    }
    if let Some(expected) = expected
        && !data.equal(selected, &expected)
    {
        let location = key.unwrap_or("the document");
        return Err(CheckError::Failed(format!(
            "json: {location} is {}, expected {}",
            data.preview(selected),
            expected.preview(ROOT),
        )));
    }
    let mut detail = path.display().to_string();
    if let Some(key) = key {
        detail.push(' ');
        detail.push_str(key);
    }
    Ok(detail)
}

fn read(path: &Path) -> Result<String, CheckError> {
    let display = path.display();
    let file = normalized_path(path);
    if !file.is_file() {
        return Err(CheckError::Failed(format!(
            "{display} does not exist or is not a file; fix the path in the CHECK line"
        )));
    }
    let bytes = fs::read(file)
        .map_err(|error| CheckError::Failed(format!("cannot read {display}: {error}")))?;
    String::from_utf8(bytes).map_err(|error| {
        let position = error.utf8_error();
        let reason = if position.error_len().is_none() {
            "unexpected end of data"
        } else if matches!(
            error.as_bytes().get(position.valid_up_to()),
            Some(0xc2..=0xf4)
        ) {
            "invalid continuation byte"
        } else {
            "invalid start byte"
        };
        CheckError::Failed(format!(
            "{display} is not UTF-8 text ({reason}); save it as UTF-8"
        ))
    })
}

// Containers refer to nodes by index so dropping a document takes constant call stack.
pub(in crate::cmd) struct Document {
    values: Vec<Value>,
}

#[derive(Clone, Copy)]
pub(in crate::cmd) struct Node<'a> {
    document: &'a Document,
    index: usize,
}

impl<'a> Node<'a> {
    pub(in crate::cmd) fn index(self) -> usize {
        self.index
    }

    fn value(self) -> &'a Value {
        &self.document.values[self.index]
    }

    pub(in crate::cmd) fn get(self, key: &str) -> Option<Self> {
        let Value::Object(fields) = self.value() else {
            return None;
        };
        let field = fields.get(&key.encode_utf16().collect::<Vec<_>>())?;
        Some(Self {
            index: field.node,
            ..self
        })
    }

    pub(in crate::cmd) fn members(self) -> Option<impl Iterator<Item = Self> + 'a> {
        let Value::Object(fields) = self.value() else {
            return None;
        };
        Some(fields.values().map(move |field| Self {
            index: field.node,
            ..self
        }))
    }

    pub(in crate::cmd) fn items(self) -> Option<impl Iterator<Item = Self> + 'a> {
        let Value::Array(items) = self.value() else {
            return None;
        };
        Some(items.iter().map(move |&index| Self { index, ..self }))
    }

    pub(in crate::cmd) fn is_string(self, expected: &str) -> bool {
        matches!(self.value(), Value::String(units) if units.iter().copied().eq(expected.encode_utf16()))
    }

    pub(in crate::cmd) fn string_units(self) -> Option<&'a [u16]> {
        match self.value() {
            Value::String(units) => Some(units),
            _ => None,
        }
    }

    pub(in crate::cmd) fn truthy(self) -> bool {
        match self.value() {
            Value::Null => false,
            Value::Bool(value) => *value,
            Value::Integer(value) => value.bits() != 0,
            Value::Float(value) => *value != 0.0,
            Value::String(value) => !value.is_empty(),
            Value::Array(value) => !value.is_empty(),
            Value::Object(value) => !value.is_empty(),
        }
    }

    pub(in crate::cmd) fn type_name(self) -> &'static str {
        match self.value() {
            Value::Null => "NoneType",
            Value::Bool(_) => "bool",
            Value::Integer(_) => "int",
            Value::Float(_) => "float",
            Value::String(_) => "str",
            Value::Array(_) => "list",
            Value::Object(_) => "dict",
        }
    }

    pub(in crate::cmd) fn python_text(self) -> Option<String> {
        if let Some(units) = self.string_units() {
            return String::from_utf16(units).ok();
        }
        let mut text = String::new();
        self.document.write_python_repr(self.index, 0, &mut text)?;
        Some(text)
    }
}

enum Value {
    Null,
    Bool(bool),
    Integer(BigInt),
    Float(f64),
    String(Vec<u16>),
    Array(Vec<usize>),
    Object(BTreeMap<Vec<u16>, Member>),
}

struct Member {
    position: usize,
    node: usize,
}

impl Value {
    fn is_container(&self) -> bool {
        matches!(self, Self::Array(_) | Self::Object(_))
    }
}

impl Document {
    pub(in crate::cmd) fn root(&self) -> Node<'_> {
        Node {
            document: self,
            index: ROOT,
        }
    }

    pub(in crate::cmd) fn same_value(&self, other: &Self) -> bool {
        self.equal(ROOT, other)
    }

    pub(in crate::cmd) fn append_entry(
        &mut self,
        path: &[&str],
        entry: &str,
    ) -> Result<(), String> {
        let member = Parser {
            input: entry,
            offset: 0,
        }
        .append_to(&mut self.values)?;
        let mut index = ROOT;
        for (offset, key) in path.iter().enumerate() {
            let key: Vec<_> = key.encode_utf16().collect();
            let child = self.values.len();
            let Value::Object(fields) = &mut self.values[index] else {
                return Err("expected a settings object".into());
            };
            let position = fields.len();
            index = fields
                .entry(key)
                .or_insert(Member {
                    position,
                    node: child,
                })
                .node;
            if index == child {
                let value = if offset + 1 == path.len() {
                    Value::Array(Vec::new())
                } else {
                    Value::Object(BTreeMap::new())
                };
                self.values.push(value);
            }
        }
        let Value::Array(entries) = &mut self.values[index] else {
            return Err("expected a settings array".into());
        };
        entries.push(member);
        Ok(())
    }

    pub(in crate::cmd) fn pretty_omitting(
        &self,
        omitted: &HashSet<usize>,
    ) -> Result<String, String> {
        let mut output = String::new();
        self.write_json(ROOT, Some(omitted), false, 0, &mut output)?;
        output.push('\n');
        Ok(output)
    }

    pub(in crate::cmd) fn compact(&self, ascii: bool) -> Result<String, String> {
        let mut output = String::new();
        self.write_json(ROOT, None, ascii, 0, &mut output)?;
        Ok(output)
    }

    fn write_json(
        &self,
        node: usize,
        omitted: Option<&HashSet<usize>>,
        ascii: bool,
        depth: usize,
        output: &mut String,
    ) -> Result<(), String> {
        if depth >= 1000 {
            return Err("settings are nested too deeply".into());
        }
        let (open, close, entries) = match &self.values[node] {
            Value::Object(fields) => {
                let mut fields = fields.iter().collect::<Vec<_>>();
                fields.sort_unstable_by_key(|(_, member)| member.position);
                (
                    '{',
                    '}',
                    fields
                        .into_iter()
                        .map(|(key, member)| (Some(key.as_slice()), member.node))
                        .collect::<Vec<_>>(),
                )
            }
            Value::Array(items) => ('[', ']', items.iter().map(|&item| (None, item)).collect()),
            scalar => {
                match scalar {
                    Value::Null => output.push_str("null"),
                    Value::Bool(flag) => write!(output, "{flag}").unwrap(),
                    Value::Integer(number) => write!(output, "{number}").unwrap(),
                    Value::Float(number) => write_float(*number, output),
                    Value::String(text) if ascii => write_string(text, output, usize::MAX),
                    Value::String(text) => write_unicode_string(text, output)?,
                    _ => unreachable!("containers have entries"),
                }
                return Ok(());
            }
        };
        output.push(open);
        let mut first = true;
        for (key, item) in entries
            .into_iter()
            .filter(|(_, item)| omitted.is_none_or(|omitted| !omitted.contains(item)))
        {
            if !first {
                output.push(',');
                if omitted.is_none() {
                    output.push(' ');
                }
            }
            first = false;
            if omitted.is_some() {
                output.push('\n');
                output.extend(std::iter::repeat_n(' ', 2 * (depth + 1)));
            }
            if let Some(key) = key {
                if ascii {
                    write_string(key, output, usize::MAX);
                } else {
                    write_unicode_string(key, output)?;
                }
                output.push_str(": ");
            }
            self.write_json(item, omitted, ascii, depth + 1, output)?;
        }
        if !first && omitted.is_some() {
            output.push('\n');
            output.extend(std::iter::repeat_n(' ', 2 * depth));
        }
        output.push(close);
        Ok(())
    }

    fn write_python_repr(&self, node: usize, depth: usize, text: &mut String) -> Option<()> {
        if depth >= 1000 {
            return None;
        }
        match &self.values[node] {
            Value::Null => text.push_str("None"),
            Value::Bool(value) => text.push_str(if *value { "True" } else { "False" }),
            Value::Integer(value) => write!(text, "{value}").unwrap(),
            Value::Float(value) if value.is_nan() => text.push_str("nan"),
            Value::Float(value) if value.is_infinite() => write!(text, "{value}").unwrap(),
            Value::Float(value) => write_float(*value, text),
            Value::String(units) => text.push_str(&repr(&String::from_utf16(units).ok()?)),
            Value::Array(items) => {
                text.push('[');
                for (position, &item) in items.iter().enumerate() {
                    if position > 0 {
                        text.push_str(", ");
                    }
                    self.write_python_repr(item, depth + 1, text)?;
                }
                text.push(']');
            }
            Value::Object(fields) => {
                let mut fields: Vec<_> = fields.iter().collect();
                fields.sort_unstable_by_key(|(_, member)| member.position);
                text.push('{');
                for (position, (name, member)) in fields.into_iter().enumerate() {
                    if position > 0 {
                        text.push_str(", ");
                    }
                    text.push_str(&repr(&String::from_utf16(name).ok()?));
                    text.push_str(": ");
                    self.write_python_repr(member.node, depth + 1, text)?;
                }
                text.push('}');
            }
        }
        Some(())
    }

    fn child(&self, node: usize, part: &str) -> Option<usize> {
        match &self.values[node] {
            Value::Object(_) => Node {
                document: self,
                index: node,
            }
            .get(part)
            .map(|value| value.index),
            Value::Array(items) if part == "0" => items.first().copied(),
            Value::Array(items)
                if part.starts_with(|c| ('1'..='9').contains(&c))
                    && part.bytes().all(|b| b.is_ascii_digit()) =>
            {
                items.get(part.parse::<usize>().ok()?).copied()
            }
            _ => None,
        }
    }

    fn equal(&self, root: usize, other: &Self) -> bool {
        let selected = &self.values[root];
        if std::mem::discriminant(selected) != std::mem::discriminant(&other.values[ROOT])
            || matches!(selected, Value::Float(n) if n.is_nan())
        {
            return false;
        }
        let mut pending = vec![(root, ROOT)];
        while let Some((a, b)) = pending.pop() {
            match (&self.values[a], &other.values[b]) {
                (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
                    pending.extend(a.iter().copied().zip(b.iter().copied()));
                }
                (Value::Object(a), Value::Object(b)) if a.len() == b.len() => {
                    for ((name_a, a), (name_b, b)) in a.iter().zip(b) {
                        if name_a != name_b {
                            return false;
                        }
                        pending.push((a.node, b.node));
                    }
                }
                (a, b) if Self::scalar_equal(a, b) => {}
                _ => return false,
            }
        }
        true
    }

    fn scalar_equal(a: &Value, b: &Value) -> bool {
        use Value::*;
        match (a, b) {
            (Null, Null) => true,
            (Bool(a), Bool(b)) => a == b,
            (String(a), String(b)) => a == b,
            (Integer(a), Integer(b)) => a == b,
            // CPython's decoder shares a single NaN object. Container equality checks identity.
            (Float(a), Float(b)) => a == b || (a.is_nan() && b.is_nan()),
            (Integer(integer), Float(float)) | (Float(float), Integer(integer)) => {
                float.fract() == 0.0 && float.to_bigint().as_ref() == Some(integer)
            }
            (Bool(flag), Integer(integer)) | (Integer(integer), Bool(flag)) => {
                *integer == BigInt::from(u8::from(*flag))
            }
            (Bool(flag), Float(float)) | (Float(float), Bool(flag)) => {
                *float == f64::from(u8::from(*flag))
            }
            _ => false,
        }
    }

    fn preview(&self, node: usize) -> String {
        let mut output = String::new();
        self.write_preview(node, &mut output);
        output.truncate(PREVIEW_LEN);
        output
    }

    fn write_preview(&self, node: usize, output: &mut String) {
        // Each nested call emits an opening delimiter before descending, within this ASCII budget.
        if output.len() >= PREVIEW_LEN {
            return;
        }
        match &self.values[node] {
            Value::Null => output.push_str("null"),
            Value::Bool(flag) => output.push_str(if *flag { "true" } else { "false" }),
            Value::Integer(number) => write!(output, "{number}").unwrap(),
            Value::Float(number) => write_float(*number, output),
            Value::String(text) => write_string(text, output, PREVIEW_LEN),
            Value::Array(items) => {
                output.push('[');
                for (i, &item) in items.iter().enumerate() {
                    if output.len() >= PREVIEW_LEN {
                        break;
                    }
                    if i != 0 {
                        output.push_str(", ");
                    }
                    self.write_preview(item, output);
                }
                output.push(']');
            }
            Value::Object(fields) => {
                output.push('{');
                let mut ordered = vec![None; fields.len().min(PREVIEW_LEN)];
                for (name, member) in fields {
                    if let Some(slot) = ordered.get_mut(member.position) {
                        *slot = Some((name, member.node));
                    }
                }
                for (i, (name, item)) in ordered.into_iter().flatten().enumerate() {
                    if output.len() >= PREVIEW_LEN {
                        break;
                    }
                    if i != 0 {
                        output.push_str(", ");
                    }
                    write_string(name, output, PREVIEW_LEN);
                    output.push_str(": ");
                    self.write_preview(item, output);
                }
                output.push('}');
            }
        }
    }
}

fn write_unicode_string(text: &[u16], output: &mut String) -> Result<(), String> {
    let decoded =
        String::from_utf16(text).map_err(|_| "settings contain an unpaired Unicode surrogate")?;
    output.push_str(&serde_json::to_string(&decoded).expect("UTF-8 string serializes"));
    Ok(())
}

fn write_string(text: &[u16], output: &mut String, budget: usize) {
    output.push('"');
    for &unit in text {
        if output.len() >= budget {
            break;
        }
        match unit {
            0x08 => output.push_str(r"\b"),
            0x09 => output.push_str(r"\t"),
            0x0a => output.push_str(r"\n"),
            0x0c => output.push_str(r"\f"),
            0x0d => output.push_str(r"\r"),
            0x22 => output.push_str(r#"\""#),
            0x5c => output.push_str(r"\\"),
            0x20..=0x7e => output.push(char::from(unit as u8)),
            _ => write!(output, r"\u{unit:04x}").unwrap(),
        }
    }
    output.push('"');
}

fn write_float(number: f64, output: &mut String) {
    if number.is_nan() {
        output.push_str("NaN");
    } else if number.is_infinite() {
        if number.is_sign_negative() {
            output.push('-');
        }
        output.push_str("Infinity");
    } else {
        let text = serde_json::to_string(&number).expect("finite float serializes");
        if let Some((mantissa, exponent)) = text.split_once('e') {
            let (sign, digits) = exponent
                .strip_prefix('-')
                .map_or(('+', exponent.trim_start_matches('+')), |digits| {
                    ('-', digits)
                });
            let pad = if digits.len() == 1 { "0" } else { "" };
            write!(output, "{mantissa}e{sign}{pad}{digits}").unwrap();
        } else if let Some(fraction) = text.trim_start_matches('-').strip_prefix("0.0000")
            && let Some((first, rest)) = fraction.trim_start_matches('0').split_at_checked(1)
        {
            let exponent = 4 + fraction.len() - rest.len();
            if number.is_sign_negative() {
                output.push('-');
            }
            output.push_str(first);
            if !rest.is_empty() {
                output.push('.');
                output.push_str(rest);
            }
            write!(output, "e-{exponent:02}").unwrap();
        } else {
            output.push_str(&text);
        }
    }
}

struct Parser<'a> {
    input: &'a str,
    offset: usize,
}

pub(in crate::cmd) fn parse(input: &str) -> Result<Document, String> {
    Parser { input, offset: 0 }.document()
}

impl Parser<'_> {
    fn document(self) -> Result<Document, String> {
        let mut values = Vec::new();
        self.append_to(&mut values)?;
        Ok(Document { values })
    }

    fn append_to(mut self, values: &mut Vec<Value>) -> Result<usize, String> {
        if self.input.starts_with('\u{feff}') {
            return Err(self.error(0, "Unexpected UTF-8 BOM (decode using utf-8-sig)"));
        }
        let root = self.value()?;
        let root_index = values.len();
        let mut open = Vec::new();
        if root.is_container() {
            open.push(root_index);
        }
        values.push(root);
        while let Some(&parent) = open.last() {
            let (end, has_entries) = match &values[parent] {
                Value::Array(items) => (b']', !items.is_empty()),
                Value::Object(fields) => (b'}', !fields.is_empty()),
                _ => unreachable!("only containers are on the stack"),
            };
            self.whitespace();
            if self.take(end) {
                open.pop();
                continue;
            }
            if has_entries {
                let comma = self.offset;
                if !self.take(b',') {
                    return Err(self.error(comma, "Expecting ',' delimiter"));
                }
                self.whitespace();
                if self.peek() == Some(end) {
                    let message = if end == b']' {
                        "Illegal trailing comma before end of array"
                    } else {
                        "Illegal trailing comma before end of object"
                    };
                    return Err(self.error(comma, message));
                }
            }
            let node = values.len();
            match &mut values[parent] {
                Value::Array(items) => items.push(node),
                Value::Object(fields) => {
                    if self.peek() != Some(b'"') {
                        return Err(self.error(
                            self.offset,
                            "Expecting property name enclosed in double quotes",
                        ));
                    }
                    let name = self.string()?;
                    self.whitespace();
                    if !self.take(b':') {
                        return Err(self.error(self.offset, "Expecting ':' delimiter"));
                    }
                    let position = fields.len();
                    fields.entry(name).or_insert(Member { position, node }).node = node;
                }
                _ => unreachable!("only containers are on the stack"),
            }
            let value = self.value()?;
            if value.is_container() {
                open.push(node);
            }
            values.push(value);
        }
        self.whitespace();
        if self.offset != self.input.len() {
            return Err(self.error(self.offset, "Extra data"));
        }
        Ok(root_index)
    }

    fn value(&mut self) -> Result<Value, String> {
        self.whitespace();
        match self.peek() {
            Some(b'n') if self.literal("null") => Ok(Value::Null),
            Some(b't') if self.literal("true") => Ok(Value::Bool(true)),
            Some(b'f') if self.literal("false") => Ok(Value::Bool(false)),
            Some(b'N') if self.literal("NaN") => Ok(Value::Float(f64::NAN)),
            Some(b'I') if self.literal("Infinity") => Ok(Value::Float(f64::INFINITY)),
            Some(b'-') if self.literal("-Infinity") => Ok(Value::Float(f64::NEG_INFINITY)),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b'"') => self.string().map(Value::String),
            Some(b'[') => {
                self.offset += 1;
                Ok(Value::Array(Vec::new()))
            }
            Some(b'{') => {
                self.offset += 1;
                Ok(Value::Object(BTreeMap::new()))
            }
            _ => Err(self.error(self.offset, "Expecting value")),
        }
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.offset;
        self.take(b'-');
        if !self.take(b'0') && !self.digits() {
            return Err(self.error(start, "Expecting value"));
        }
        let integer_end = self.offset;
        if self.take(b'.') && !self.digits() {
            self.offset = integer_end;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let exponent = self.offset;
            self.offset += 1;
            if !self.take(b'-') {
                self.take(b'+');
            }
            if !self.digits() {
                self.offset = exponent;
            }
        }
        let text = &self.input[start..self.offset];
        if self.offset != integer_end {
            return text
                .parse()
                .map(Value::Float)
                .map_err(|_| "unrepresentable floating-point number".into());
        }
        let digits = text.trim_start_matches('-').len();
        if digits > MAX_INTEGER_DIGITS {
            return Err(format!(
                "Exceeds the limit ({MAX_INTEGER_DIGITS} digits) for integer string conversion: \
                 value has {digits} digits; use sys.set_int_max_str_digits() to increase the limit"
            ));
        }
        text.parse()
            .map(Value::Integer)
            .map_err(|_| "unrepresentable integer".into())
    }

    fn string(&mut self) -> Result<Vec<u16>, String> {
        let start = self.offset;
        self.offset += 1;
        // UTF-16 units preserve lone surrogates and make escaped pairs match literal characters.
        let mut text = Vec::new();
        loop {
            let plain = self.offset;
            while matches!(self.peek(), Some(b) if b >= 0x20 && b != b'"' && b != b'\\') {
                self.offset += 1;
            }
            text.extend(self.input[plain..self.offset].encode_utf16());
            match self.peek() {
                Some(b'"') => {
                    self.offset += 1;
                    return Ok(text);
                }
                Some(b'\\') => {
                    let slash = self.offset;
                    self.offset += 1;
                    let unit = match self.peek() {
                        Some(b'u') => {
                            let hex = self.input.get(self.offset + 1..self.offset + 5);
                            let Some(unit) = hex
                                .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
                                .and_then(|hex| u16::from_str_radix(hex, 16).ok())
                            else {
                                return Err(self.error(self.offset, r"Invalid \uXXXX escape"));
                            };
                            self.offset += 4;
                            unit
                        }
                        Some(b @ (b'"' | b'\\' | b'/')) => u16::from(b),
                        Some(b'b') => 0x08,
                        Some(b'f') => 0x0c,
                        Some(b'n') => 0x0a,
                        Some(b'r') => 0x0d,
                        Some(b't') => 0x09,
                        None => return Err(self.error(start, "Unterminated string starting at")),
                        _ => return Err(self.error(slash, r"Invalid \escape")),
                    };
                    self.offset += 1;
                    text.push(unit);
                }
                Some(_) => return Err(self.error(self.offset, "Invalid control character at")),
                None => return Err(self.error(start, "Unterminated string starting at")),
            }
        }
    }

    fn whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.offset += 1;
        }
    }

    fn digits(&mut self) -> bool {
        let start = self.offset;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.offset += 1;
        }
        self.offset != start
    }

    fn literal(&mut self, text: &str) -> bool {
        if self.input[self.offset..].starts_with(text) {
            self.offset += text.len();
            true
        } else {
            false
        }
    }

    fn peek(&self) -> Option<u8> {
        self.input.as_bytes().get(self.offset).copied()
    }

    fn take(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.offset += 1;
            true
        } else {
            false
        }
    }

    fn error(&self, offset: usize, message: &str) -> String {
        let before = &self.input[..offset];
        let line = before.bytes().filter(|&b| b == b'\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        let pos = before.chars().count();
        format!("{message}: line {line} column {column} (char {pos})")
    }
}
