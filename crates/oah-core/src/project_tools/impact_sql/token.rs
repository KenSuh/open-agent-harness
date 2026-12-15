use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Word,
    Number,
    Identifier,
    String,
    Symbol,
    End,
    Comment,
    Directive,
    Executable,
    Invalid,
    Dollar,
}

pub(super) struct Token {
    pub kind: Kind,
    pub value: String,
    pub raw: String,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub body: Vec<Token>,
    keyword: String,
}

impl Token {
    pub fn word(&self) -> &str {
        &self.keyword
    }
}

pub(super) fn tokenize(text: &str, mysql: bool) -> Vec<Token> {
    Cursor {
        text,
        pos: 0,
        line: 1,
        mysql,
    }
    .scan(text.len(), false)
}

struct Cursor<'a> {
    text: &'a str,
    pos: usize,
    line: usize,
    mysql: bool,
}

impl<'a> Cursor<'a> {
    fn remaining(&self, limit: usize) -> &'a str {
        &self.text[self.pos..limit]
    }

    fn peek(&self, limit: usize) -> Option<char> {
        self.remaining(limit).chars().next()
    }

    fn advance(&mut self, ch: char) {
        self.pos += ch.len_utf8();
        self.line += usize::from(ch == '\n');
    }

    fn seek(&mut self, end: usize) {
        self.line += self.text.as_bytes()[self.pos..end]
            .iter()
            .filter(|&&byte| byte == b'\n')
            .count();
        self.pos = end;
    }

    fn take_while(&mut self, limit: usize, accept: impl Fn(char) -> bool) {
        while let Some(ch) = self.peek(limit).filter(|&ch| accept(ch)) {
            self.advance(ch);
        }
    }

    fn token(&self, kind: Kind, value: String, start: usize, line: usize) -> Token {
        let keyword = if kind == Kind::Word {
            value.to_uppercase()
        } else {
            String::new()
        };
        Token {
            kind,
            value,
            raw: String::new(),
            start,
            end: self.pos,
            line,
            body: Vec::new(),
            keyword,
        }
    }

    fn scan(&mut self, limit: usize, body: bool) -> Vec<Token> {
        let mut tokens: Vec<Token> = Vec::new();
        let (mut delimiter, mut next_delimiter) = (";", None);
        let (mut line_start, mut name_context, mut name_list) = (true, false, false);
        let mut name_stack = Vec::new();
        while let Some(ch) = self.peek(limit) {
            if next_delimiter.is_some_and(|next| next < self.pos) {
                next_delimiter = self.remaining(limit).find(delimiter).map(|i| self.pos + i);
            }
            let (start, line) = (self.pos, self.line);
            let rest = self.remaining(limit);
            if whitespace(ch) {
                line_start |= ch == '\n';
                self.advance(ch);
                continue;
            }
            if self.mysql
                && !body
                && line_start
                && let Some(len) = delimiter_directive(rest)
            {
                self.pos += len;
                let begin = self.pos;
                self.take_while(limit, |ch| !matches!(ch, '\r' | '\n'));
                delimiter = self.text[begin..self.pos].trim_matches(whitespace);
                if delimiter.is_empty() {
                    delimiter = ";";
                }
                next_delimiter = if delimiter == ";" {
                    None
                } else {
                    self.remaining(limit).find(delimiter).map(|i| self.pos + i)
                };
                tokens.push(self.token(Kind::Directive, String::new(), start, line));
                line_start = false;
                continue;
            }
            if rest.starts_with("--") || (self.mysql && ch == '#') {
                self.take_while(limit, |ch| ch != '\n');
                tokens.push(self.token(Kind::Comment, String::new(), start, line));
                continue;
            }
            line_start = false;
            if rest.starts_with("/*") {
                let kind = self.block_comment(limit);
                tokens.push(self.token(kind, String::new(), start, line));
                continue;
            }
            if Some(start) == next_delimiter {
                self.pos += delimiter.len();
                tokens.push(self.token(Kind::End, ";".into(), start, line));
                (name_context, name_list) = (false, false);
                continue;
            }
            if matches!(ch, '\'' | '"' | '\x60' | '[') {
                let escape_prefix = ch == '\''
                    && tokens
                        .last()
                        .is_some_and(|token| token.word() == "E" && token.end == start);
                let escapes = escape_prefix
                    || (self.mysql
                        && match ch {
                            '\'' | '\x60' => true,
                            '"' => !name_context,
                            _ => false,
                        });
                let identifier = matches!(ch, '\x60' | '[') || (ch == '"' && name_context);
                let mut token = self.quoted(limit, ch, escapes, identifier, line);
                token.raw = self.text[start..self.pos].to_owned();
                tokens.push(token);
                name_context = false;
                continue;
            }
            if ch == '$' && delimiter == ";" {
                if let Some(tag) = dollar_tag(rest) {
                    tokens.push(self.dollar(limit, tag, body));
                    continue;
                }
            }
            let digit = is_digit(ch);
            if digit || ch == '_' || is_letter(ch) {
                self.advance(ch);
                while Some(self.pos) != next_delimiter {
                    let Some(ch) = self
                        .peek(limit)
                        .filter(|&ch| matches!(ch, '_' | '$') || is_alphanumeric(ch))
                    else {
                        break;
                    };
                    self.advance(ch);
                }
                let kind = if digit { Kind::Number } else { Kind::Word };
                let token = self.token(kind, self.text[start..self.pos].into(), start, line);
                match token.word() {
                    "TABLE" | "VIEW" | "FUNCTION" | "PROCEDURE" | "TRIGGER" | "INDEX"
                    | "REFERENCES" | "FROM" | "JOIN" | "INTO" | "UPDATE" | "ON" | "TO"
                    | "SCHEMA" | "DATABASE" => (name_context, name_list) = (true, true),
                    "IF" | "NOT" | "EXISTS" | "ONLY" | "CONCURRENTLY" if name_context => {}
                    _ => (name_context, name_list) = (false, name_context),
                }
                tokens.push(token);
                continue;
            }
            self.advance(ch);
            let kind = if ch == ';' { Kind::End } else { Kind::Symbol };
            tokens.push(self.token(kind, ch.into(), start, line));
            match ch {
                '.' => name_context = true,
                ',' => name_context = name_list,
                '(' => {
                    name_stack.push(name_list);
                    (name_context, name_list) = (false, false);
                }
                ')' => (name_context, name_list) = (false, name_stack.pop().unwrap_or(false)),
                _ => (name_context, name_list) = (false, false),
            }
        }
        tokens
    }

    fn block_comment(&mut self, limit: usize) -> Kind {
        let executable = self.mysql && self.remaining(limit).starts_with("/*!");
        let mut depth = 1usize;
        self.pos += 2;
        while let Some(ch) = self.peek(limit) {
            let rest = self.remaining(limit);
            if rest.starts_with("/*") {
                depth += 1;
                self.pos += 2;
            } else if rest.starts_with("*/") {
                depth -= 1;
                self.pos += 2;
                if depth == 0 {
                    return if executable {
                        Kind::Executable
                    } else {
                        Kind::Comment
                    };
                }
            } else {
                self.advance(ch);
            }
        }
        Kind::Invalid
    }

    fn quoted(
        &mut self,
        limit: usize,
        open: char,
        escapes: bool,
        identifier: bool,
        line: usize,
    ) -> Token {
        let start = self.pos;
        let close = if open == '[' { ']' } else { open };
        let mut value = String::new();
        self.advance(open);
        while let Some(ch) = self.peek(limit) {
            self.advance(ch);
            if ch == close {
                if self.peek(limit) == Some(close) {
                    self.advance(close);
                } else {
                    let kind = if identifier {
                        Kind::Identifier
                    } else {
                        Kind::String
                    };
                    return self.token(kind, value, start, line);
                }
            } else if ch == '\\' && escapes {
                if let Some(escaped) = self.peek(limit) {
                    self.advance(escaped);
                    value.push(escaped);
                    continue;
                }
            }
            value.push(ch);
        }
        self.token(Kind::Invalid, value, start, line)
    }

    fn dollar(&mut self, limit: usize, tag: &str, body: bool) -> Token {
        let (start, line) = (self.pos, self.line);
        let begin = start + tag.len();
        let Some(closing) = self.text[begin..limit]
            .find(tag)
            .map(|offset| begin + offset)
        else {
            self.seek(limit);
            return self.token(Kind::Invalid, String::new(), start, line);
        };
        if body {
            self.seek(closing + tag.len());
            let mut token = self.token(Kind::String, String::new(), start, line);
            token.raw = self.text[start..self.pos].to_owned();
            return token;
        }
        self.pos = begin;
        let children = self.scan(closing, true);
        self.pos = closing + tag.len();
        let mut token = self.token(Kind::Dollar, tag.into(), start, line);
        token.body = children;
        token
    }
}

