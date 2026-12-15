use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

use serde::Deserializer;
use serde::de::Visitor;
use serde_json::value::RawValue;
use unicode_general_category::{GeneralCategory, get_general_category};

mod diagnostic;
pub(crate) use diagnostic::{core_decode_reason, source_decode_reason};

#[derive(Clone, Copy, Debug)]
pub(super) enum Unreadable {
    Expected(&'static str),
    UnexpectedCharacter(usize),
    KeyEncoding { start: usize, end: usize },
}

impl Unreadable {
    pub(super) fn reason(self, text: &str, offset: usize) -> String {
        match self {
            Self::Expected(reason) => reason.into(),
            Self::UnexpectedCharacter(index) => {
                let index = text[..offset + index].chars().count();
                format!("an unexpected character at offset {index}")
            }
            Self::KeyEncoding { start, end } => {
                let key = &text[offset + start..offset + end];
                format!("an unreadable key ({})", diagnostic::unreadable_string(key))
            }
        }
    }
}

pub(super) struct ValueSpan {
    pub span: Range<usize>,
    pub depth: usize,
    pub digits: usize,
}

pub(super) struct Member<'a> {
    pub name: Cow<'a, [u8]>,
    pub key_start: usize,
    pub value: ValueSpan,
}

pub(super) struct Object<'a> {
    pub text: &'a str,
    pub members: Vec<Member<'a>>,
}

impl<'a> Object<'a> {
    pub fn get(&self, key: &str) -> Option<&'a str> {
        let member = self
            .members
            .iter()
            .find(|member| member.name == key.as_bytes())?;
        Some(&self.text[member.value.span.clone()])
    }

    pub fn string(&self, key: &str) -> Option<Cow<'a, [u8]>> {
        string(self.get(key)?)
    }

    pub fn has_only(&self, keys: &[&str]) -> bool {
        self.members
            .iter()
            .all(|member| keys.iter().any(|key| member.name == key.as_bytes()))
    }

    pub fn has_exactly(&self, keys: &[&str]) -> bool {
        self.members.len() == keys.len() && self.has_only(keys)
    }
}

pub(super) fn object(text: &str) -> Result<Object<'_>, Unreadable> {
    let mut lexer = Lexer::new(text);
    let members = lexer.object()?;
    lexer.finish()?;
    Ok(Object { text, members })
}

type Wtf8Member<'a> = (Cow<'a, [u8]>, &'a str);

pub(crate) fn ordered_wtf8_members(text: &str) -> Option<Vec<Wtf8Member<'_>>> {
    Some(
        object(text)
            .ok()?
            .members
            .into_iter()
            .map(|member| (member.name, &text[member.value.span]))
            .collect(),
    )
}

pub(crate) fn sort_object_keys(text: &str) -> String {
    fn write_sorted(text: &str, out: &mut String) {
        match text.as_bytes()[0] {
            b'{' => {
                let mut fields = object(text).expect("validated object").members;
                fields.sort_by(|a, b| a.name.cmp(&b.name));
                out.push('{');
                let mut fields = fields.into_iter().peekable();
                let mut first = true;
                while let Some(field) = fields.next() {
                    if fields.peek().is_some_and(|next| next.name == field.name) {
                        continue;
                    }
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    let key = tokens(&text[field.key_start..])
                        .next()
                        .expect("validated key");
                    out.push_str(key);
                    out.push(':');
                    write_sorted(&text[field.value.span], out);
                }
                out.push('}');
            }
            b'[' => {
                out.push('[');
                for (index, span) in array(text).expect("validated array").enumerate() {
                    if index != 0 {
                        out.push(',');
                    }
                    write_sorted(&text[span.expect("validated member")], out);
                }
                out.push(']');
            }
            _ => out.push_str(text),
        }
    }
    let mut sorted = String::with_capacity(text.len());
    write_sorted(text, &mut sorted);
    sorted.push('\n');
    sorted
}

struct Lexer<'a> {
    text: &'a str,
    position: usize,
    brackets: Vec<u8>,
}

