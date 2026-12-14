use std::{
    io::Write,
    process::{Command, Stdio},
};

use serde::Serialize;
use serde_json::{Value, json};

#[path = "../src/project_tools/wiki_semantic_passage.rs"]
mod wiki_semantic_passage;
use wiki_semantic_passage::{find_passage, note_lines, snippet, unmatched_snippet};

const DEFAULT_LIMIT: isize = 240;
const LINE_CASES: &[(&str, &[&str])] = &[
    ("", &[""]),
    ("\n", &["", ""]),
    ("\r\n \t\r\n", &["", " \t", ""]),
    ("a\rinside\r\n끝\r\r", &["a\rinside", "끝\r"]),
    ("a\r\r\nb\n", &["a\r", "b", ""]),
    (
        "a\u{85}\u{2028}\u{2029}\u{1c}b",
        &["a\u{85}\u{2028}\u{2029}\u{1c}b"],
    ),
];

type Location = Option<(usize, usize)>;
const SEVEN_ANCHORS: &str = "missing anchor 1\nmissing anchor 2\nmissing anchor 3\nmissing anchor 4\nmissing anchor 5\nsixth anchor line\nseventh anchor line";
const PASSAGE_CASES: &[(&str, &str, Location)] = &[
    ("", "a substantial phrase", None),
    ("a substantial phrase", "\n\u{1c}\u{3000}\n ", None),
    ("한글", "\u{a0}한글", None),
    (
        " ## \r\nprefix 한글끝 tail",
        "\n##\n \u{1e}한글끝\u{3000} \n",
        Some((0, 2)),
    ),
    ("둘째줄", "첫째줄\n둘째줄", None),
    (
        "short\nsome substantial text",
        "short\nmissing anchor line",
        None,
    ),
    ("01234567890", "01234567890\nmissing anchor line", None),
    (
        "012345678901",
        "012345678901\nmissing anchor line",
        Some((0, 2)),
    ),
    (
        "a repeated anchor\nnoise\nnoise\n \u{1c}#\n\u{3000}a repeated anchor tail\r\n\nsecond anchor appears",
        "\u{85}\n#\na repeated anchor\n\nsecond anchor appears\n\u{3000}\n",
        Some((3, 4)),
    ),
    (
        "a repeated anchor\nnoise\nsecond anchor appears\na repeated anchor",
        "a repeated anchor\nsecond anchor appears",
        Some((0, 2)),
    ),
    (
        "\u{3000}#\r\n\u{85}\r\nsome substantial text",
        "\n#\n\nsome substantial text\n",
        Some((0, 3)),
    ),
    (
        "first\nsome substantial text\n#\nsome substantial text",
        "#\nsome substantial text",
        Some((1, 1)),
    ),
    (
        "note intro\npresent anchor at end",
        "missing anchor line\npresent anchor at end\ntrailing chunk line",
        Some((1, 2)),
    ),
    ("anchor at end", "#\n##\nanchor at end", Some((0, 1))),
    ("abc def\rghijkl", "abc def\rghijkl", Some((0, 1))),
    ("plain long line", "PLAIN long line", None),
    ("sixth anchor line", SEVEN_ANCHORS, Some((0, 2))),
    ("seventh anchor line", SEVEN_ANCHORS, None),
];

fn anchor_boundaries() -> [(String, String, Location); 2] {
    let prefix = "가".repeat(79);
    [
        (
            format!("> {prefix}나다"),
            format!("{prefix}나라"),
            Some((0, 1)),
        ),
        (format!("> {prefix}나다"), format!("{prefix}다라"), None),
    ]
}

const LINE_WINDOW: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm";
const WHITESPACE: &str = "한\u{1c}국\u{1d}😀\u{1e}a\u{1f}b\u{85}c\u{a0}d\u{1680}e\u{2000}f\u{200a}g\u{2028}h\u{2029}i\u{202f}j\u{205f}k\u{3000}l\u{200b}m\u{feff}";
const NORMALIZED: &str = "한 국 😀 a b c d e f g h i j k l\u{200b}m\u{feff}";

#[derive(Clone, Copy, Debug, Serialize)]
struct Input<'a> {
    note: &'a str,
    passage: &'a str,
    index: usize,
    limit: isize,
}

