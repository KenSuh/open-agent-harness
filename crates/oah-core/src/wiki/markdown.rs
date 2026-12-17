use std::collections::{HashMap, hash_map::Entry};
use std::sync::LazyLock;

use num_bigint::BigUint;
use regex::Regex;

macro_rules! pattern {
    ($name:ident, $value:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($value).unwrap());
    };
}

pattern!(FENCE, r"^( {0,3})(`{3,}|~{3,})(.*)$");
pattern!(LINK, r"!?\[\[([^\[\]\n]*)\]\]");
pattern!(TICKS, r"`+");
pattern!(
    HTML_RAW,
    r"^(?i-u: {0,3}<(?:script|pre|style|textarea)(?:[ \t>]|$))"
);
pattern!(HTML_RAW_END, r"(?i-u:</(?:script|pre|style|textarea)>)");
pattern!(
    HTML_BLOCK,
    concat!(
        r"^(?i-u: {0,3}</?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|",
        r"dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|",
        r"head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|nav|noframes|ol|optgroup|option|",
        r"p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?:[ \t]|/?>|$))"
    )
);
pattern!(
    HTML_TAG,
    concat!(
        r#"^ {0,3}(?:<[A-Za-z][A-Za-z0-9-]*(?:[ \t]+[A-Za-z_:][A-Za-z0-9_.:-]*"#,
        r#"(?:[ \t]*=[ \t]*(?:[^ \t"'=<>`]+|'[^']*'|"[^"]*"))?)*[ \t]*/?>|"#,
        r"</[A-Za-z][A-Za-z0-9-]*[ \t]*>)[ \t]*$"
    )
);
pattern!(DECLARATION, r"^ {0,3}<![A-Za-z]");
pattern!(
    CONTAINER,
    r"^ {0,3}(?:> ?|(?:[-+*]|[0-9]{1,9}[.)])(?:[ \t]+|$))"
);
pattern!(HEADING, r"^ {0,3}#{1,6}(?:[ \t]|$)");
pattern!(
    RULE,
    r"^ {0,3}(?:(?:\*[ \t]*){3,}|(?:-[ \t]*){3,}|(?:_[ \t]*){3,}|[=-]+[ \t]*)$"
);
pattern!(REFERENCE, r"^\[(?:\\.|[^\[\]\\])*(?:\]:|$)");

