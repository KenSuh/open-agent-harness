use super::{CheckError, repr};
use fancy_regex::{Expr, Regex, RegexBuilder};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

const WORD: &str = r"\pL\pN_";
const ASCII_WORD: &str = "A-Za-z0-9_";
const I_FOLD: &str = "Iiİı";
const MAX_GROUP_DEPTH: usize = 64;
const MAX_PROGRAM_SIZE: usize = 100_000;

pub(super) fn found(text: &str, pattern: &str) -> Result<bool, CheckError> {
    let usage = |error: &dyn std::fmt::Display| {
        CheckError::Usage(format!(
            "invalid or unsupported regular expression {}: {error}",
            repr(pattern)
        ))
    };
    let (translated, subject) = Translator::new(pattern, text)
        .translate()
        .map_err(|error| usage(&error))?;
    if translated.contains("(?<=") || translated.contains("(?<!") {
        let tree = Expr::parse_tree(&translated).map_err(|error| usage(&error))?;
        fixed_width(&tree.expr, &mut vec![None]).map_err(|error| usage(&error))?;
    }
    let regex = RegexBuilder::new(&translated)
        .multi_line(true)
        .ignore_numbered_groups_when_named_groups_exist(false)
        .delegate_size_limit(10 * 1024 * 1024)
        .max_prog_size(MAX_PROGRAM_SIZE)
        .build()
        .map_err(|error| usage(&error))?;
    regex.is_match(subject.as_ref()).map_err(|error| {
        CheckError::Failed(format!(
            "cannot evaluate regular expression {}: {error}",
            repr(pattern)
        ))
    })
}

