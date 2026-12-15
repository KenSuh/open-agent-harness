use super::{CheckError, repr};
use fancy_regex::{Expr, Regex, RegexBuilder};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

const WORD: &str = r"\pL\pN_";
const ASCII_WORD: &str = "A-Za-z0-9_";
const I_FOLD: &str = "Iiİı";

pub(super) fn found(text: &str, pattern: &str) -> Result<bool, CheckError> {
    let usage = |error: &dyn std::fmt::Display| {
        CheckError::Usage(format!(
            "invalid or unsupported regular expression {}: {error}",
            repr(pattern)
        ))
    };
    let translated = Translator::new(pattern, text)
        .translate()
        .map_err(|error| usage(&error))?;
    if translated.contains("(?<=") || translated.contains("(?<!") {
        let tree = Expr::parse_tree(&translated).map_err(|error| usage(&error))?;
        fixed_width(&tree.expr).map_err(|error| usage(&error))?;
    }
    let regex = RegexBuilder::new(&translated)
        .multi_line(true)
        .ignore_numbered_groups_when_named_groups_exist(false)
        .delegate_size_limit(10 * 1024 * 1024)
        .max_prog_size(100_000)
        .build()
        .map_err(|error| usage(&error))?;
    regex.is_match(text).map_err(|error| {
        CheckError::Failed(format!(
            "cannot evaluate regular expression {}: {error}",
            repr(pattern)
        ))
    })
}

fn fixed_width(expr: &Expr) -> Result<Option<usize>, TranslationError> {
    use Expr::*;
    let width = match expr {
        Empty | Assertion(_) => Some(0),
        Any { .. } | Delegate { .. } => Some(1),
        Literal { val, .. } => Some(val.chars().count()),
        LookAround(inner, direction) => {
            let inner = fixed_width(inner)?;
            if matches!(
                direction,
                fancy_regex::LookAround::LookBehind | fancy_regex::LookAround::LookBehindNeg
            ) && inner.is_none_or(|width| width >= u32::MAX as usize)
            {
                return Err("lookbehind requires fixed width");
            }
            Some(0)
        }
        Group(inner) => fixed_width(inner)?,
        AtomicGroup(inner) | AstNode(fancy_regex::AstNode::AstGroup { inner, .. }, _) => {
            fixed_width(inner)?
        }
        Repeat { child, lo, hi, .. } => match fixed_width(child)? {
            Some(0) => Some(0),
            Some(width) if lo == hi => width.checked_mul(*lo),
            _ => None,
        },
        Concat(parts) | Alt(parts) => {
            let widths = parts
                .iter()
                .map(fixed_width)
                .collect::<Result<Vec<_>, _>>()?;
            if matches!(expr, Concat(_)) {
                widths
                    .into_iter()
                    .try_fold(0usize, |sum, width| sum.checked_add(width?))
            } else {
                widths
                    .first()
                    .copied()
                    .filter(|first| widths.iter().all(|width| width == first))
                    .flatten()
            }
        }
        _ => None,
    };
    Ok(width)
}

#[derive(Clone, Copy)]
struct Flags {
    mode: Option<char>,
    multiline: bool,
    verbose: bool,
    caseless: bool,
}

struct Scope {
    flags: Flags,
    capture: Option<usize>,
    lookbehind: bool,
}

struct Translator<'a> {
    rest: &'a str,
    text: &'a str,
    output: String,
    scopes: Vec<Scope>,
    captures: Vec<bool>,
    names: HashMap<&'a str, usize>,
    started: bool,
    repeatable: bool,
    checked_unicode: bool,
}

type TranslationError = &'static str;

impl<'a> Translator<'a> {
    fn new(pattern: &'a str, text: &'a str) -> Self {
        let flags = Flags {
            mode: None,
            multiline: true,
            verbose: false,
            caseless: false,
        };
        Self {
            rest: pattern,
            text,
            output: String::new(),
            scopes: vec![Scope {
                flags,
                capture: None,
                lookbehind: false,
            }],
            captures: vec![false],
            names: HashMap::new(),
            started: false,
            repeatable: false,
            checked_unicode: false,
        }
    }