pub(crate) fn strip_eol(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

fn expand_tabs(line: &str) -> String {
    let mut expanded = String::with_capacity(line.len());
    let mut column = 0;
    for ch in line.chars() {
        match ch {
            '\t' => {
                let spaces = 4 - column % 4;
                expanded.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            }
            '\r' | '\n' => {
                expanded.push(ch);
                column = 0;
            }
            _ => {
                expanded.push(ch);
                column += 1;
            }
        }
    }
    expanded
}

fn blank(line: &str) -> bool {
    line.trim_matches([' ', '\t']).is_empty()
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Fence {
    marker: char,
    length: usize,
    indent: usize,
    start: usize,
}

impl Fence {
    fn opening(line: &str, start: usize) -> Option<Self> {
        let matched = FENCE.captures(line)?;
        let marker = if matched[2].starts_with('`') {
            '`'
        } else {
            '~'
        };
        if marker == '`' && matched[3].contains('`') {
            return None;
        }
        Some(Self {
            marker,
            length: matched[2].len(),
            indent: matched[1].len(),
            start,
        })
    }

    fn closes(self, line: &str) -> bool {
        let body = line.trim_start_matches(' ');
        let after = body.trim_start_matches(self.marker);
        indent(line) <= 3 && body.len() - after.len() >= self.length && blank(after)
    }
}

#[derive(Default)]
pub(crate) struct FenceTracker(Option<Fence>);

impl FenceTracker {
    pub fn is_open(&self) -> bool {
        self.0.is_some()
    }

    pub fn feed(&mut self, line: &str) -> bool {
        let line = expand_tabs(strip_eol(line));
        if let Some(fence) = self.0 {
            if fence.closes(&line) {
                self.0 = None;
            }
            true
        } else {
            self.0 = Fence::opening(&line, 0);
            self.0.is_some()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Html {
    Raw,
    Comment,
    Instruction,
    Declaration,
    Cdata,
    UntilBlank,
}

impl Html {
    fn opens(line: &str, paragraph: Paragraph) -> Option<Self> {
        let body = line.trim_start_matches(' ');
        if HTML_RAW.is_match(line) {
            Some(Self::Raw)
        } else if indent(line) > 3 {
            None
        } else if body.starts_with("<!--") {
            Some(Self::Comment)
        } else if body.starts_with("<?") {
            Some(Self::Instruction)
        } else if body
            .get(..9)
            .is_some_and(|s| s.eq_ignore_ascii_case("<![CDATA["))
        {
            Some(Self::Cdata)
        } else if DECLARATION.is_match(line) {
            Some(Self::Declaration)
        } else if HTML_BLOCK.is_match(line)
            || paragraph != Paragraph::Open && HTML_TAG.is_match(line)
        {
            Some(Self::UntilBlank)
        } else {
            None
        }
    }

    fn closes(self, line: &str) -> bool {
        match self {
            Self::Raw => HTML_RAW_END.is_match(line),
            Self::Comment => line.contains("-->"),
            Self::Instruction => line.contains("?>"),
            Self::Declaration => line.contains('>'),
            Self::Cdata => line.contains("]]>"),
            Self::UntilBlank => blank(line),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Paragraph {
    Closed,
    Open,
    Uncertain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum State {
    Prose(Paragraph),
    Fenced(Fence),
    Html(Html),
    Frontmatter,
}

const START: State = State::Prose(Paragraph::Closed);

type Step = (State, Option<usize>, bool);

fn steps(state: State, line: &str, number: usize, out: &mut Vec<Step>) {
    let paragraph = match state {
        State::Frontmatter => {
            let after = if matches!(line.trim_matches([' ', '\t']), "---" | "...") {
                START
            } else {
                state
            };
            out.push((after, None, false));
            return;
        }
        State::Html(html) => {
            out.push((if html.closes(line) { START } else { state }, None, false));
            return;
        }
        State::Fenced(fence) => {
            // A list or quote can end before a dedented line. Preserve both readings.
            if !blank(line) && indent(line) < fence.indent {
                steps(START, line, number, out);
            }
            out.push(if fence.closes(line) {
                (START, Some(fence.start), false)
            } else {
                (state, None, false)
            });
            return;
        }
        State::Prose(paragraph) => paragraph,
    };
    let before = out.len();
    if number == 0
        && line
            .trim_start_matches('\u{feff}')
            .trim_matches([' ', '\t'])
            == "---"
    {
        out.push((State::Frontmatter, None, false));
    }
    let mut view = line;
    let mut container = false;
    loop {
        if let Some(html) = Html::opens(
            view,
            if container {
                Paragraph::Closed
            } else {
                paragraph
            },
        ) {
            out.push((
                if html.closes(view) {
                    START
                } else {
                    State::Html(html)
                },
                None,
                false,
            ));
        }
        if let Some(mut fence) = Fence::opening(view, number) {
            if container {
                fence.indent = indent(line).max(1);
            }
            out.push((State::Fenced(fence), None, false));
            if fence.indent == 0 {
                return;
            }
        }
        let Some(prefix) = CONTAINER.find(view) else {
            break;
        };
        view = &view[prefix.end()..];
        container = true;
    }
    let after = if blank(line) || HEADING.is_match(line) || RULE.is_match(line) {
        Paragraph::Closed
    } else if container
        || indent(line) >= 4
        || REFERENCE.is_match(line.trim_start_matches(' '))
        || paragraph == Paragraph::Uncertain
    {
        Paragraph::Uncertain
    } else {
        Paragraph::Open
    };
    out.push((
        State::Prose(after),
        None,
        !container && indent(line) < 4 && out.len() == before,
    ));
}

fn unparsed_block(line: &str, mut paragraph: Paragraph) -> bool {
    let (masked, _) = mask_spans(line);
    let mut line = masked.as_ref();
    loop {
        if REFERENCE.is_match(line.trim_start_matches(' '))
            || line.contains('<')
                && Html::opens(line, paragraph).is_none()
                && !HTML_TAG.is_match(line)
        {
            return true;
        }
        let Some(prefix) = CONTAINER.find(line) else {
            return false;
        };
        line = &line[prefix.end()..];
        paragraph = Paragraph::Closed;
    }
}

#[derive(Default)]
struct LineSafety {
    inline: bool,
    possible_code: bool,
}

/// Intersect closed fences across plausible parses. An open fence contributes no bits at EOF.
fn fences(lines: &[&str]) -> (BigUint, usize, Vec<LineSafety>) {
    let mut states = HashMap::from([(START, BigUint::default())]);
    let mut safety = Vec::with_capacity(lines.len());
    let mut unresolved = lines.len();
    let mut transitions = Vec::new();
    for (number, line) in lines.iter().enumerate() {
        let line = expand_tabs(strip_eol(line));
        let mut entry = LineSafety {
            inline: true,
            possible_code: indent(&line) >= 4,
        };
        let mut next = HashMap::new();
        for (state, masked) in states {
            if let State::Prose(paragraph) = state {
                if unresolved > number && unparsed_block(&line, paragraph) {
                    unresolved = number;
                }
            } else {
                entry.possible_code = true;
            }
            steps(state, &line, number, &mut transitions);
            let mut masked = Some(masked);
            let count = transitions.len();
            for (index, (after, start, inline)) in transitions.drain(..).enumerate() {
                entry.possible_code |= !matches!(after, State::Prose(_));
                entry.inline &= inline;
                let mut mask = if index + 1 == count {
                    masked.take().unwrap()
                } else {
                    masked.as_ref().unwrap().clone()
                };
                if let Some(start) = start {
                    for bit in start..=number {
                        mask.set_bit(bit as u64, true);
                    }
                }
                match next.entry(after) {
                    Entry::Occupied(mut entry) => *entry.get_mut() &= mask,
                    Entry::Vacant(entry) => {
                        entry.insert(mask);
                    }
                }
            }
        }
        states = next;
        safety.push(entry);
    }
    let certain = states
        .into_values()
        .reduce(|left, right| left & right)
        .unwrap_or_default();
    (certain, unresolved, safety)
}

fn mask_spans(line: &str) -> (std::borrow::Cow<'_, str>, bool) {
    let mut ticks = TICKS.find_iter(line);
    let mut masked = String::new();
    let mut position = 0;
    let unresolved = loop {
        let opening = ticks.next();
        if line[position..]
            .find('<')
            .is_some_and(|html| opening.is_none_or(|m| position + html < m.start()))
        {
            break true;
        }
        let Some(opening) = opening else { break false };
        if opening.start() > 0 && line.as_bytes()[opening.start() - 1] == b'\\' {
            break true;
        }
        let Some(closing) = ticks.find(|tick| tick.len() == opening.len()) else {
            break true;
        };
        masked.push_str(&line[position..opening.start()]);
        masked.extend(std::iter::repeat_n(
            ' ',
            line[opening.start()..closing.end()].chars().count(),
        ));
        position = closing.end();
    };
    if position == 0 {
        (line.into(), unresolved)
    } else {
        masked.push_str(&line[position..]);
        (masked.into(), unresolved)
    }
}

pub(super) struct Link {
    pub line: usize,
    pub target: String,
    pub raw: String,
    pub certain: bool,
}

pub(super) fn wikilinks(text: &str) -> Vec<Link> {
    let lines: Vec<_> = text.split('\n').collect();
    let (fenced, uncertain_from, safety) = fences(&lines);
    let mut links = Vec::new();
    let mut uncertain = false;
    for (number, (line, safety)) in lines.into_iter().zip(safety).enumerate() {
        if blank(strip_eol(line)) {
            uncertain = false;
        }
        if number < uncertain_from && fenced.bit(number as u64) {
            continue;
        }
        let certain = !uncertain
            && !safety.possible_code
            && number < uncertain_from
            && !line.starts_with([' ', '\t'])
            && !line.contains(['<', '`', '\t'])
            && !CONTAINER.is_match(line)
            && !HEADING.is_match(line)
            && !REFERENCE.is_match(line);
        let (masked, unresolved) = mask_spans(line);
        let visible = if safety.inline && !uncertain {
            &*masked
        } else {
            line
        };
        uncertain |= unresolved;
        for link in LINK.captures_iter(visible) {
            let target = link[1].split('|').next().unwrap();
            let target = target.strip_suffix('\\').unwrap_or(target);
            let target = target
                .split('#')
                .next()
                .unwrap()
                .trim_matches(crate::intent::python_space);
            if !target.is_empty() {
                let raw = link.get(0).unwrap();
                links.push(Link {
                    line: number + 1,
                    target: target.to_owned(),
                    raw: raw.as_str().to_owned(),
                    certain,
                });
            }
        }
    }
    links
}
