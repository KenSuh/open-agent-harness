use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{self, Write};

use serde::Serialize;

use super::json;

pub(super) fn status_line(mut text: String, windows: bool) -> String {
    text.push('\n');
    if windows {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

pub(crate) fn push_text(output: &mut String, text: &[u8]) {
    push_decoded(output, text, String::push_str);
}

pub(crate) fn push_decoded(output: &mut String, text: &[u8], push: impl Fn(&mut String, &str)) {
    for part in decoded_parts(text) {
        match part {
            Decoded::Text(text) => push(output, text),
            Decoded::Surrogate(unit) => write!(output, "\\u{unit:04x}").unwrap(),
        }
    }
}

enum Decoded<'a> {
    Text(&'a str),
    Surrogate(u16),
}

fn decoded_parts(mut bytes: &[u8]) -> impl Iterator<Item = Decoded<'_>> {
    std::iter::from_fn(move || {
        if bytes.is_empty() {
            return None;
        }
        Some(match std::str::from_utf8(bytes) {
            Ok(text) => {
                bytes = &[];
                Decoded::Text(text)
            }
            Err(error) if error.valid_up_to() > 0 => {
                let (valid, rest) = bytes.split_at(error.valid_up_to());
                bytes = rest;
                Decoded::Text(std::str::from_utf8(valid).expect("valid UTF-8 prefix"))
            }
            Err(_) => {
                let [0xed, middle @ 0xa0..=0xbf, low @ 0x80..=0xbf, rest @ ..] = bytes else {
                    unreachable!("lease text is UTF-8 with escaped surrogates preserved");
                };
                bytes = rest;
                Decoded::Surrogate(0xd000 | (u16::from(middle & 0x3f) << 6) | u16::from(low & 0x3f))
            }
        })
    })
}

#[derive(Serialize)]
struct Status<T> {
    leases: Vec<T>,
}

#[derive(Debug)]
pub(crate) struct StatusJson(String);

impl StatusJson {
    pub(super) fn compact_size(&self) -> usize {
        json::tokens(&self.0)
            .map(
                |token| match Token::parse(token).expect("prevalidated status JSON token") {
                    Token::Raw("," | ":") => 2,
                    Token::String(text) => {
                        let mut bytes = Vec::new();
                        write_string(&mut bytes, &text).expect("write to vector");
                        bytes.len()
                    }
                    _ => token.len(),
                },
            )
            .sum()
    }

    pub(super) fn prepare(leases: Vec<impl Serialize>) -> Option<Self> {
        Self::from_value(&Status { leases })
    }

    pub(crate) fn from_value(value: &impl Serialize) -> Option<Self> {
        let projected = serde_json::to_string(value).ok()?;
        // RawValue bypasses serde's pretty printer. Check its tokens before any output so
        // the caller can decide whether to fall back without emitting a partial response.
        let supported = json::tokens(&projected).all(|token| Token::parse(token).is_some());
        supported.then_some(Self(projected))
    }

    pub(crate) fn write(&self, out: &mut impl Write, windows: bool) -> io::Result<()> {
        self.write_with_encoding(out, windows, true)
    }

    pub(crate) fn write_utf8(&self, out: &mut impl Write) -> io::Result<()> {
        self.write_with_encoding(out, false, false)
    }

    fn write_with_encoding(
        &self,
        out: &mut impl Write,
        windows: bool,
        ascii: bool,
    ) -> io::Result<()> {
        let newline: &[u8] = if windows { b"\r\n" } else { b"\n" };
        let mut depth = 0;
        let mut tokens = json::tokens(&self.0).peekable();
        while let Some(token) = tokens.next() {
            match Token::parse(token).expect("prevalidated status JSON token") {
                Token::Raw(open @ ("[" | "{")) => {
                    out.write_all(open.as_bytes())?;
                    let close = if open == "[" { "]" } else { "}" };
                    if tokens.next_if_eq(&close).is_some() {
                        out.write_all(close.as_bytes())?;
                    } else {
                        depth += 1;
                        indent(out, depth, newline)?;
                    }
                }
                Token::Raw(close @ ("]" | "}")) => {
                    depth -= 1;
                    indent(out, depth, newline)?;
                    out.write_all(close.as_bytes())?;
                }
                Token::Raw(",") => {
                    out.write_all(b",")?;
                    indent(out, depth, newline)?;
                }
                Token::Raw(":") => out.write_all(b": ")?,
                Token::Raw("-0") => out.write_all(b"0")?,
                Token::Raw(token) => out.write_all(token.as_bytes())?,
                Token::String(text) if !ascii => {
                    let text = std::str::from_utf8(&text).map_err(io::Error::other)?;
                    serde_json::to_writer(&mut *out, text)?;
                }
                Token::String(text) => write_string(out, &text)?,
                Token::Float(value) => write_float(out, value)?,
            }
        }
        out.write_all(newline)
    }
}

enum Token<'a> {
    Raw(&'a str),
    String(Cow<'a, [u8]>),
    Float(f64),
}

impl<'a> Token<'a> {
    fn parse(token: &'a str) -> Option<Self> {
        Some(match token.as_bytes().first() {
            Some(b'"') => Self::String(json::string(token)?),
            Some(b'-' | b'0'..=b'9') if token.contains(['.', 'e', 'E']) => {
                Self::Float(token.parse().ok()?)
            }
            _ => Self::Raw(token),
        })
    }
}

fn indent(out: &mut impl Write, depth: usize, newline: &[u8]) -> io::Result<()> {
    const SPACES: [u8; 1024] = [b' '; 1024];
    out.write_all(newline)?;
    let mut remaining = depth * 2;
    while remaining > 0 {
        let chunk = remaining.min(SPACES.len());
        out.write_all(&SPACES[..chunk])?;
        remaining -= chunk;
    }
    Ok(())
}

fn write_string(out: &mut impl Write, text: &[u8]) -> io::Result<()> {
    out.write_all(b"\"")?;
    for part in decoded_parts(text) {
        match part {
            Decoded::Text(text) => write_ascii(out, text)?,
            Decoded::Surrogate(unit) => write!(out, "\\u{unit:04x}")?,
        }
    }
    out.write_all(b"\"")
}

fn write_ascii(out: &mut impl Write, text: &str) -> io::Result<()> {
    let mut start = 0;
    for (index, ch) in text.char_indices() {
        if ch.is_ascii() && !ch.is_ascii_control() && !matches!(ch, '"' | '\\') {
            continue;
        }
        out.write_all(&text.as_bytes()[start..index])?;
        match ch {
            '"' => out.write_all(b"\\\"")?,
            '\\' => out.write_all(b"\\\\")?,
            '\x08' => out.write_all(b"\\b")?,
            '\x0c' => out.write_all(b"\\f")?,
            '\n' => out.write_all(b"\\n")?,
            '\r' => out.write_all(b"\\r")?,
            '\t' => out.write_all(b"\\t")?,
            _ => {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    write!(out, "\\u{unit:04x}")?;
                }
            }
        }
        start = index + ch.len_utf8();
    }
    out.write_all(&text.as_bytes()[start..])
}

pub(crate) fn write_float(out: &mut impl Write, value: f64) -> io::Result<()> {
    if value.is_infinite() {
        return out.write_all(if value.is_sign_negative() {
            b"-Infinity"
        } else {
            b"Infinity"
        });
    }
    // Use serde_json's shortest digits (ties to even). Its fixed range starts at
    // exponent -5, one lower than CPython's. Move the point without rounding.
    let shortest = serde_json::to_string(&value).expect("finite JSON number");
    if let Some((mantissa, exponent)) = shortest.split_once('e') {
        let exponent: i32 = exponent.parse().unwrap();
        write!(out, "{mantissa}e{exponent:+03}")
    } else if let Some(digits) = shortest.trim_start_matches('-').strip_prefix("0.0000") {
        if value.is_sign_negative() {
            out.write_all(b"-")?;
        }
        let (first, rest) = digits.split_at(1);
        out.write_all(first.as_bytes())?;
        if !rest.is_empty() {
            out.write_all(b".")?;
            out.write_all(rest.as_bytes())?;
        }
        out.write_all(b"e-05")
    } else {
        out.write_all(shortest.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::{StatusJson, status_line, write_float};
    use serde_json::value::RawValue;

    #[test]
    fn floats_use_cpython_shortest_digits() {
        let power = f64::from_bits(0x3e70_0000_0000_0000);
        let scientific_midpoint = f64::from_bits(0x3e60_0000_0000_0000);
        let midpoint = f64::from_bits(0x4310_0000_0000_0001);
        for (value, expected) in [
            (power, "5.960464477539063e-08"),
            (-power, "-5.960464477539063e-08"),
            (scientific_midpoint, "2.9802322387695312e-08"),
            (midpoint, "1125899906842624.2"),
            (-midpoint, "-1125899906842624.2"),
            (-0.0, "-0.0"),
            (1e-4, "0.0001"),
            (1.25e-5, "1.25e-05"),
            (-1e-5, "-1e-05"),
            (1e-6, "1e-06"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1e100, "1e+100"),
            (f64::from_bits(1), "5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ] {
            let mut actual = Vec::new();
            write_float(&mut actual, value).unwrap();
            assert_eq!(actual, expected.as_bytes(), "{:#018x}", value.to_bits());
        }
    }

    #[test]
    fn saved_values_are_rendered_in_order_on_both_platforms() {
        let raw = r#"{ "z" : ["\u0061\/\u007F", "🐈\uD800", "\\ud800", "\uDC80"],
            "a" : {"\uDFFF": [0.2500, -0, -0.0, 1e-5, 1.0e16, 1234567890123456789012345], "x": {}} }"#;
        let row: &RawValue = serde_json::from_str(raw).unwrap();
        let expected = r#"{
  "leases": [
    {
      "z": [
        "a/\u007f",
        "\ud83d\udc08\ud800",
        "\\ud800",
        "\udc80"
      ],
      "a": {
        "\udfff": [
          0.25,
          0,
          -0.0,
          1e-05,
          1e+16,
          1234567890123456789012345
        ],
        "x": {}
      }
    }
  ]
}
"#;
        let json = StatusJson::prepare(vec![row]).unwrap();
        let mut actual = Vec::new();
        json.write(&mut actual, false).unwrap();
        assert_eq!(actual, expected.as_bytes());
        actual.clear();
        json.write(&mut actual, true).unwrap();
        assert_eq!(actual, expected.replace('\n', "\r\n").as_bytes());
        actual.clear();
        StatusJson::prepare(Vec::<&RawValue>::new())
            .unwrap()
            .write(&mut actual, true)
            .unwrap();
        assert_eq!(actual, b"{\r\n  \"leases\": []\r\n}\r\n");
        assert_eq!(
            status_line("reason\nnext".into(), true),
            "reason\r\nnext\r\n"
        );
    }
}