    fn translate(mut self) -> Result<String, TranslationError> {
        while let Some(c) = self.take() {
            if self.flags().verbose {
                if " \t\n\r\x0b\x0c".contains(c) {
                    continue;
                }
                if c == '#' {
                    self.comment('\n');
                    continue;
                }
            }
            if c == '(' && self.consume("?#") {
                if !self.comment(')') {
                    return Err("unclosed comment group");
                }
                continue;
            }
            if c == '(' && self.group()? {
                continue;
            }
            self.started = true;
            match c {
                '(' => self.repeatable = false,
                ')' => {
                    if self.scopes.len() == 1 {
                        return Err("unmatched closing parenthesis");
                    }
                    if let Some(capture) = self.scopes.pop().and_then(|scope| scope.capture) {
                        self.captures[capture] = true;
                    }
                    self.output.push(')');
                    self.repeatable = true;
                }
                '^' | '$' | '|' => {
                    match (c, self.flags().multiline) {
                        ('^', false) => self.output.push_str(r"\A"),
                        ('$', false) => self.output.push_str(r"(?:\z|(?=\n\z))"),
                        _ => self.output.push(c),
                    }
                    self.repeatable = false;
                }
                '[' => {
                    self.class()?;
                    self.repeatable = true;
                }
                '.' => {
                    self.output.push('.');
                    self.repeatable = true;
                }
                '\\' => self.escaped_atom()?,
                '*' | '+' | '?' => self.repeat(c, None)?,
                '{' => {
                    if let Some(bounds) = self.repeat_bounds()? {
                        self.repeat(c, Some(bounds))?;
                    } else {
                        self.literal(c)?;
                        self.repeatable = true;
                    }
                }
                _ => {
                    self.literal(c)?;
                    self.repeatable = true;
                }
            }
        }
        if self.scopes.len() != 1 {
            return Err("unclosed group");
        }
        Ok(self.output)
    }

    fn take(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }

    fn consume(&mut self, prefix: &str) -> bool {
        if let Some(tail) = self.rest.strip_prefix(prefix) {
            self.rest = tail;
            return true;
        }
        false
    }