pub(super) fn quoted_body(token: &Token, mysql: bool, escaped: bool) -> Vec<Token> {
    let mut text = String::new();
    let mut locations = Vec::new();
    let limit = token.raw.len() - 1;
    let mut cursor = Cursor {
        text: &token.raw,
        pos: 1,
        line: token.line,
        mysql,
    };
    while let Some(mut ch) = cursor.peek(limit) {
        let location = (token.start + cursor.pos, cursor.line);
        cursor.advance(ch);
        if ch == '\'' && cursor.peek(limit) == Some('\'') {
            cursor.advance(ch);
        } else if ch == '\\' && escaped {
            if let Some(next) = cursor.peek(limit) {
                cursor.advance(next);
                ch = match next {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    _ => next,
                };
            }
        }
        text.push(ch);
        locations.resize(text.len(), location);
    }
    locations.push((token.end - 1, cursor.line));

    fn locate(tokens: &mut [Token], locations: &[(usize, usize)]) {
        for token in tokens {
            let (start, line) = locations[token.start];
            token.end = locations[token.end].0;
            token.start = start;
            token.line = line;
            locate(&mut token.body, locations);
        }
    }

    let mut tokens = tokenize(&text, mysql);
    locate(&mut tokens, &locations);
    tokens
}

fn delimiter_directive(rest: &str) -> Option<usize> {
    if !matches!(rest.as_bytes().first(), Some(b'D' | b'd')) {
        return None;
    }
    let len = if rest
        .get(..9)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("DELIMITER"))
    {
        9
    } else {
        let len = rest.char_indices().nth(9).map_or(rest.len(), |(i, _)| i);
        if rest[..len].to_uppercase() != "DELIMITER" {
            return None;
        }
        len
    };
    rest[len..]
        .chars()
        .next()
        .is_none_or(whitespace)
        .then_some(len)
}