impl<'a> Lexer<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            position: 0,
            brackets: Vec::new(),
        }
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.position += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.position).copied()
    }

    fn take(&mut self, byte: u8) -> bool {
        self.skip_space();
        if self.peek() == Some(byte) {
            self.position += 1;
            return true;
        }
        false
    }

    fn expect(&mut self, byte: u8, reason: &'static str) -> Result<(), Unreadable> {
        self.take(byte)
            .then_some(())
            .ok_or(Unreadable::Expected(reason))
    }

    fn finish(&mut self) -> Result<(), Unreadable> {
        self.skip_space();
        self.peek()
            .is_none()
            .then_some(())
            .ok_or(Unreadable::Expected("text after the document"))
    }

    fn string_end(&mut self) -> Result<(), Unreadable> {
        self.position += 1;
        while let Some(byte) = self.peek() {
            self.position += 1;
            match byte {
                b'"' => return Ok(()),
                b'\\' => self.position += 1,
                0..=0x1f => {
                    return Err(Unreadable::Expected("a control character inside a string"));
                }
                _ => {}
            }
        }
        Err(Unreadable::Expected("an unterminated string"))
    }

    fn digit_width(&self) -> Option<usize> {
        match self.peek()? {
            b'0'..=b'9' => Some(1),
            0..=127 => None,
            _ => {
                let ch = self.text[self.position..].chars().next()?;
                is_non_ascii_digit(ch).then_some(ch.len_utf8())
            }
        }
    }

    fn number_end(&mut self) -> usize {
        let mut digits = 0;
        if self.peek() == Some(b'-') {
            self.position += 1;
        }
        while let Some(byte) = self.peek() {
            if let Some(width) = self.digit_width() {
                digits += 1;
                self.position += width;
            } else if matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E') {
                self.position += 1;
            } else {
                break;
            }
        }
        digits
    }

    fn value(&mut self) -> Result<ValueSpan, Unreadable> {
        self.skip_space();
        let start = self.position;
        let mut depth = 0;
        let mut digits = 0;
        loop {
            match self
                .peek()
                .ok_or(Unreadable::Expected("the document ends inside a value"))?
            {
                b'"' => self.string_end()?,
                open @ (b'{' | b'[') => {
                    self.brackets.push(if open == b'{' { b'}' } else { b']' });
                    depth = depth.max(self.brackets.len());
                    self.position += 1;
                }
                close @ (b'}' | b']') => {
                    if self.brackets.pop() != Some(close) {
                        return Err(Unreadable::Expected("unbalanced brackets"));
                    }
                    self.position += 1;
                }
                b',' | b':' | b' ' | b'\t' | b'\r' | b'\n' if !self.brackets.is_empty() => {
                    self.position += 1;
                }
                b't' if self.text[self.position..].starts_with("true") => self.position += 4,
                b'n' if self.text[self.position..].starts_with("null") => self.position += 4,
                b'f' if self.text[self.position..].starts_with("false") => self.position += 5,
                byte if byte == b'-' || self.digit_width().is_some() => {
                    digits = digits.max(self.number_end());
                }
                _ => return Err(Unreadable::UnexpectedCharacter(self.position)),
            }
            if self.brackets.is_empty() {
                return Ok(ValueSpan {
                    span: start..self.position,
                    depth,
                    digits,
                });
            }
        }
    }

    fn object(&mut self) -> Result<Vec<Member<'a>>, Unreadable> {
        self.expect(b'{', "an object was expected")?;
        let mut members = Vec::new();
        if self.take(b'}') {
            return Ok(members);
        }
        loop {
            let key_start = self.position;
            if self.peek() != Some(b'"') {
                return Err(Unreadable::Expected("an object key was expected"));
            }
            self.string_end()?;
            let name =
                string(&self.text[key_start..self.position]).ok_or(Unreadable::KeyEncoding {
                    start: key_start,
                    end: self.position,
                })?;
            self.expect(b':', "a ':' was expected")?;
            let value = self.value()?;
            members.push(Member {
                name,
                key_start,
                value,
            });
            if self.take(b'}') {
                return Ok(members);
            }
            self.expect(b',', "',' or '}' was expected")?;
            self.skip_space();
        }
    }
}

pub(super) fn array(
    text: &str,
) -> Result<impl Iterator<Item = Result<Range<usize>, Unreadable>> + '_, Unreadable> {
    let mut lexer = Lexer::new(text);
    lexer.expect(b'[', "an array was expected")?;
    let mut next = if lexer.take(b']') {
        lexer.finish()?;
        None
    } else {
        Some(lexer)
    };
    Ok(std::iter::from_fn(move || {
        let mut lexer = next.take()?;
        let result = lexer.value().and_then(|value| {
            if lexer.take(b']') {
                lexer.finish()?;
            } else {
                lexer.expect(b',', "',' or ']' was expected")?;
                next = Some(lexer);
            }
            Ok(value.span)
        });
        Some(result)
    }))
}

pub(crate) fn tokens(text: &str) -> impl Iterator<Item = &str> {
    let mut lexer = Lexer::new(text);
    std::iter::from_fn(move || {
        lexer.skip_space();
        let start = lexer.position;
        match lexer.peek()? {
            b'{' | b'}' | b'[' | b']' | b',' | b':' => lexer.position += 1,
            _ => return Some(&text[lexer.value().expect("validated JSON token").span]),
        }
        Some(&text[start..lexer.position])
    })
}