    fn until(&mut self, end: char) -> Result<&'a str, TranslationError> {
        let (part, tail) = self
            .rest
            .split_once(end)
            .ok_or("missing closing delimiter")?;
        self.rest = tail;
        Ok(part)
    }

    fn comment(&mut self, end: char) -> bool {
        while let Some(c) = self.take() {
            if c == end {
                return true;
            }
            if c == '\\' {
                self.take();
            }
        }
        false
    }

    fn flags(&self) -> Flags {
        self.scopes.last().unwrap().flags
    }

    fn in_lookbehind(&self) -> bool {
        self.scopes.iter().any(|scope| scope.lookbehind)
    }

    fn group(&mut self) -> Result<bool, TranslationError> {
        let mut flags = self.flags();
        let mut capture = None;
        let mut lookbehind = false;
        let mut name = None;
        let syntax = if self.consume("?P<") {
            let candidate = self.until('>')?;
            if !identifier(candidate) || self.names.contains_key(candidate) {
                return Err(
                    "capture names must be unique ASCII Python identifiers in the native engine",
                );
            }
            name = Some(candidate);
            "(?P<"
        } else if self.consume("?P=") {
            let name = self.until(')')?;
            let index = *self.names.get(name).ok_or("unknown named capture")?;
            self.backreference(index)?;
            self.started = true;
            return Ok(true);
        } else if self.consume("?<=") {
            lookbehind = true;
            "(?<="
        } else if self.consume("?<!") {
            lookbehind = true;
            "(?<!"
        } else if self.consume("?=") {
            "(?="
        } else if self.consume("?!") {
            "(?!"
        } else if self.consume("?>") {
            "(?>"
        } else if self.consume("?:") {
            "(?:"
        } else if self.consume("?") {
            let (updated, engine_flags, scoped) = self.inline_flags(flags)?;
            flags = updated;
            if engine_flags.is_empty() {
                if scoped {
                    self.output.push_str("(?:");
                }
            } else {
                write!(
                    self.output,
                    "(?{engine_flags}{}",
                    if scoped { ':' } else { ')' }
                )
                .unwrap();
            }
            if !scoped {
                self.scopes.last_mut().unwrap().flags = flags;
                return Ok(true);
            }
            ""
        } else if self.rest.starts_with('*') {
            return Err("backtracking control verbs are outside Python regex syntax");
        } else {
            "("
        };
        self.output.push_str(syntax);
        if syntax == "(" || name.is_some() {
            let index = self.captures.len();
            self.captures.push(false);
            capture = Some(index);
            if let Some(name) = name {
                self.names.insert(name, index);
                write!(self.output, "{name}>").unwrap();
            }
        }
        self.scopes.push(Scope {
            flags,
            capture,
            lookbehind,
        });
        Ok(false)
    }

    fn inline_flags(
        &mut self,
        mut flags: Flags,
    ) -> Result<(Flags, String, bool), TranslationError> {
        let end = self.rest.find([':', ')']).ok_or("unclosed flag group")?;
        let scoped = self.rest.as_bytes()[end] == b':';
        let spec = &self.rest[..end];
        let (enable, disable) = spec.split_once('-').unwrap_or((spec, ""));
        if spec.is_empty()
            || spec.ends_with('-')
            || !enable.chars().all(|c| "aimsux".contains(c))
            || !disable
                .chars()
                .all(|c| "imsx".contains(c) && !enable.contains(c))
            || (!scoped && (self.started || !disable.is_empty()))
            || (enable.contains('a') && enable.contains('u'))
        {
            return Err("invalid Python flags or unsupported group syntax");
        }
        if let Some(mode) = enable.chars().find(|c| *c == 'a' || *c == 'u') {
            if !scoped && flags.mode.is_some_and(|previous| previous != mode) {
                return Err("incompatible global ASCII and Unicode flags");
            }
            flags.mode = Some(mode);
        }
        for (flag, state) in [
            ('m', &mut flags.multiline),
            ('x', &mut flags.verbose),
            ('i', &mut flags.caseless),
        ] {
            if enable.contains(flag) {
                *state = true;
            } else if disable.contains(flag) {
                *state = false;
            }
        }
        if flags.caseless {
            check_case_folding(self.text, flags.mode)?;
        }
        self.rest = &self.rest[end + 1..];
        let mut engine_flags: String = enable.chars().filter(|c| "is".contains(*c)).collect();
        let disabled: String = disable.chars().filter(|c| "is".contains(*c)).collect();
        if !disabled.is_empty() {
            engine_flags.push('-');
            engine_flags.push_str(&disabled);
        }
        Ok((flags, engine_flags, scoped))
    }

    fn literal(&mut self, c: char) -> Result<(), TranslationError> {
        self.check_literal(c)?;
        if self.unicode_caseless() && I_FOLD.contains(c) {
            write!(self.output, "[{I_FOLD}]").unwrap();
        } else {
            self.emit_literal(c);
        }
        Ok(())
    }

    fn emit_literal(&mut self, c: char) {
        if c.is_alphanumeric() || c == ' ' || c == '_' {
            self.output.push(c);
        } else {
            write!(self.output, "\\x{{{:x}}}", c as u32).unwrap();
        }
    }

    fn check_literal(&self, c: char) -> Result<(), TranslationError> {
        let flags = self.flags();
        if flags.caseless && flags.mode == Some('a') && !c.is_ascii() {
            Err("case-insensitive ASCII mode with non-ASCII literals is unsupported")
        } else {
            Ok(())
        }
    }

    fn unicode_caseless(&self) -> bool {
        let flags = self.flags();
        flags.caseless && flags.mode != Some('a')
    }

    fn repeat_bounds(&mut self) -> Result<Option<(u32, Option<u32>)>, TranslationError> {
        let end = self
            .rest
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b',')
            .count();
        let Some(tail) = self.rest[end..].strip_prefix('}') else {
            return Ok(None);
        };
        let range = &self.rest[..end];
        let (low, high) = range.split_once(',').unwrap_or((range, range));
        if range.is_empty() || !low.bytes().chain(high.bytes()).all(|b| b.is_ascii_digit()) {
            return Ok(None);
        }
        let count = |s: &str| {
            s.parse::<u32>()
                .ok()
                .filter(|&n| n < u32::MAX)
                .ok_or("regular expression repetition is too large")
        };
        let low = if low.is_empty() { 0 } else { count(low)? };
        let high = if high.is_empty() {
            None
        } else {
            Some(count(high)?)
        };
        if high.is_some_and(|high| low > high) {
            return Err("invalid repetition range");
        }
        self.rest = tail;
        Ok(Some((low, high)))
    }

    fn repeat(
        &mut self,
        c: char,
        bounds: Option<(u32, Option<u32>)>,
    ) -> Result<(), TranslationError> {
        if !self.repeatable {
            return Err("nothing to repeat");
        }
        match bounds {
            Some((low, Some(high))) => write!(self.output, "{{{low},{high}}}").unwrap(),
            Some((low, None)) => write!(self.output, "{{{low},}}").unwrap(),
            None => self.output.push(c),
        }
        if self.consume("?") {
            self.output.push('?');
        } else if self.consume("+") {
            self.output.push('+');
        }
        self.repeatable = false;
        Ok(())
    }

    fn escaped_atom(&mut self) -> Result<(), TranslationError> {
        let c = self.take().ok_or("trailing backslash")?;
        self.repeatable = true;
        match c {
            'd' | 'D' | 's' | 'S' | 'w' | 'W' => self.category(c),
            'A' | 'Z' => {
                self.output.push_str(if c == 'A' { r"\A" } else { r"\z" });
                self.repeatable = false;
                Ok(())
            }
            'b' | 'B' => {
                if c == 'B' && self.text.is_empty() {
                    return Err(
                        r"\B on empty text has different results across supported Python versions",
                    );
                }
                let word = self.word()?;
                let (first, second) = if c == 'b' { ('=', '!') } else { ('!', '=') };
                write!(
                    self.output,
                    "(?:(?<![{word}])(?{first}[{word}])|(?<=[{word}])(?{second}[{word}]))"
                )
                .unwrap();
                self.repeatable = false;
                Ok(())
            }
            '1'..='9' if !self.octal_reference(c) => {
                let mut index = c.to_digit(10).unwrap() as usize;
                if self.rest.starts_with(|c: char| c.is_ascii_digit()) {
                    index = index * 10 + self.take().unwrap().to_digit(10).unwrap() as usize;
                }
                self.backreference(index)
            }
            _ => {
                let literal = self.literal_escape(c)?;
                self.literal(literal)
            }
        }
    }

    fn octal_reference(&self, c: char) -> bool {
        ('1'..='7').contains(&c) && matches!(self.rest.as_bytes(), [b'0'..=b'7', b'0'..=b'7', ..])
    }

    fn backreference(&mut self, index: usize) -> Result<(), TranslationError> {
        if self.in_lookbehind() || self.captures.get(index) != Some(&true) {
            return Err("invalid group reference or unsupported group reference in lookbehind");
        }
        if self.unicode_caseless() && !self.text.chars().all(|c| c <= '\u{ff}') {
            return Err("case-insensitive backreferences outside Latin-1 are unsupported");
        }
        write!(self.output, r"(?:\{index})").unwrap();
        self.repeatable = true;
        Ok(())
    }

    fn literal_escape(&mut self, c: char) -> Result<char, TranslationError> {
        let len = match c {
            'x' => 2,
            'u' => 4,
            'U' => 8,
            '0'..='7' => {
                let mut value = c.to_digit(8).unwrap();
                for _ in 0..2 {
                    if !self.rest.starts_with(|c| ('0'..='7').contains(&c)) {
                        break;
                    }
                    value = value * 8 + self.take().unwrap().to_digit(8).unwrap();
                }
                return if value <= 0xff {
                    Ok(char::from_u32(value).unwrap())
                } else {
                    Err("octal escape exceeds 0o377")
                };
            }
            'a' => return Ok('\x07'),
            'b' => return Ok('\x08'),
            'f' => return Ok('\x0c'),
            'n' => return Ok('\n'),
            'r' => return Ok('\r'),
            't' => return Ok('\t'),
            'v' => return Ok('\x0b'),
            'N' => return Err("Unicode character names are unsupported by the native engine"),
            '8' | '9' | 'A'..='Z' | 'a'..='z' => {
                return Err("unknown or unsupported Python escape");
            }
            _ => return Ok(c),
        };
        let digits = self
            .rest
            .get(..len)
            .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("incomplete hexadecimal escape")?;
        self.rest = &self.rest[len..];
        char::from_u32(u32::from_str_radix(digits, 16).unwrap())
            .ok_or("escape is outside Unicode scalar values")
    }

    fn word(&mut self) -> Result<&'static str, TranslationError> {
        if self.flags().mode == Some('a') {
            return Ok(ASCII_WORD);
        }
        if self.unicode_caseless() && self.text.contains('\u{345}') {
            return Err(
                "Greek combining marks require Python word classification in case-insensitive patterns",
            );
        }
        self.check_unicode()?;
        Ok(WORD)
    }

    fn check_unicode(&mut self) -> Result<(), TranslationError> {
        static ADDED_ALPHANUMERIC: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"[[\pL\pN]--\p{Age:14.0}]").unwrap());
        if !self.checked_unicode && ADDED_ALPHANUMERIC.is_match(self.text).unwrap_or(true) {
            return Err("character classification depends on the Python Unicode version");
        }
        self.checked_unicode = true;
        Ok(())
    }

    fn category(&mut self, c: char) -> Result<(), TranslationError> {
        let ascii = self.flags().mode == Some('a');
        let inner = match c.to_ascii_lowercase() {
            'w' => self.word()?,
            'd' if ascii => "0-9",
            'd' => {
                self.check_unicode()?;
                r"\p{Nd}"
            }
            's' if ascii => r"\x20\t\n\r\x0b\x0c",
            _ => r"\p{White_Space}\x1c-\x1f",
        };
        write!(
            self.output,
            "[{}{inner}]",
            if c.is_ascii_uppercase() { "^" } else { "" }
        )
        .unwrap();
        Ok(())
    }

    fn class(&mut self) -> Result<(), TranslationError> {
        self.output.push('[');
        if self.consume("^") {
            self.output.push('^');
        }
        let mut first = true;
        loop {
            if !first && self.consume("]") {
                self.output.push(']');
                return Ok(());
            }
            first = false;
            let start = self.class_atom()?;
            if self.rest.starts_with('-') && !self.rest.starts_with("-]") {
                self.take();
                let start = start.ok_or("invalid character range")?;
                let end = self.class_atom()?.ok_or("invalid character range")?;
                if start > end {
                    return Err("invalid character range");
                }
                self.check_literal(start)?;
                self.check_literal(end)?;
                self.emit_literal(start);
                self.output.push('-');
                self.emit_literal(end);
                if self.unicode_caseless() && I_FOLD.chars().any(|c| (start..=end).contains(&c)) {
                    self.output.push_str(I_FOLD);
                }
            } else if let Some(c) = start {
                self.literal(c)?;
            }
        }
    }

    fn class_atom(&mut self) -> Result<Option<char>, TranslationError> {
        let c = self.take().ok_or("unterminated character class")?;
        if c != '\\' {
            return Ok(Some(c));
        }
        let c = self.take().ok_or("trailing backslash")?;
        if "dDsSwW".contains(c) {
            self.category(c)?;
            return Ok(None);
        }
        self.literal_escape(c).map(Some)
    }
}

fn check_case_folding(text: &str, mode: Option<char>) -> Result<(), TranslationError> {
    static VERSION_DEPENDENT_FOLDS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[\u019b\u0264\u1c89-\u1c8a\ua7cb-\ua7cd\ua7da-\ua7dc\U00010d50-\U00010d65\U00010d70-\U00010d85]").unwrap()
    });
    if mode == Some('a') {
        if !text.is_ascii() {
            return Err("case-insensitive ASCII mode with non-ASCII text is unsupported");
        }
    } else if VERSION_DEPENDENT_FOLDS.is_match(text).unwrap_or(true) {
        return Err("case-insensitive matching depends on the Python Unicode version");
    }
    Ok(())
}

fn identifier(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
