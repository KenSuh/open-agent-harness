use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;

use crate::intent::push_python_repr;
use crate::lease_document::status_render::push_decoded;

use super::{Lexer, ObjectKeys, string};

fn located(text: &str, at: usize, reason: &str) -> String {
    let before = &text[..at];
    let line = before.bytes().filter(|&byte| byte == b'\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap().chars().count() + 1;
    let index = before.chars().count();
    format!("{reason}: line {line} column {column} (char {index})")
}

pub(super) fn unreadable_string(text: &str) -> String {
    string_error(text).map_or_else(
        || "Invalid JSON string".into(),
        |(at, reason)| located(text, at, reason),
    )
}

fn string_error(text: &str) -> Option<(usize, &'static str)> {
    let bytes = text.as_bytes();
    let mut at = 1;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => return None,
            b'\\' => {
                let slash = at;
                at += 1;
                match bytes.get(at) {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {}
                    Some(b'u') => {
                        if !bytes
                            .get(at + 1..at + 5)
                            .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
                        {
                            return Some((at, r"Invalid \uXXXX escape"));
                        }
                        at += 4;
                    }
                    Some(_) => return Some((slash, r"Invalid \escape")),
                    None => break,
                }
            }
            0..=0x1f => return Some((at, "Invalid control character at")),
            _ => {}
        }
        at += 1;
    }
    Some((0, "Unterminated string starting at"))
}

fn duplicate_key(key: &[u8]) -> String {
    let quote = if key.contains(&b'\'') && !key.contains(&b'"') {
        '"'
    } else {
        '\''
    };
    let mut reason = format!("duplicate key {quote}");
    push_decoded(&mut reason, key, |out, text| {
        push_python_repr(out, text, quote)
    });
    reason.push(quote);
    reason
}

#[derive(Default)]
struct Object<'a> {
    keys: ObjectKeys<'a>,
    duplicate: Option<Cow<'a, [u8]>>,
}

enum Expect {
    Key,
    Value,
    Delimiter,
}

pub(crate) fn core_decode_reason(text: &str) -> Option<String> {
    decode_reason(text, false)
}

pub(crate) fn source_decode_reason(text: &str) -> Option<String> {
    if text.starts_with('\u{feff}') {
        return Some(located(
            text,
            0,
            "Unexpected UTF-8 BOM (decode using utf-8-sig)",
        ));
    }
    decode_reason(text, true)
}

fn decode_reason(text: &str, source: bool) -> Option<String> {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?").unwrap()
    });

    let mut lexer = Lexer::new(text);
    let mut closers = Vec::new();
    let mut objects = Vec::<Object<'_>>::new();
    let mut expect = Expect::Value;
    loop {
        lexer.skip_space();
        let at = lexer.position;
        let byte = lexer.peek();
        let reason = match expect {
            Expect::Key if byte != Some(b'"') => {
                "Expecting property name enclosed in double quotes"
            }
            Expect::Key => {
                let object = objects.last_mut().expect("keys are inside an object");
                let key = read_string(&mut lexer);
                let name = match key {
                    Ok(name) => name,
                    Err(reason) => return Some(reason),
                };
                if object.duplicate.is_none() && !object.keys.insert(name.clone()) {
                    object.duplicate = Some(name);
                }
                if !lexer.take(b':') {
                    return Some(located(text, lexer.position, "Expecting ':' delimiter"));
                }
                expect = Expect::Value;
                continue;
            }
            Expect::Value => {
                match byte {
                    Some(open @ (b'{' | b'[')) => {
                        lexer.position += 1;
                        let close = if open == b'{' { b'}' } else { b']' };
                        if !lexer.take(close) {
                            closers.push(close);
                            if open == b'{' {
                                objects.push(Object::default());
                                expect = Expect::Key;
                            }
                            continue;
                        }
                    }
                    Some(b'"') => {
                        if let Err(reason) = read_string(&mut lexer) {
                            return Some(reason);
                        }
                    }
                    _ => {
                        let tail = &text[at..];
                        if source
                            && let Some(literal) = ["NaN", "Infinity", "-Infinity"]
                                .into_iter()
                                .find(|lit| tail.starts_with(lit))
                        {
                            return Some(format!("{literal} is not a finite number"));
                        }
                        if let Some(literal) = ["true", "false", "null"]
                            .into_iter()
                            .find(|lit| tail.starts_with(lit))
                        {
                            lexer.position += literal.len();
                        } else if let Some(number) = NUMBER.find(tail) {
                            let value = number.as_str();
                            let digits = value.trim_start_matches('-').len();
                            if source {
                                if !value.contains(['.', 'e', 'E']) {
                                    if digits > 20 {
                                        return Some("an integer is too long".into());
                                    }
                                } else if value.parse::<f64>().is_ok_and(|num| !num.is_finite()) {
                                    return Some("a number is not finite".into());
                                }
                            } else if digits > 4300 && !value.contains(['.', 'e', 'E']) {
                                return Some(format!(
                                    "Exceeds the limit (4300 digits) for integer string conversion: value has {digits} digits; use sys.set_int_max_str_digits() to increase the limit"
                                ));
                            }
                            lexer.position += value.len();
                        } else {
                            return Some(located(text, at, "Expecting value"));
                        }
                    }
                }
                expect = Expect::Delimiter;
                continue;
            }
            Expect::Delimiter => {
                let Some(&close) = closers.last() else {
                    return byte.map(|_| located(text, at, "Extra data"));
                };
                let is_object = close == b'}';
                if lexer.take(close) {
                    closers.pop();
                    if is_object && let Some(key) = objects.pop().expect("object closed").duplicate
                    {
                        return Some(if source {
                            "a key appears twice".into()
                        } else {
                            duplicate_key(&key)
                        });
                    }
                    continue;
                }
                if lexer.take(b',') {
                    lexer.skip_space();
                    if lexer.peek() == Some(close) {
                        let kind = if is_object { "object" } else { "array" };
                        let reason = format!("Illegal trailing comma before end of {kind}");
                        return Some(located(text, at, &reason));
                    }
                    expect = if is_object {
                        Expect::Key
                    } else {
                        Expect::Value
                    };
                    continue;
                }
                "Expecting ',' delimiter"
            }
        };
        return Some(located(text, at, reason));
    }
}

fn read_string<'a>(lexer: &mut Lexer<'a>) -> Result<Cow<'a, [u8]>, String> {
    let start = lexer.position;
    lexer
        .string_end()
        .map_err(|_| located(lexer.text, start, "Unterminated string starting at"))?;
    let raw = &lexer.text[start..lexer.position];
    string(raw).ok_or_else(|| {
        string_error(raw).map_or_else(
            || "Invalid JSON string".into(),
            |(at, reason)| located(lexer.text, start + at, reason),
        )
    })
}