pub(super) fn strict_members(object: &Object<'_>, skip: Option<&str>) -> bool {
    let mut keys = HashSet::new();
    object.members.iter().all(|member| {
        keys.insert(member.name.as_ref())
            && (skip.is_some_and(|key| member.name == key.as_bytes())
                || strict(&object.text[member.value.span.clone()]))
    })
}

pub(super) fn strict(text: &str) -> bool {
    if serde_json::from_str::<&RawValue>(text).is_err() {
        return false;
    }

    // With syntax checked, only object keys can have a colon after a string.
    let mut lexer = Lexer::new(text);
    let mut objects = Vec::<ObjectKeys<'_>>::new();
    while let Some(byte) = lexer.peek() {
        match byte {
            b'{' => {
                objects.push(ObjectKeys::Empty);
                lexer.position += 1;
            }
            b'}' => {
                objects.pop();
                lexer.position += 1;
            }
            b'"' => {
                let start = lexer.position;
                if lexer.string_end().is_err() {
                    return false;
                }
                let end = lexer.position;
                if lexer.take(b':') {
                    let Some(name) = string(&text[start..end]) else {
                        return false;
                    };
                    if !objects.last_mut().is_some_and(|keys| keys.insert(name)) {
                        return false;
                    }
                }
            }
            b'-' | b'0'..=b'9' => {
                let start = lexer.position;
                let digits = lexer.number_end();
                if digits > 4300 && !text[start..lexer.position].contains(['.', 'e', 'E']) {
                    // CPython's default integer conversion limit counts decimal digits without the sign.
                    return false;
                }
            }
            _ => lexer.position += 1,
        }
    }
    true
}

#[derive(Default)]
enum ObjectKeys<'a> {
    #[default]
    Empty,
    One(Cow<'a, [u8]>),
    Many(HashSet<Cow<'a, [u8]>>),
}

impl<'a> ObjectKeys<'a> {
    fn insert(&mut self, name: Cow<'a, [u8]>) -> bool {
        match self {
            Self::Many(keys) => keys.insert(name),
            Self::One(first) if *first == name => false,
            _ => {
                *self = match std::mem::take(self) {
                    Self::One(first) => Self::Many(HashSet::from([first, name])),
                    _ => Self::One(name),
                };
                true
            }
        }
    }
}

pub(crate) fn string(text: &str) -> Option<Cow<'_, [u8]>> {
    struct Text;

    impl<'a> Visitor<'a> for Text {
        type Value = Cow<'a, [u8]>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON string")
        }

        fn visit_borrowed_bytes<E>(self, bytes: &'a [u8]) -> Result<Self::Value, E> {
            Ok(Cow::Borrowed(bytes))
        }

        fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Self::Value, E> {
            Ok(Cow::Owned(bytes.to_vec()))
        }
    }

    if !text.starts_with('"') {
        return None;
    }
    // Python's JSON decoder keeps unpaired escaped surrogate code units.
    let mut decoder = serde_json::Deserializer::from_str(text);
    let decoded = decoder.deserialize_bytes(Text).ok()?;
    decoder.end().ok()?;
    Some(decoded)
}

fn is_non_ascii_digit(ch: char) -> bool {
    get_general_category(ch) == GeneralCategory::DecimalNumber
        // Numeric_Type=Digit, plus the Decimal ranges added since Unicode 14 (CPython 3.14 uses 16).
        || matches!(ch,
            '\u{b2}'..='\u{b3}' | '\u{b9}' | '\u{1369}'..='\u{1371}' | '\u{19da}'
            | '\u{2070}' | '\u{2074}'..='\u{2079}' | '\u{2080}'..='\u{2089}'
            | '\u{2460}'..='\u{2468}' | '\u{2474}'..='\u{247c}' | '\u{2488}'..='\u{2490}'
            | '\u{24ea}' | '\u{24f5}'..='\u{24fd}' | '\u{24ff}' | '\u{2776}'..='\u{277e}'
            | '\u{2780}'..='\u{2788}' | '\u{278a}'..='\u{2792}' | '\u{10a40}'..='\u{10a43}'
            | '\u{10d40}'..='\u{10d49}' | '\u{10e60}'..='\u{10e68}' | '\u{11052}'..='\u{1105a}'
            | '\u{116d0}'..='\u{116e3}' | '\u{11bf0}'..='\u{11bf9}' | '\u{11f50}'..='\u{11f59}'
            | '\u{16130}'..='\u{16139}' | '\u{16d70}'..='\u{16d79}' | '\u{1ccf0}'..='\u{1ccf9}'
            | '\u{1e4f0}'..='\u{1e4f9}' | '\u{1e5f1}'..='\u{1e5fa}' | '\u{1f100}'..='\u{1f10a}')
}