fn dollar_tag(rest: &str) -> Option<&str> {
    let mut chars = rest[1..].char_indices().peekable();
    if chars
        .peek()
        .is_some_and(|&(_, ch)| ch == '_' || is_letter(ch))
    {
        chars.next();
        while chars
            .peek()
            .is_some_and(|&(_, ch)| ch == '_' || is_alphanumeric(ch))
        {
            chars.next();
        }
    }
    let (i, ch) = chars.next()?;
    (ch == '$').then(|| &rest[..i + 2])
}

pub(super) fn whitespace(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{1c}'..='\u{1f}')
}

fn is_letter(ch: char) -> bool {
    static LETTER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\p{L}").expect("Unicode letter class"));
    if ch.is_ascii() {
        ch.is_ascii_alphabetic()
    } else {
        LETTER.is_match(ch.encode_utf8(&mut [0; 4]))
    }
}

fn is_alphanumeric(ch: char) -> bool {
    static ALPHANUMERIC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]").expect("Unicode alphanumeric class"));
    if ch.is_ascii() {
        ch.is_ascii_alphanumeric()
    } else {
        ALPHANUMERIC.is_match(ch.encode_utf8(&mut [0; 4]))
    }
}

fn is_digit(ch: char) -> bool {
    static DECIMAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\p{Nd}").expect("Unicode decimal class"));
    if ch.is_ascii() {
        return ch.is_ascii_digit();
    }
    ch.is_numeric()
        && (DECIMAL.is_match(ch.encode_utf8(&mut [0; 4]))
            || matches!(
                ch as u32,
                0xb2..=0xb3 | 0xb9 | 0x1369..=0x1371 | 0x19da | 0x2070 | 0x2074..=0x2079
                | 0x2080..=0x2089 | 0x2460..=0x2468 | 0x2474..=0x247c | 0x2488..=0x2490
                | 0x24ea | 0x24f5..=0x24fd | 0x24ff | 0x2776..=0x277e | 0x2780..=0x2788
                | 0x278a..=0x2792 | 0x10a40..=0x10a43 | 0x10e60..=0x10e68 | 0x11052..=0x1105a
                | 0x1f100..=0x1f10a
            ))
}