impl<'a> Input<'a> {
    const fn new(note: &'a str, passage: &'a str, index: usize, limit: isize) -> Self {
        Self {
            note,
            passage,
            index,
            limit,
        }
    }
}

const SNIPPET_CASES: &[(Input<'static>, &str, &str)] = &[
    (Input::new("", " \r\n\u{a0}", 0, DEFAULT_LIMIT), "", ""),
    (
        Input::new(WHITESPACE, WHITESPACE, 0, DEFAULT_LIMIT),
        NORMALIZED,
        NORMALIZED,
    ),
    (
        Input::new(
            " \nme\r\nyou\rthem\t ",
            " other\twords\r\nhere ",
            1,
            DEFAULT_LIMIT,
        ),
        "me you them",
        "other words here",
    ),
    (
        Input::new(LINE_WINDOW, "a", 0, DEFAULT_LIMIT),
        "a b c d e f g h i j k l",
        "a",
    ),
    (
        Input::new(LINE_WINDOW, "a", 1, DEFAULT_LIMIT),
        "b c d e f g h i j k l m",
        "a",
    ),
    (
        Input::new("start\n\n\n\n\n\n\n\n\n\n\n\nend", "", 0, DEFAULT_LIMIT),
        "start",
        "",
    ),
    (Input::new(LINE_WINDOW, "", 12, DEFAULT_LIMIT), "m", ""),
    (Input::new(LINE_WINDOW, "", 13, DEFAULT_LIMIT), "", ""),
    (
        Input::new(LINE_WINDOW, "", usize::MAX, DEFAULT_LIMIT),
        "",
        "",
    ),
    (Input::new("ab\ncd", "ab\ncd", 0, 2), "ab", "ab"),
    (Input::new("ab\ncd", "ab\ncd", 0, 3), "ab…", "ab "),
    (Input::new("ab\ncd", "ab\ncd", 0, 4), "ab…", "ab c"),
    (
        Input::new("가😀 e\u{301}", "가😀 e\u{301}", 0, 4),
        "가😀…",
        "가😀 e",
    ),
    (
        Input::new("e\u{301} 긴", "e\u{301} 긴", 0, 2),
        "e…",
        "e\u{301}",
    ),
    (Input::new("한글", "한글", 0, 1), "…", "한"),
    (Input::new("한국  새", "한국  새", 0, 0), "한국…", ""),
    (Input::new("한국  새", "한국  새", 0, -1), "한국…", "한국 "),
    (Input::new("\n한국", "한국", 0, -1), "…", "한"),
    (Input::new("한", "한", 0, isize::MIN), "…", ""),
];

#[test]
fn note_lines_preserve_lf_boundaries_and_remove_one_cr() {
    for &(note, expected) in LINE_CASES {
        assert_eq!(note_lines(note), expected, "{note:?}");
    }
}

#[test]
fn passages_use_ordered_anchors_and_matching_leading_lines() {
    for &(note, passage, expected) in PASSAGE_CASES {
        assert_eq!(
            find_passage(&note_lines(note), passage),
            expected,
            "{passage:?}"
        );
    }
    for (note, passage, expected) in anchor_boundaries() {
        assert_eq!(
            find_passage(&note_lines(&note), &passage),
            expected,
            "{passage:?}"
        );
    }
}

#[test]
fn snippets_match_word_line_and_character_boundaries() {
    for &(input, matched, unmatched) in SNIPPET_CASES {
        assert_eq!(
            snippet(&note_lines(input.note), input.index, input.limit),
            matched,
            "{input:?}"
        );
        assert_eq!(
            unmatched_snippet(input.passage, input.limit),
            unmatched,
            "{input:?}"
        );
    }
}

fn observe(input: Input<'_>) -> Value {
    let lines = note_lines(input.note);
    json!([input, {
        "lines": lines,
        "found": find_passage(&lines, input.passage),
        "snippet": snippet(&lines, input.index, input.limit),
        "unmatched": unmatched_snippet(input.passage, input.limit)
    }])
}

#[test]
#[ignore = "requires CPython 3.14 and the pinned OAH_WIKI_PASSAGE_ORACLE checkout"]
fn fixed_and_generated_cases_match_pinned_python() {
    let checkout = std::env::var_os("OAH_WIKI_PASSAGE_ORACLE").expect("set the oracle checkout");
    let mut replay: Vec<_> = LINE_CASES
        .iter()
        .map(|(note, _)| Input::new(note, "", 0, DEFAULT_LIMIT))
        .chain(
            PASSAGE_CASES
                .iter()
                .map(|(note, passage, _)| Input::new(note, passage, 0, DEFAULT_LIMIT)),
        )
        .chain(SNIPPET_CASES.iter().map(|&(input, _, _)| input))
        .map(observe)
        .collect();
    for (note, passage, _) in anchor_boundaries() {
        replay.push(observe(Input::new(&note, &passage, 0, DEFAULT_LIMIT)));
    }
    for width in [0, 1, 2, 3, 11, 12, 13, 79, 80, 81, 239, 240, 241] {
        for glyph in ["x", "한", "🦀", "e\u{301}"] {
            let repeated = glyph.repeat(width);
            let passage = format!("\u{1d}\n##\n\u{a0}{repeated}\u{3000}\naligning anchor line\n\n");
            for ending in ["\n", "\r\n"] {
                let note = [
                    "##",
                    &repeated,
                    "line between",
                    "##",
                    &repeated,
                    "aligning anchor line",
                    "last\rinside",
                    "",
                ]
                .join(ending);
                for (index, limit) in [
                    (0, 0),
                    (0, 1),
                    (1, 2),
                    (1, 11),
                    (4, 12),
                    (4, 13),
                    (4, 239),
                    (4, 240),
                    (4, 241),
                    (6, 240),
                    (7, -2),
                    (8, 1),
                ] {
                    replay.push(observe(Input::new(&note, &passage, index, limit)));
                }
            }
        }
    }

    let mut python = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(checkout)
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").expect("python3.14 on PATH"),
        )
        .stdin(Stdio::piped())
        .spawn()
        .expect("start the pinned Python replay");
    let input = python
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&replay).unwrap());
    let status = python.wait().unwrap();
    assert!(status.success(), "passage replay exited with {status}");
    input.unwrap();
}