fn fixed_width(
    expr: &Expr,
    captures: &mut Vec<Option<usize>>,
) -> Result<Option<usize>, TranslationError> {
    use Expr::*;
    let width = match expr {
        Empty | Assertion(_) => Some(0),
        Any { .. } | Delegate { .. } => Some(1),
        Literal { val, .. } => Some(val.chars().count()),
        LookAround(inner, direction) => {
            let inner = fixed_width(inner, captures)?;
            if matches!(
                direction,
                fancy_regex::LookAround::LookBehind | fancy_regex::LookAround::LookBehindNeg
            ) && inner.is_none_or(|width| width >= u32::MAX as usize)
            {
                return Err("lookbehind requires fixed width");
            }
            Some(0)
        }
        Group(inner) => {
            let index = captures.len();
            captures.push(None);
            captures[index] = fixed_width(inner, captures)?;
            captures[index]
        }
        Backref { group, .. } => captures.get(*group).copied().flatten(),
        AtomicGroup(inner) => fixed_width(inner, captures)?,
        Conditional {
            true_branch,
            false_branch,
            ..
        } => {
            let yes = fixed_width(true_branch, captures)?;
            let no = fixed_width(false_branch, captures)?;
            if yes == no { yes } else { None }
        }
        Repeat { child, lo, hi, .. } => match fixed_width(child, captures)? {
            Some(0) => Some(0),
            Some(width) if lo == hi => width.checked_mul(*lo),
            _ => None,
        },
        Concat(parts) | Alt(parts) => {
            let widths = parts
                .iter()
                .map(|part| fixed_width(part, captures))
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

#[derive(Default)]
struct Backrefs {
    sensitive: bool,
    ascii: bool,
    unicode: bool,
    lower: bool,
    subject_max: Option<char>,
}

impl Backrefs {
    fn observe(&mut self, flags: Flags) {
        if !flags.caseless {
            self.sensitive = true;
        } else if flags.mode == Some('a') {
            self.ascii = true;
        } else {
            self.unicode = true;
        }
    }

    fn engine_can_fold(&mut self, flags: Flags, text: &str) -> bool {
        if !flags.caseless {
            return false;
        }
        let limit = if flags.mode == Some('a') {
            '\x7f'
        } else {
            '\u{ff}'
        };
        let max = *self
            .subject_max
            .get_or_insert_with(|| text.chars().max().unwrap_or_default());
        self.lower |= max > limit;
        max <= limit
    }

    fn subject<'a>(&self, text: &'a str) -> Result<Cow<'a, str>, TranslationError> {
        if !self.lower {
            return Ok(Cow::Borrowed(text));
        }
        if self.sensitive || (self.ascii && self.unicode) {
            return Err("mixed case modes with non-ASCII case-insensitive backreferences");
        }
        // CPython compares simple lowercase scalars for backreferences. The engine
        // instead folds equivalent characters and requires equal UTF-8 byte counts.
        if self.ascii {
            return Ok(Cow::Owned(text.to_ascii_lowercase()));
        }
        static CHANGES: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\p{Changes_When_Lowercased}").unwrap());
        let mut lower = String::with_capacity(text.len());
        for c in text.chars() {
            let c = if c.is_ascii() {
                c.to_ascii_lowercase()
            } else if CHANGES
                .is_match(c.encode_utf8(&mut [0; 4]))
                .map_err(|_| "could not classify lowercase mapping")?
            {
                c.to_lowercase().next().unwrap()
            } else {
                c
            };
            lower.push(c);
        }
        Ok(Cow::Owned(lower))
    }
}

struct Scope {
    flags: Flags,
    capture: Option<usize>,
    lookbehind_start: Option<usize>,
    kind: GroupKind,
}

enum GroupKind {
    Ordinary,
    Lookaround(Assertion),
    Wrapper { start: usize, body: usize },
    Conditional { has_else: bool },
}

struct Assertion {
    start: usize,
    captures_before: usize,
    work_before: usize,
}

struct Translator<'a> {
    rest: &'a str,
    text: &'a str,
    output: String,
    scopes: Vec<Scope>,
    captures: Vec<bool>,
    forward_condition: usize,
    names: HashMap<&'a str, usize>,
    started: bool,
    repeatable: bool,
    assertion: Option<Assertion>,
    assertion_work: usize,
    backrefs: Backrefs,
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
                lookbehind_start: None,
                kind: GroupKind::Ordinary,
            }],
            captures: vec![false],
            forward_condition: 0,
            names: HashMap::new(),
            started: false,
            repeatable: false,
            assertion: None,
            assertion_work: 0,
            backrefs: Backrefs::default(),
        }
    }

    fn translate(mut self) -> Result<(String, Cow<'a, str>), TranslationError> {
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
            if !matches!(c, ')' | '*' | '+' | '?' | '{') {
                self.assertion = None;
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
                    let scope = self.scopes.pop().unwrap();
                    if let Some(capture) = scope.capture {
                        self.captures[capture] = true;
                    }
                    self.assertion = match scope.kind {
                        GroupKind::Lookaround(assertion) => Some(assertion),
                        GroupKind::Wrapper { start, body } => self
                            .assertion
                            .take()
                            .filter(|inner| inner.start == body)
                            .map(|inner| Assertion { start, ..inner }),
                        _ => None,
                    };
                    self.output.push(')');
                    self.repeatable = true;
                }
                '^' | '$' | '|' => {
                    if c == '|'
                        && let GroupKind::Conditional { has_else } =
                            &mut self.scopes.last_mut().unwrap().kind
                    {
                        if *has_else {
                            return Err("conditional group has more than two branches");
                        }
                        *has_else = true;
                    }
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
                        self.assertion = None;
                        self.literal(c);
                        self.repeatable = true;
                    }
                }
                _ => {
                    self.literal(c);
                    self.repeatable = true;
                }
            }
        }
        if self.scopes.len() != 1 {
            return Err("unclosed group");
        }
        if self.forward_condition >= self.captures.len() {
            return Err("invalid conditional group reference");
        }
        Ok((self.output, self.backrefs.subject(self.text)?))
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

    fn check_reference(&self, index: usize) -> Result<(), TranslationError> {
        if self.captures.get(index) != Some(&true) {
            return Err("invalid group reference");
        }
        if self
            .scopes
            .iter()
            .any(|scope| scope.lookbehind_start.is_some_and(|first| index >= first))
        {
            return Err("cannot reference a group defined in the same lookbehind");
        }
        Ok(())
    }

    fn group(&mut self) -> Result<bool, TranslationError> {
        let mut flags = self.flags();
        let mut capture = None;
        let start = self.output.len();
        let mut kind = GroupKind::Ordinary;
        let mut name = None;
        let syntax = if self.consume("?P<") {
            let candidate = self.until('>')?;
            if !identifier(candidate) || self.names.contains_key(candidate) {
                return Err("capture names must be unique Python identifiers");
            }
            name = Some(candidate);
            "("
        } else if self.consume("?P=") {
            let name = self.until(')')?;
            let index = *self.names.get(name).ok_or("unknown named capture")?;
            self.backreference(index)?;
            self.started = true;
            return Ok(true);
        } else if self.consume("?(") {
            let target = self.until(')')?;
            let index = if target.bytes().all(|b| b.is_ascii_digit()) {
                target
                    .parse()
                    .map_err(|_| "invalid conditional group number")?
            } else {
                *self
                    .names
                    .get(target)
                    .ok_or("unknown conditional group name")?
            };
            if index == 0
                || self
                    .scopes
                    .iter()
                    .any(|scope| scope.lookbehind_start.is_some())
            {
                self.check_reference(index)?;
            } else {
                self.forward_condition = self.forward_condition.max(index);
            }
            // A bare (?(n)) tests participation in fancy-regex. Python's empty
            // branches both succeed, so make the true branch explicitly zero-width.
            write!(self.output, "(?({index})(?=)").unwrap();
            kind = GroupKind::Conditional { has_else: false };
            ""
        } else if self.consume("?<=") {
            "(?<="
        } else if self.consume("?<!") {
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
        if self.scopes.len() > MAX_GROUP_DEPTH {
            return Err("regular expression nesting limit exceeded");
        }
        let lookbehind_start = matches!(syntax, "(?<=" | "(?<!").then_some(self.captures.len());
        self.output.push_str(syntax);
        if matches!(syntax, "(?=" | "(?!" | "(?<=" | "(?<!") {
            kind = GroupKind::Lookaround(Assertion {
                start,
                captures_before: self.captures.len(),
                work_before: self.assertion_work,
            });
        } else if matches!(syntax, "(?:" | "") && matches!(kind, GroupKind::Ordinary) {
            kind = GroupKind::Wrapper {
                start,
                body: self.output.len(),
            };
        }
        if syntax == "(" {
            let index = self.captures.len();
            self.captures.push(false);
            capture = Some(index);
            if let Some(name) = name {
                self.names.insert(name, index);
            }
        }
        self.scopes.push(Scope {
            flags,
            capture,
            lookbehind_start,
            kind,
        });
        Ok(false)
    }

    fn inline_flags(
        &mut self,
        mut flags: Flags,
    ) -> Result<(Flags, &'static str, bool), TranslationError> {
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
        self.rest = &self.rest[end + 1..];
        let engine_flags = if enable.contains('s') {
            "s"
        } else if disable.contains('s') {
            "-s"
        } else {
            ""
        };
        Ok((flags, engine_flags, scoped))
    }

    fn literal(&mut self, c: char) {
        self.backrefs.observe(self.flags());
        if self.unicode_caseless() && I_FOLD.contains(c) {
            write!(self.output, "[{I_FOLD}]").unwrap();
        } else if self.unicode_caseless() {
            self.output.push_str("(?i:");
            emit_literal(&mut self.output, c);
            self.output.push(')');
        } else if self.flags().caseless && c.is_ascii_alphabetic() {
            write!(
                self.output,
                "[{}{}]",
                c.to_ascii_lowercase(),
                c.to_ascii_uppercase()
            )
            .unwrap();
        } else {
            emit_literal(&mut self.output, c);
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
        let bounds = if let Some(assertion) = self.assertion.take() {
            self.output.insert_str(assertion.start, "(?>");
            self.output.push(')');
            let (low, high) = bounds.unwrap_or((u32::from(c == '+'), None));
            // CPython stops a zero-width repeat after at most one optional
            // iteration. Mandatory iterations may read earlier captures.
            let high = high.unwrap_or(low + 1).min(low + 1);
            if self.captures.len() == assertion.captures_before {
                Some((low.min(1), Some(high.min(1))))
            } else {
                let nested = self.assertion_work - assertion.work_before;
                let cost = nested + self.output.len() - assertion.start;
                self.assertion_work = self
                    .assertion_work
                    .saturating_add(cost.saturating_mul(high.saturating_sub(1) as usize));
                if self.assertion_work > MAX_PROGRAM_SIZE {
                    return Err("repeated assertion exceeds the regular expression budget");
                }
                Some((low, Some(high)))
            }
        } else {
            bounds
        };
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
            'd' | 'D' | 's' | 'S' | 'w' | 'W' => {
                let category = self.category(c);
                self.output.push_str(&category);
                Ok(())
            }
            'A' | 'Z' | 'z' => {
                self.output.push_str(if c == 'A' { r"\A" } else { r"\z" });
                self.repeatable = false;
                Ok(())
            }
            'b' | 'B' => {
                let word = self.word();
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
                self.literal(literal);
                Ok(())
            }
        }
    }

    fn octal_reference(&self, c: char) -> bool {
        ('1'..='7').contains(&c) && matches!(self.rest.as_bytes(), [b'0'..=b'7', b'0'..=b'7', ..])
    }

    fn backreference(&mut self, index: usize) -> Result<(), TranslationError> {
        self.check_reference(index)?;
        let flags = self.flags();
        self.backrefs.observe(flags);
        if self.backrefs.engine_can_fold(flags, self.text) {
            write!(self.output, r"(?i:\{index})").unwrap();
        } else {
            write!(self.output, r"(?:\{index})").unwrap();
        }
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
            'N' if self.consume("{") => return named_character(self.until('}')?),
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

    fn word(&mut self) -> &'static str {
        if self.flags().mode == Some('a') {
            self.backrefs.ascii = true;
            ASCII_WORD
        } else {
            WORD
        }
    }

    fn category(&mut self, c: char) -> String {
        let ascii = self.flags().mode == Some('a');
        let inner = match c.to_ascii_lowercase() {
            'w' => self.word(),
            'd' if ascii => "0-9",
            'd' => r"\p{Nd}",
            's' if ascii => r"\x20\t\n\r\x0b\x0c",
            _ => r"\p{White_Space}\x1c-\x1f",
        };
        let sign = if c.is_ascii_uppercase() { "^" } else { "" };
        format!("[{sign}{inner}]")
    }

    fn class(&mut self) -> Result<(), TranslationError> {
        let negated = self.consume("^");
        let mut literals = String::new();
        let mut categories = String::new();
        let mut first = true;
        loop {
            if !first && self.consume("]") {
                break;
            }
            first = false;
            let start = self.class_atom(&mut categories)?;
            let (start, end) = if self.rest.starts_with('-') && !self.rest.starts_with("-]") {
                self.take();
                let start = start.ok_or("invalid character range")?;
                let end = self
                    .class_atom(&mut categories)?
                    .ok_or("invalid character range")?;
                if start > end {
                    return Err("invalid character range");
                }
                (start, end)
            } else if let Some(c) = start {
                (c, c)
            } else {
                continue;
            };
            self.backrefs.observe(self.flags());
            emit_range(&mut literals, start, end);
            if self.unicode_caseless() {
                if I_FOLD.chars().any(|c| (start..=end).contains(&c)) {
                    literals.push_str(I_FOLD);
                }
            } else if self.flags().caseless {
                if start <= 'Z' && end >= 'A' {
                    emit_range(
                        &mut literals,
                        start.max('A').to_ascii_lowercase(),
                        end.min('Z').to_ascii_lowercase(),
                    );
                }
                if start <= 'z' && end >= 'a' {
                    emit_range(
                        &mut literals,
                        start.max('a').to_ascii_uppercase(),
                        end.min('z').to_ascii_uppercase(),
                    );
                }
            }
        }
        let sign = if negated { "^" } else { "" };
        // Only literals and ranges participate in case folding. Folding \w
        // would incorrectly include the non-word combining mark U+0345.
        if !self.unicode_caseless() || literals.is_empty() {
            write!(self.output, "[{sign}{literals}{categories}]").unwrap();
        } else if categories.is_empty() {
            write!(self.output, "(?i:[{sign}{literals}])").unwrap();
        } else if negated {
            write!(self.output, "(?:(?!(?i:[{literals}]))[^{categories}])").unwrap();
        } else {
            write!(self.output, "(?:(?i:[{literals}])|[{categories}])").unwrap();
        }
        Ok(())
    }

    fn class_atom(&mut self, categories: &mut String) -> Result<Option<char>, TranslationError> {
        let c = self.take().ok_or("unterminated character class")?;
        if c != '\\' {
            return Ok(Some(c));
        }
        let c = self.take().ok_or("trailing backslash")?;
        if "dDsSwW".contains(c) {
            categories.push_str(&self.category(c));
            return Ok(None);
        }
        self.literal_escape(c).map(Some)
    }
}

