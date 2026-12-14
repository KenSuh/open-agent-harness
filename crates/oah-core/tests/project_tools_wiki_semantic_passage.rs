use std::{
    io::Write,
    process::{Command, Stdio},
};

use serde::Serialize;
use serde_json::{Value, json};

#[path = "../src/project_tools/wiki_semantic_passage.rs"]
mod wiki_semantic_passage;
use wiki_semantic_passage::{
    Heading, UnsupportedTitle, best_line, find_passage, heading_at, note_lines, outline,
    query_terms, snippet, title, unmatched_snippet,
};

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

const OUTLINE_CASES: &[(&str, usize, &[Heading<'static>])] = &[
    ("", 0, &[]),
    ("\u{a0}\n\t\u{1c}\r\n", 0, &[]),
    ("---\n---", 1, &[]),
    ("---\n...\n\t\u{1d}\r\n", 2, &[]),
    (
        "\u{feff}\u{feff}---\u{a0}\r\nnot yaml\r\n# Hidden\r\n...\u{1d}\r\n\u{3000}\r\n### Body ###\r\n",
        5,
        &[(5, 3, "Body")],
    ),
    ("---\n# Visible\n ---\n\u{feff}...", 0, &[(1, 1, "Visible")]),
    (" ---\n# Visible\n...", 0, &[(1, 1, "Visible")]),
    ("\u{feff}# No\n# Yes", 0, &[(1, 1, "Yes")]),
    (
        "````rust\n# Hidden\n```\n~~~\n````\u{a0}\n  ````\t\r\r\n# Visible",
        0,
        &[(6, 1, "Visible")],
    ),
    (
        "```lang `bad`\n    ~~~\n\t```\n- ~~~\n> ```\n  # Visible\n~~~meta `tick`\n# Hidden\n   ~~~~ \t\n## Again",
        0,
        &[(5, 1, "Visible"), (9, 2, "Again")],
    ),
    (
        "\n#\u{a0}no\n# \u{a0}\n## \t ###\n   ###\t한#\t##\t\n###### A ###\r\r\n####### no\n    # no\n\t# no\n- # no\n> # no",
        1,
        &[(2, 1, "\u{a0}"), (4, 3, "한#"), (5, 6, "A ###\r")],
    ),
];

type TitleCase<S> = (S, S, Result<S, UnsupportedTitle>);
const TITLE_PATH: &str = "wiki/report.v2.md";
const TITLE_CASES: &[TitleCase<&str>] = &[
    (
        TITLE_PATH,
        "\u{feff}\u{feff}---\u{a0}\r\ntitle \t:\t한국어  메모   # comment\r\n...\u{1f}\r\n# Body",
        Ok("한국어  메모"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: first\ntitle: last\nTitle: separate\n---\n# Body",
        Ok("last"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: first\ntitle: [last]\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: [first]\n- continued\ntitle: last\n---\n# Body",
        Ok("last"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: first\ntitle:\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: first\nother:value\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\ntitle:\"adjacent\"\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\ntitle:\u{a0}non-ascii separator\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\ntitle :\tdeclared\n_other.한²: yes\nkey\u{1c89}\u{11f04}: yes\n---",
        Ok("declared"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: declared\n한글: invalid start\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: declared\nkey\u{345}: combining mark\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: declared\nkey\u{16ea0}: outside Unicode 16\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: kept\n\tbogus:adjacent\n  title: ignored\n\t- ignored\n\u{3000}# comment\n---",
        Ok("kept"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: a#part\u{a0}#also-part\t# comment\n---",
        Ok("a#part\u{a0}#also-part"),
    ),
    (TITLE_PATH, "---\ntitle: #keep\n---", Ok("#keep")),
    (
        TITLE_PATH,
        "---\ntitle: ' \u{a0}It''s  here # literally\u{1c} '\n---",
        Ok("It's  here # literally"),
    ),
    (
        TITLE_PATH,
        concat!(
            "---\ntitle: ",
            r#""\t\uD55C\uAE00\/\"🦀\"\b\f\nline\r""#,
            "\n---"
        ),
        Ok("한글/\"🦀\"\x08\x0c\nline"),
    ),
    (TITLE_PATH, "---\ntitle: \"\\ud83e\\udd80\"\n---", Ok("🦀")),
    (
        TITLE_PATH,
        "---\ntitle: \"quoted\" # trailer\n---",
        Ok("quoted\" # trailer"),
    ),
    (TITLE_PATH, "---\ntitle: \"a\\n\tb\"\n---", Ok("a\\n\tb")),
    (
        TITLE_PATH,
        "---\ntitle: \"\\ud800\\q\"\n---",
        Ok(r"\ud800\q"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: \"\\ud800\" # trailer\n---",
        Ok(r#"\ud800" # trailer"#),
    ),
    (
        TITLE_PATH,
        "---\ntitle: \"\\ud800\"\n---\n# Body",
        Err(UnsupportedTitle::LoneSurrogate),
    ),
    (
        TITLE_PATH,
        "---\ntitle: \"\\udfff\"\n---",
        Err(UnsupportedTitle::LoneSurrogate),
    ),
    (
        TITLE_PATH,
        "---\ntitle: \"\\ud800\"\ntitle: kept\nother: \"\\udfff\"\n---",
        Ok("kept"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: \"\\ud800\"\nmalformed\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: [\"\\ud800\", 'two, parts']\n---\n# Body",
        Ok("Body"),
    ),
    (TITLE_PATH, "---\ntitle: [one] # comment\n---", Ok("[one]")),
    (
        TITLE_PATH,
        "---\ntitle:\n- first\n\t- \"\\ud800\"\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\nother: ''\n-\ntitle: kept\n---",
        Ok("kept"),
    ),
    (
        TITLE_PATH,
        "---\nother: \"\"\"\n- item\ntitle: kept\n---",
        Ok("kept"),
    ),
    (
        TITLE_PATH,
        "---\nother: \" \"\n- item\ntitle: discarded\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\nother:\n-item\ntitle: discarded\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\n- before any key\ntitle: discarded\n---\n# Body",
        Ok("Body"),
    ),
    (
        TITLE_PATH,
        "---\ntitle: \"\\u001c\\t\\u3000\"\n...\n~~~\n# Fenced\n~~~\n## H2\n# \u{a0}한글 \u{a0} ###\n# Second",
        Ok("\u{a0}한글 \u{a0}"),
    ),
    (
        TITLE_PATH,
        "---\n# Visible in unclosed frontmatter\n ...\n",
        Ok("Visible in unclosed frontmatter"),
    ),
    (TITLE_PATH, "---\ntitle: unclosed\n", Ok("report.v2")),
    (TITLE_PATH, "# \u{a0}", Ok("\u{a0}")),
    (TITLE_PATH, "~~~\n# Fenced\n~~~\n## Body", Ok("report.v2")),
    ("wiki/.private.md", "## Body", Ok(".private")),
    ("wiki/.md", "", Ok(".md")),
    ("wiki/...md", "", Ok("...md")),
    ("wiki/ 한글 ..MD", "", Ok(" 한글 .")),
];

fn title_boundaries() -> Vec<TitleCase<String>> {
    let mut cases = Vec::new();
    for width in [199, 200, 201] {
        let text: String = "한🦀e\u{301}".chars().cycle().take(width).collect();
        let expected: String = text.chars().take(200).collect();
        cases.extend([
            (
                TITLE_PATH.to_owned(),
                format!("---\ntitle: \"\\t{text}\\n\"\n---\n# Body"),
                Ok(expected.clone()),
            ),
            (
                TITLE_PATH.to_owned(),
                format!("# {text} ###"),
                Ok(expected.clone()),
            ),
            (format!("wiki/{text}.md"), String::new(), Ok(expected)),
        ]);
    }

    for count in [198, 199, 200] {
        let prefix = "한".repeat(count);
        let expected = match count {
            198 => Err(UnsupportedTitle::LoneSurrogate),
            199 => Ok(format!("{prefix} ")),
            _ => Ok(prefix.clone()),
        };
        cases.push((
            TITLE_PATH.to_owned(),
            format!("---\ntitle: \"\\t{prefix} \\ud800\"\n---\n# Body"),
            expected,
        ));
    }
    cases
}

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

const MANY_TERMS: &str = "aa ab ac ad ae af ag ah ai aj ak al am an ao A aA ap aq";
const QUERY_CASES: &[(&str, &[&str])] = &[
    ("", &[]),
    (
        "ß SS ﬃ FFI İ i\u{307} ẞ 한 🦀 🦀🦀",
        &["ss", "ffi", "i\u{307}", "🦀🦀"],
    ),
    (
        "한글\u{1c}WoRD\u{1d}ςσ\u{1e}Москва\u{1f}한글\u{3000}도구\u{a0}ÅÉ",
        &["한글", "word", "σσ", "москва", "도구", "åé"],
    ),
    (
        "Éx E\u{301}X Ab\u{200b}Cd \u{1c89}한 \u{1c8a}한",
        &["éx", "e\u{301}x", "ab\u{200b}cd", "\u{1c8a}한"],
    ),
    (
        MANY_TERMS,
        &[
            "aa", "ab", "ac", "ad", "ae", "af", "ag", "ah", "ai", "aj", "ak", "al", "am", "an",
            "ao", "ap",
        ],
    ),
];

type QueryLineInput<'a> = (&'a str, &'a [&'a str], usize, usize);
const RANKING_QUERY: &str = "한글 Straße WELT";
const RANKED_LINES: &[&str] = &[
    "한글 Straße WELT",
    "noise",
    "WELTanschauung",
    "prefixSTRASSEsuffix 한글한글",
    "STRASSE 한글",
    "한글 STRASSE WELT",
];
const BEST_LINE_CASES: &[(QueryLineInput<'static>, usize)] = &[
    ((RANKING_QUERY, RANKED_LINES, 1, 4), 3),
    ((RANKING_QUERY, RANKED_LINES, 3, 2), 3),
    ((RANKING_QUERY, RANKED_LINES, 1, usize::MAX), 5),
    ((RANKING_QUERY, RANKED_LINES, 1, 0), 1),
    ((RANKING_QUERY, RANKED_LINES, 6, usize::MAX), 6),
    (
        (RANKING_QUERY, RANKED_LINES, usize::MAX, usize::MAX),
        usize::MAX,
    ),
    ((RANKING_QUERY, &[], 0, 2), 0),
    (("missing", RANKED_LINES, 2, 4), 2),
    (("한 ?", RANKED_LINES, 1, 4), 1),
    (("aa bb", &["aaa aa aa", "aabb", "bb aa"], 0, 3), 1),
    ((MANY_TERMS, &["aq AQ aq", "ap"], 0, 2), 1),
    (
        ("\u{1c89}한", &["noise", "prefix\u{1c8a}한suffix"], 0, 2),
        1,
    ),
];

#[test]
fn note_lines_preserve_lf_boundaries_and_remove_one_cr() {
    for &(note, expected) in LINE_CASES {
        assert_eq!(note_lines(note), expected, "{note:?}");
    }
}

#[test]
fn outline_tracks_body_and_captures_headings_outside_fences() {
    for &(note, start, headings) in OUTLINE_CASES {
        assert_eq!(
            outline(&note_lines(note)),
            (start, headings.to_vec()),
            "{note:?}"
        );
    }
}

#[test]
fn heading_at_keeps_the_nearest_heading_and_limits_unicode_scalars() {
    let prefix = format!("{}e", "🦀".repeat(199));
    let note = format!("\n# {prefix}\u{301}!\n## Next");
    let (_, headings) = outline(&note_lines(&note));
    assert_eq!(headings[0].2, format!("{prefix}\u{301}!"));
    assert_eq!(heading_at(&headings, 0), "");
    assert_eq!(heading_at(&headings, 1), prefix);
    assert_eq!(heading_at(&headings, 2), "Next");
    assert_eq!(heading_at(&headings, 3), "Next");
}

fn display_title(path: &str, note: &str) -> Result<String, UnsupportedTitle> {
    let lines = note_lines(note);
    let (_, headings) = outline(&lines);
    title(path, &lines, &headings)
}

#[test]
fn display_title_applies_the_wiki_frontmatter_and_posix_fallbacks() {
    for &(path, note, expected) in TITLE_CASES {
        assert_eq!(
            display_title(path, note),
            expected.map(str::to_owned),
            "{path:?} {note:?}"
        );
    }
}

#[test]
fn display_title_slices_scalars_and_only_reports_surrogates_in_the_result() {
    for (path, note, expected) in title_boundaries() {
        assert_eq!(display_title(&path, &note), expected, "{path:?} {note:?}");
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

#[test]
fn query_terms_fold_before_splitting_filtering_and_deduplicating() {
    assert_eq!(caseless::UNICODE_VERSION, (16, 0, 0));
    for &(query, expected) in QUERY_CASES {
        assert_eq!(query_terms(query), expected, "{query:?}");
    }
}

#[test]
fn best_line_counts_substrings_and_keeps_the_first_highest_score() {
    for &(input @ (query, lines, first, length), expected) in BEST_LINE_CASES {
        assert_eq!(
            best_line(lines, first, length, &query_terms(query)),
            expected,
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

fn observe_query_lines(input @ (query, lines, first, length): QueryLineInput<'_>) -> Value {
    let terms = query_terms(query);
    let index = best_line(lines, first, length, &terms);
    json!([input, [terms, index]])
}

fn query_line_replay() -> Vec<Value> {
    let mut replay: Vec<_> = QUERY_CASES
        .iter()
        .map(|&(query, _)| observe_query_lines((query, &[], 0, 0)))
        .chain(
            BEST_LINE_CASES
                .iter()
                .map(|&(input, _)| observe_query_lines(input)),
        )
        .collect();
    for (token, equivalent) in [
        ("ß", "SS"),
        ("ﬃ", "FFI"),
        ("İ", "i\u{307}"),
        ("Σς", "σΣ"),
        ("한글", "한글"),
        ("Мир", "МИР"),
        ("\u{1c89}한", "\u{1c8a}한"),
        ("🦀X", "🦀x"),
    ] {
        let infix_match = format!("prefix{equivalent}suffix");
        let more_matches = format!("{token} {token} term00 term14 term15 term16");
        let lines = [
            "term00 term01 term02",
            "noise",
            &infix_match,
            &more_matches,
            &more_matches,
            "",
        ];
        for separator in [" ", "\u{1d}", "\u{3000}"] {
            for count in [0, 1, 14, 15, 16, 17] {
                let extra: Vec<_> = (0..count).map(|i| format!("term{i:02}")).collect();
                let query = format!(
                    "{token}{separator}{equivalent}{separator}{}",
                    extra.join(separator)
                );
                for (first, length) in [
                    (0, 0),
                    (1, 1),
                    (1, 2),
                    (1, 3),
                    (3, 2),
                    (3, usize::MAX),
                    (lines.len(), usize::MAX),
                ] {
                    replay.push(observe_query_lines((&query, &lines, first, length)));
                }
            }
        }
    }
    replay
}

fn observe_outline(note: &str) -> Value {
    let lines = note_lines(note);
    let (start, headings) = outline(&lines);
    let nearest: Vec<_> = (0..=lines.len())
        .map(|index| heading_at(&headings, index))
        .collect();
    json!([note, [start, headings, nearest]])
}

fn outline_replay() -> Vec<Value> {
    let mut replay: Vec<_> = OUTLINE_CASES
        .iter()
        .map(|(note, _, _)| observe_outline(note))
        .collect();
    for ending in ["\n", "\r\n"] {
        for open in [
            "---",
            "\u{feff}\u{feff}---\u{1f}",
            " ---",
            "\u{feff} ---",
            "---\rjunk",
            "--- # header",
        ] {
            for close in [
                "---",
                "...\u{85}",
                "\u{feff}...",
                " ---",
                "---\rcontent",
                "---\r",
                "...\t\u{3000}",
            ] {
                let note = [
                    open,
                    "not yaml",
                    "# Hidden?",
                    close,
                    "\u{202f}\u{1e}",
                    "### Body",
                ]
                .join(ending);
                replay.push(observe_outline(&note));
            }
        }
        for mark in ["`", "~"] {
            for width in [2, 3, 4] {
                let run = mark.repeat(width);
                let longer = mark.repeat(width + 1);
                for indent in ["", "   ", "    ", " \t"] {
                    for info in ["", "info `tick`", "a\rb"] {
                        let note = [
                            "# Before",
                            &format!("{indent}{run}{info}"),
                            "## After opener",
                            &format!("    {longer}"),
                            &format!("{run}\u{a0}"),
                            "### After suffix",
                            &format!(" {longer}\t"),
                            "#### After closer",
                        ]
                        .join(ending);
                        replay.push(observe_outline(&note));
                    }
                }
            }
        }
        for level in 0..=7 {
            let hashes = "#".repeat(level);
            for indent in ["", "   ", "    ", "\t"] {
                for separator in ["", " ", "\t", "\u{202f}"] {
                    let prefix = format!("{indent}{hashes}{separator}");
                    let note = [
                        "# Before",
                        &format!("{prefix}한#"),
                        &format!("{prefix}한# #\t"),
                        &format!("{prefix}한 \u{a0}##\t"),
                        &format!("{prefix}한 ###\r\r"),
                    ]
                    .join(ending);
                    replay.push(observe_outline(&note));
                }
            }
        }
        for width in [199, 200, 201] {
            let text: String = "🦀한e\u{301}".chars().cycle().take(width).collect();
            let note = ["", &format!("# {text} ###"), "## Adjacent", ""].join(ending);
            replay.push(observe_outline(&note));
        }
    }
    replay
}

fn observe_title(path: &str, note: &str) -> Value {
    let title = match display_title(path, note) {
        Ok(title) => json!(title),
        Err(UnsupportedTitle::LoneSurrogate) => json!({"unsupported": "lone surrogate"}),
    };
    json!([path, note, title])
}

fn title_replay() -> Vec<Value> {
    let mut replay: Vec<_> = TITLE_CASES
        .iter()
        .map(|&(path, note, _)| observe_title(path, note))
        .chain(
            title_boundaries()
                .iter()
                .map(|(path, note, _)| observe_title(path, note)),
        )
        .collect();
    for ending in ["\n", "\r\n"] {
        for assignment in [
            "title:",
            "title:\t[one, 'two, three']",
            "title:[one]",
            "title: ''",
            "title: \"\"\"",
            "title: \" \"",
            "title: \"\\ud800\"",
            "title: \"\\ud800\\udc00\"",
            "title: \"\\ud800\\ud801\\udc00\"",
            "title: \"\\ud8xz\"",
            "title: \"value\\n\"",
            "title: value # comment",
        ] {
            for following in [
                "-",
                "- item",
                "\t- item",
                "-adjacent",
                "related:ok",
                "related: ok",
                "# comment",
                "title: final",
            ] {
                let note = [
                    "\u{feff}---\t",
                    "title: previous",
                    assignment,
                    following,
                    "...\u{85}",
                    "~~~",
                    "# Fenced",
                    "~~~",
                    "# Body",
                ]
                .join(ending);
                replay.push(observe_title(TITLE_PATH, &note));
            }
        }
    }
    replay
}

fn non_ascii_key_characters() -> String {
    let mut line = String::new();
    (0x80..=0x10ffff)
        .filter_map(char::from_u32)
        .filter(|&ch| {
            line.clear();
            line.push('a');
            line.push(ch);
            line.push(':');
            let lines = ["---", "title: declared", &line, "---"];
            title(TITLE_PATH, &lines, &[]).unwrap() == "declared"
        })
        .collect()
}

#[test]
#[ignore = "requires CPython 3.14.4 and the pinned OAH_WIKI_PASSAGE_ORACLE checkout"]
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

    let fixtures = json!({
        "passages": replay,
        "query_lines": query_line_replay(),
        "outlines": outline_replay(),
        "titles": title_replay(),
        "non_ascii_key_characters": non_ascii_key_characters(),
    });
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
        .write_all(&serde_json::to_vec(&fixtures).unwrap());
    let status = python.wait().unwrap();
    assert!(
        status.success(),
        "semantic wiki replay exited with {status}"
    );
    input.unwrap();
}

const ORACLE: &str = r#"
import ast
from collections.abc import Sequence
from dataclasses import dataclass
from itertools import zip_longest
import json
import pathlib
import re
import subprocess
import sys
import unicodedata

release = 'a02ace8a61a86562eced2d32a093739584f47150'
source = 'src/oah/project_tools_wiki_index.py'
markdown = 'src/oah/wiki/markdown.py'
notes = 'src/oah/wiki/notes.py'

def git(*args):
    return subprocess.check_output(
        ['git', '--no-replace-objects', '--no-optional-locks', '-C', sys.argv[1], *args]
    )

def tree(path):
    return ast.parse(git('show', f'{release}:{path}'), filename=path)

def load_defs(module, path, *names):
    definitions = {}
    for node in module.body:
        if isinstance(node, ast.Assign) and len(node.targets) == 1:
            name = getattr(node.targets[0], 'id', None)
        else:
            name = getattr(node, 'name', None)
        if name in names:
            definitions[name] = node
    assert definitions.keys() == set(names)
    exec(compile(ast.Module(body=list(definitions.values()), type_ignores=[]), path, 'exec'), globals())

assert git('rev-parse', 'HEAD').decode().strip() == release
assert (sys.implementation.name, sys.version_info[:3]) == ('cpython', (3, 14, 4))
assert unicodedata.unidata_version == '16.0.0'
load_defs(tree(markdown), markdown, 'strip_eol', 'FenceTracker', '_FENCE_OPEN')
load_defs(tree(notes), notes, '_KEY', '_ITEM', '_scalar', '_flow_list', 'frontmatter_span', 'parse_frontmatter')
module = tree(source)
load_defs(module, source, 'Limits', '_note_lines', '_find_passage', '_snippet', '_query_terms', '_best_line',
          '_HEADING', '_outline', '_heading_at', '_title')
assert Limits().snippet_chars == 240
answer = next(node for node in module.body if isinstance(node, ast.FunctionDef) and node.name == '_answer')
[snippet] = [
    value for node in ast.walk(answer) if isinstance(node, ast.Dict)
    for key, value in zip(node.keys, node.values)
    if isinstance(key, ast.Constant) and key.value == 'snippet'
]
unmatched = compile(ast.Expression(snippet.orelse), source, 'eval')

fixtures = json.load(sys.stdin)
passages = fixtures['passages']
for number, (case, rust) in enumerate(passages):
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
print(f'{len(passages)} passage fixtures match {release}')

queries = fixtures['query_lines']
for number, (case, rust) in enumerate(queries):
    query, lines, first, length = case
    terms = _query_terms(query)
    expected = [terms, _best_line(lines, first, length, terms)]
    assert rust == expected, (number, case, rust, expected)
print(f'{len(queries)} query and line fixtures match {release} (Unicode {unicodedata.unidata_version})')

outlines = fixtures['outlines']
lookups = 0
for number, (note, rust) in enumerate(outlines):
    lines = _note_lines(note)
    start, headings = _outline(lines)
    nearest = [_heading_at(headings, index) for index in range(len(lines) + 1)]
    expected = [start, [list(heading) for heading in headings], nearest]
    assert rust == expected, (number, note, rust, expected)
    lookups += len(nearest)
print(f'{len(outlines)} outline fixtures and {lookups} heading lookups match {release}')

titles = fixtures['titles']
unsupported = 0
for number, (path, note, rust) in enumerate(titles):
    lines = _note_lines(note)
    _, headings = _outline(lines)
    expected = _title(path, note, headings)
    if any(0xD800 <= ord(ch) <= 0xDFFF for ch in expected):
        expected = {'unsupported': 'lone surrogate'}
        unsupported += 1
    assert rust == expected, (number, path, note, rust, expected)
print(f'{len(titles)} title fixtures match {release} ({unsupported} lone-surrogate results)')

rust = fixtures['non_ascii_key_characters']
expected = ''.join(ch for ch in map(chr, range(0x80, 0x110000)) if _KEY.fullmatch(f'a{ch}:'))
assert rust == expected, next(pair for pair in zip_longest(rust, expected) if pair[0] != pair[1])
print(f'{len(expected)} accepted non-ASCII key characters match Unicode {unicodedata.unidata_version}')
"#;