const ORACLE: &str = r#"
import ast
from collections.abc import Sequence
from dataclasses import dataclass
import json
import subprocess
import sys

release = 'a02ace8a61a86562eced2d32a093739584f47150'
source = 'src/oah/project_tools_wiki_index.py'
markdown = 'src/oah/wiki/markdown.py'

def git(*args):
    return subprocess.check_output(
        ['git', '--no-replace-objects', '--no-optional-locks', '-C', sys.argv[1], *args]
    )

def tree(path):
    return ast.parse(git('show', f'{release}:{path}'), filename=path)

def load_defs(module, path, *names):
    definitions = [node for node in module.body if getattr(node, 'name', None) in names]
    assert {node.name for node in definitions} == set(names)
    exec(compile(ast.Module(body=definitions, type_ignores=[]), path, 'exec'), globals())

assert git('rev-parse', 'HEAD').decode().strip() == release
assert (sys.implementation.name, sys.version_info[:2]) == ('cpython', (3, 14))
load_defs(tree(markdown), markdown, 'strip_eol')
module = tree(source)
load_defs(module, source, 'Limits', '_note_lines', '_find_passage', '_snippet')
assert Limits().snippet_chars == 240
answer = next(node for node in module.body if isinstance(node, ast.FunctionDef) and node.name == '_answer')
[snippet] = [
    value for node in ast.walk(answer) if isinstance(node, ast.Dict)
    for key, value in zip(node.keys, node.values)
    if isinstance(key, ast.Constant) and key.value == 'snippet'
]
unmatched = compile(ast.Expression(snippet.orelse), source, 'eval')

fixtures = json.load(sys.stdin)
for number, (case, rust) in enumerate(fixtures):
    lines = _note_lines(case['note'])
    passage = case['passage']
    limits = Limits(snippet_chars=case['limit'])
    found = _find_passage(lines, passage)
    expected = {
        'lines': lines,
        'found': list(found) if found is not None else None,
        'snippet': _snippet(lines, case['index'], limits.snippet_chars),
        'unmatched': eval(unmatched, globals(), {'passage': passage, 'limits': limits}),
    }
    assert rust == expected, (number, case, rust, expected)
print(f'{len(fixtures)} passage fixtures match {release}')
"#;