fn emit_range(output: &mut String, start: char, end: char) {
    emit_literal(output, start);
    if start != end {
        output.push('-');
        emit_literal(output, end);
    }
}

fn emit_literal(output: &mut String, c: char) {
    if c.is_alphanumeric() || c == ' ' || c == '_' {
        output.push(c);
    } else {
        write!(output, "\\x{{{:x}}}", c as u32).unwrap();
    }
}

fn identifier(name: &str) -> bool {
    static IDENTIFIER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A[_\p{XID_Start}]\p{XID_Continue}*\z").unwrap());
    IDENTIFIER.is_match(name).unwrap_or(false)
}

fn named_character(name: &str) -> Result<char, TranslationError> {
    const DIGITS: [&str; 10] = [
        "ZERO", "ONE", "TWO", "THREE", "FOUR", "FIVE", "SIX", "SEVEN", "EIGHT", "NINE",
    ];
    let name = name.to_ascii_uppercase();
    for (prefix, base) in [
        ("LATIN SMALL LETTER ", b'a'),
        ("LATIN CAPITAL LETTER ", b'A'),
    ] {
        if let Some([letter @ b'A'..=b'Z']) = name.strip_prefix(prefix).map(str::as_bytes) {
            return Ok((base + (letter - b'A')) as char);
        }
    }
    if let Some(digit) = name.strip_prefix("DIGIT ")
        && let Some(index) = DIGITS.iter().position(|&d| d == digit)
    {
        return Ok((b'0' + index as u8) as char);
    }
    Err("unknown or unsupported Unicode character name")
}
