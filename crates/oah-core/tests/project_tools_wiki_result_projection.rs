use std::{
    collections::BTreeMap,
    io::Write,
    process::{Command, Stdio},
};

use serde::Serialize;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

#[path = "../src/project_tools/wiki_gbrain_results.rs"]
mod wiki_gbrain_results;
#[path = "../src/project_tools/wiki_mirror_content.rs"]
mod wiki_mirror_content;
#[path = "../src/project_tools/wiki_result_projection.rs"]
mod wiki_result_projection;
#[path = "../src/project_tools/wiki_semantic_passage.rs"]
mod wiki_semantic_passage;

use wiki_gbrain_results::CheckedManifest;
use wiki_mirror_content::verify_notes;
use wiki_result_projection::project;

const MAIN: &str = "docs/wiki/한국어.md";
const EMPTY: &str = "docs/wiki/empty.md";
const SURROGATE: &str = "docs/wiki/surrogate.md";
const SCORE: &str = "docs/wiki/scores.md";
const MAIN_NOTE: &str = "---\r\ntitle: 출처 제목\r\n...\r\n\u{1c} \r\n# Main ##\r\n## Section ###\r\nlong repeated anchor\r\n  결과 Straße\t\u{a0}\r\n## Other\r\nlong repeated anchor\r\n  unique following token   \r\n";

#[derive(Serialize)]
struct Fixture {
    label: String,
    manifest: Value,
    contents: BTreeMap<&'static str, String>,
    stdout: String,
    stderr: &'static str,
    query: &'static str,
    count: usize,
    snippet_chars: isize,
    current_lines: Vec<(&'static str, usize, &'static str)>,
}

fn fixture(
    label: impl Into<String>,
    stdout: String,
    notes: &[(&'static str, &str, &str)],
) -> Fixture {
    let entries: Vec<_> = notes
        .iter()
        .map(|(id, path, text)| {
            let mut hash = Sha1::new();
            hash.update(format!("blob {}\0", text.len()));
            hash.update(text.as_bytes());
            let oid: String = hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            json!({"id": id, "path": path, "oid": oid})
        })
        .collect();
    Fixture {
        label: label.into(),
        manifest: json!({"digest": "fixture", "source": {"object_format": "sha1"}, "entries": entries}),
        contents: notes
            .iter()
            .map(|&(id, _, text)| (id, text.to_owned()))
            .collect(),
        stdout,
        stderr: "",
        query: "결과\u{1e}STRASSE\u{a0}unique",
        count: 20,
        snippet_chars: 240,
        current_lines: Vec::new(),
    }
}

fn observe(fixture: &Fixture) -> Value {
    let manifest = CheckedManifest::check(&fixture.manifest, "fixture").unwrap();
    let resolved =
        match manifest.resolve(&fixture.stdout, fixture.stderr, "docs/wiki", |relative| {
            relative.starts_with("skip/")
        }) {
            Ok(resolved) => resolved,
            Err(error) => return json!({"resolver": error.code(), "calls": []}),
        };
    let verified =
        verify_notes(&resolved, |id| Ok(fixture.contents[id].as_bytes().to_vec())).unwrap();
    let mut calls = Vec::new();
    let answer = project(
        &resolved,
        &verified,
        fixture.query,
        fixture.count,
        fixture.snippet_chars,
        |path, index, line| {
            calls.push(json!([path, index, line]));
            fixture.current_lines.contains(&(path, index, line))
        },
    );
    match answer {
        Ok(answer) => json!({"answer": answer, "calls": calls}),
        Err(error) => json!({"unsupported": format!("{error:?}"), "calls": calls}),
    }
}

fn ordered_fixture() -> Fixture {
    let passage = "long repeated anchor\n결과 Straße";
    let stdout = json!({
        "results": [
            {"slug": "nested/main", "chunk_text": "\u{1c}\u{1f}\u{2003}", "snippet": passage,
             "text": "unique following token", "evidence": "keyword_exact", "score": 0.0078125},
            {"slug": "alias", "chunk_text": passage, "evidence": {"ignored": true}, "score": 0.99},
            {"slug": "empty", "snippet": "\u{a0}\u{1d}", "text": "없는\u{2003}passage",
             "evidence": "weak_semantic", "score": true},
            {"slug": "main", "chunk_text": "long repeated anchor\nunique following token",
             "snippet": passage, "evidence": "high_vector_match", "score": -0.0},
            {"slug": "main", "chunk_text": false, "snippet": "", "text": [], "content": "없어요\u{85}새 줄",
             "evidence": 1.5, "score": 0.0234375},
            {"slug": "main", "content": "other unmatched result", "evidence": "exact_title_match"},
            {"slug": "empty", "evidence": []},
            {"slug": "unknown", "evidence": []}, {"slug": "outside"}, {"slug": "skipped"}, null
        ],
        "degraded": [{}, ["한", true], "한".repeat(121), null, 1.25, false],
    });
    let mut case = fixture(
        "ordered hits",
        stdout.to_string(),
        &[
            ("main", MAIN, MAIN_NOTE),
            ("alias", MAIN, "alias bytes for the already read path"),
            ("empty", EMPTY, ""),
            ("outside", "docs/wiki-old/note.md", "outside"),
            ("skipped", "docs/wiki/skip/note.md", "excluded"),
        ],
    );
    case.stderr = "[gbrain degraded: first] [gbrain degraded: second] [gbrain degraded: capped]";
    case.current_lines = vec![(MAIN, 7, "  결과 Straße\t\u{a0}"), (EMPTY, 0, "")];
    case
}

const COUNTS: [usize; 6] = [0, 1, 3, 4, 5, usize::MAX];

#[test]
fn keeps_each_first_path_and_line_in_order_before_applying_count() {
    let mut case = ordered_fixture();
    let results = [
        json!({"path": MAIN, "title": "출처 제목", "heading": "Section", "line": 8, "located": true,
               "match": "strong", "current": true, "score": 0.007812,
               "snippet": "결과 Straße ## Other long repeated anchor unique following token"}),
        json!({"path": EMPTY, "title": "empty", "heading": "", "line": 1, "located": false,
               "match": "weak", "current": true, "score": null, "snippet": "없는 passage"}),
        json!({"path": MAIN, "title": "출처 제목", "heading": "Other", "line": 11, "located": true,
               "match": "strong", "current": false, "score": -0.0, "snippet": "unique following token"}),
        json!({"path": MAIN, "title": "출처 제목", "heading": "Main", "line": 5, "located": false,
               "match": null, "current": false, "score": 0.023438, "snippet": "없어요 새 줄"}),
    ];
    let calls = json!([
        [MAIN, 7, "  결과 Straße\t\u{a0}"],
        [EMPTY, 0, ""],
        [MAIN, 10, "  unique following token   "],
        [MAIN, 4, "# Main ##"],
    ]);
    for count in COUNTS {
        case.count = count;
        assert_eq!(
            observe(&case),
            json!({
                "answer": {"results": &results[..count.min(results.len())], "truncated": count < results.len(),
                           "dropped": 4, "degraded": ["{}", "['한', True]", "한".repeat(120), "None", "1.25", "False", "first", "second"]},
                "calls": calls,
            }),
            "count {count}"
        );
    }
}

const FINITE_SCORES: &[(Option<&str>, Option<f64>)] = &[
    (None, None),
    (Some("null"), None),
    (Some("true"), None),
    (Some("false"), None),
    (Some(r#""2.5""#), None),
    (Some("[0.1]"), None),
    (Some("{}"), None),
    (Some("-0"), Some(0.0)),
    (Some("-0.0"), Some(-0.0)),
    (Some("-0e0"), Some(-0.0)),
    (Some("-5e-324"), Some(-0.0)),
    (Some("-1e-9999"), Some(-0.0)),
    (Some("0.0000005"), Some(0.0)),
    (Some("5.000000000000001e-7"), Some(0.000001)),
    (Some("0.0078125"), Some(0.007812)),
    (Some("0.0234375"), Some(0.023438)),
    (Some("-0.0078125"), Some(-0.007812)),
    (Some("-0.0234375"), Some(-0.023438)),
    (Some("9007199254740993"), Some(9_007_199_254_740_992.0)),
    (
        Some("18446744073709551616"),
        Some(18_446_744_073_709_551_616.0),
    ),
    (
        Some("-9223372036854775809"),
        Some(-9_223_372_036_854_775_808.0),
    ),
    (
        Some("17976931348623155e292"),
        Some(f64::from_bits(f64::MAX.to_bits() - 1)),
    ),
    (Some("1.7976931348623157e308"), Some(f64::MAX)),
];

fn score_fixture<'a>(label: &str, scores: impl IntoIterator<Item = Option<&'a str>>) -> Fixture {
    let mut lines = Vec::new();
    let mut rows = Vec::new();
    for score in scores {
        let line = format!("fixture score line {:04}", lines.len());
        let mut row = format!(r#"{{"slug":"scores","text":"{line}""#);
        if let Some(score) = score {
            row.push_str(&format!(r#","score":{score}"#));
        }
        row.push('}');
        rows.push(row);
        lines.push(line);
    }
    let mut case = fixture(
        label,
        format!("[{}]", rows.join(",")),
        &[("scores", SCORE, &lines.join("\n"))],
    );
    case.count = lines.len();
    case.snippet_chars = 30;
    case
}

#[test]
fn compares_score_bits_including_negative_zero() {
    let case = score_fixture("finite scores", FINITE_SCORES.iter().map(|&(raw, _)| raw));
    let observation = observe(&case);
    let results = observation["answer"]["results"]
        .as_array()
        .expect("accepted scores");
    assert_eq!(results.len(), FINITE_SCORES.len());
    for (row, &(raw, wanted)) in results.iter().zip(FINITE_SCORES) {
        assert_eq!(
            row["score"].as_f64().map(f64::to_bits),
            wanted.map(f64::to_bits),
            "score token {raw:?}"
        );
    }
}

fn unhashable_evidence(evidence: Value) -> Fixture {
    let mut case = fixture(
        format!("unhashable evidence {evidence}"),
        json!([{"slug": "empty"}, {"slug": "empty", "evidence": evidence},
               {"slug": "main", "evidence": evidence}, {"slug": "later"}])
        .to_string(),
        &[
            ("main", MAIN, MAIN_NOTE),
            ("empty", EMPTY, ""),
            ("later", "docs/wiki/later.md", "Later note"),
        ],
    );
    case.count = 0;
    case
}

fn retained_surrogate() -> Fixture {
    fixture(
        "retained title surrogate",
        r#"[{"slug":"empty"},{"slug":"title"}]"#.into(),
        &[
            ("empty", EMPTY, ""),
            (
                "title",
                SURROGATE,
                "---\ntitle: \"\\ud800 kept\"\n---\n# Body",
            ),
        ],
    )
}

fn wire_cases() -> Vec<Fixture> {
    [
        (
            "finite score refused by resolver",
            "17976931348623158e292".to_owned(),
        ),
        (
            "nonfinite score admitted by resolver",
            "179769313486231581e291".into(),
        ),
        ("overflowing integer score", "9".repeat(310)),
        ("nonfinite literal score", "NaN".into()),
    ]
    .into_iter()
    .map(|(label, score)| {
        fixture(
            label,
            format!(r#"[{{"slug":"empty"}},{{"slug":"main","score":{score}}},{{"slug":"later"}}]"#),
            &[
                ("empty", EMPTY, ""),
                ("main", MAIN, MAIN_NOTE),
                ("later", "docs/wiki/later.md", "Later note"),
            ],
        )
    })
    .chain([fixture(
        "surrogate evidence on wire",
        r#"[{"slug":"empty","evidence":"\ud800"}]"#.into(),
        &[("empty", EMPTY, "")],
    )])
    .collect()
}

#[test]
fn refuses_incompatible_values_at_the_release_field_order() {
    for evidence in [json!([]), json!({})] {
        assert_eq!(
            observe(&unhashable_evidence(evidence)),
            json!({
                "unsupported": "UnhashableEvidence", "calls": [[EMPTY, 0, ""]],
            })
        );
    }
    assert_eq!(
        observe(&retained_surrogate()),
        json!({
            "unsupported": "Title(LoneSurrogate)", "calls": [[EMPTY, 0, ""]],
        })
    );
    for case in wire_cases() {
        let expected = if case.label == "nonfinite score admitted by resolver" {
            json!({"unsupported": "NonFiniteScore", "calls": [[EMPTY, 0, ""], [MAIN, 4, "# Main ##"]]})
        } else {
            json!({"resolver": "OAH_WIKI_INDEX_TOOL_FAILED", "calls": []})
        };
        assert_eq!(observe(&case), expected, "{}", case.label);
    }
}

fn fixed_replay() -> Vec<Fixture> {
    let mut cases: Vec<_> = COUNTS
        .into_iter()
        .map(|count| {
            let mut case = ordered_fixture();
            case.label = format!("{} count {count}", case.label);
            case.count = count;
            case
        })
        .collect();
    let duplicate_keys = concat!(
        r#"[{"slug":"empty","chunk_text":"ignored","chunk\u005ftext":"\u001c","content":"chosen","#,
        r#""score":12,"sc\u006fre":-0.0,"evidence":null,"evidenc\u0065":"exact_title_match"},"#,
        r#"{"slug":"main","evidence":false},{"slug":"title","evidence":"Weak_semantic"}]"#,
    );
    let clipped_title = format!("---\ntitle: \"{}\\udfff\"\n---\n# Body", "한".repeat(200));
    let mut all_dropped = fixture(
        "no verified rows",
        r#"{"results":[null,{"slug":"missing"}],"degraded":["kept"]}"#.into(),
        &[],
    );
    all_dropped.count = 0;
    cases.extend([
        score_fixture("finite scores", FINITE_SCORES.iter().map(|&(raw, _)| raw)),
        unhashable_evidence(json!([])),
        unhashable_evidence(json!({})),
        retained_surrogate(),
        all_dropped,
        fixture(
            "clipped title surrogate",
            r#"[{"slug":"title"}]"#.into(),
            &[("title", SURROGATE, &clipped_title)],
        ),
        fixture(
            "escaped duplicate keys and scalar evidence",
            duplicate_keys.into(),
            &[
                ("empty", EMPTY, ""),
                ("main", MAIN, MAIN_NOTE),
                ("title", SURROGATE, "# Body"),
            ],
        ),
    ]);
    let note = "common matching anchor\ncase choice \u{1c8a}x";
    let mut case = fixture(
        "Unicode 16 best line",
        json!([{"slug": "casefold", "content": note}]).to_string(),
        &[("casefold", "docs/wiki/casefold.md", note)],
    );
    case.query = "\u{1c89}X";
    cases.push(case);
    cases.extend(wire_cases());
    cases
}

fn generated_replay() -> Vec<Fixture> {
    let mut cases = Vec::new();
    for glyph in ["한글", "Straße", "🦀abc", "e\u{301}"] {
        for space in ["\u{1c}", "\u{a0}", "\u{2029}"] {
            for (count, limit) in [(0, 240), (1, 1), (2, -2), (3, 0), (4, 13), (5, 240)] {
                let anchor = format!("repeated anchor {glyph}");
                let line = format!("{glyph} unique following token");
                let passage = format!("{anchor}\n{line}");
                let note = format!(
                    "\n# Root\n{anchor}\n~~~\n## Hidden\n~~~\n## {glyph}\n{anchor}\n{line}\n"
                );
                let unmatched = format!("absent{space}{glyph}{space}text");
                let rows = json!([
                    {"slug":"main", "chunk_text":space, "snippet":passage, "evidence":"exact_title_match"},
                    {"slug":"alias", "snippet":false, "text":passage, "evidence":[]},
                    {"slug":"empty", "content":unmatched, "evidence":null},
                    {"slug":"main", "text":unmatched, "evidence":"weak_semantic"},
                    {"slug":"main", "content":anchor, "evidence":4}, 15,
                ]);
                let mut case = fixture(
                    format!("{glyph} {space:?} count {count} limit {limit}"),
                    rows.to_string(),
                    &[
                        ("main", MAIN, &note),
                        ("alias", MAIN, "shared path"),
                        ("empty", EMPTY, ""),
                    ],
                );
                case.count = count;
                case.snippet_chars = limit;
                cases.push(case);
            }
        }
    }

    let mut numbers = Vec::new();
    for odd in (1..50).step_by(2) {
        let midpoint = f64::from(odd) / 128.0;
        for bits in midpoint.to_bits() - 1..=midpoint.to_bits() + 1 {
            let value = f64::from_bits(bits);
            numbers.push(value.to_string());
            numbers.push((-value).to_string());
        }
    }
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    for exponent in -324..=285 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        numbers.push(format!("{}e{exponent}", state.cast_signed()));
    }
    cases.push(score_fixture(
        "generated binary64 scores",
        numbers.iter().map(|score| Some(score.as_str())),
    ));
    cases
}

#[test]
#[ignore = "requires CPython 3.14.4 and the pinned OAH_WIKI_RESULT_ORACLE checkout"]
fn full_rows_and_current_line_calls_match_pinned_python() {
    let checkout = std::env::var_os("OAH_WIKI_RESULT_ORACLE").expect("set the oracle checkout");
    let cases: Vec<_> = fixed_replay()
        .into_iter()
        .chain(generated_replay())
        .map(|case| {
            let observation = observe(&case);
            (case, observation)
        })
        .collect();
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
        .write_all(&serde_json::to_vec(&cases).unwrap());
    let status = python.wait().unwrap();
    assert!(status.success(), "wiki result replay exited with {status}");
    input.unwrap();
}

const ORACLE: &str = r#"
import json
import math
from pathlib import Path
import subprocess
import sys
from types import SimpleNamespace
import unicodedata

release = 'a02ace8a61a86562eced2d32a093739584f47150'
source = 'src/oah/project_tools_wiki_index.py'
checkout = Path(sys.argv[1]).resolve()

def git(*args):
    return subprocess.check_output(['git', '--no-replace-objects', '--no-optional-locks', '-C', checkout, *args])

assert git('rev-parse', 'HEAD').decode().strip() == release
assert not git('status', '--porcelain', '--untracked-files=all', '--ignored=matching', '--', 'src')
assert (checkout / source).read_bytes() == git('show', f'{release}:{source}')
assert (sys.implementation.name, sys.version_info[:3]) == ('cpython', (3, 14, 4))
assert unicodedata.unidata_version == '16.0.0'

def deny_external_operations(event, _):
    if event.startswith('socket.') or event in ('subprocess.Popen', 'os.system'):
        raise AssertionError(f'unexpected external operation: {event}')

sys.addaudithook(deny_external_operations)
sys.path.insert(0, str(checkout / 'src'))
from oah import project_tools_wiki_index as sidecar
assert Path(sidecar.__file__).resolve() == checkout / source

def observe(case):
    calls = []
    place = object()
    manifest = object()
    limits = sidecar.Limits(snippet_chars=case['snippet_chars'])

    class Mirror:
        def __truediv__(self, name):
            assert name.endswith('.md')
            return SimpleNamespace(read_bytes=lambda: case['contents'][name.removesuffix('.md')].encode())

    def record(token):
        assert token is manifest
        return case['manifest']

    def tool_ok(*_):
        return SimpleNamespace(stdout=case['stdout'], stderr=case['stderr'])

    def current(place_arg, path, index, line, limits_arg):
        assert place_arg is place and limits_arg is limits
        call = [path, index, line]
        calls.append(call)
        return call in case['current_lines']

    sidecar._record = record
    sidecar._tool_ok = tool_ok
    sidecar._same_in_worktree = current
    run = SimpleNamespace(gen=SimpleNamespace(manifest=manifest, mirror=Mirror()), timeouts=sidecar.Timeouts())
    selection = sidecar.Selection('docs/wiki', ('skip',))
    try:
        answer = sidecar._answer(place, run, {'manifest_digest': 'fixture'}, selection,
                                 case['query'], case['count'], limits)
    except TypeError as error:
        assert str(error) in tuple(f"cannot use '{kind}' as a dict key (unhashable type: '{kind}')"
                                   for kind in ('dict', 'list')), error
        return {'unsupported': 'UnhashableEvidence', 'calls': calls}
    except OverflowError as error:
        assert str(error) == 'int too large to convert to float', error
        return {'overflow': True, 'calls': calls}
    return {'answer': answer, 'calls': calls}

cases = json.load(sys.stdin)
differences = 0
for case, rust in cases:
    python = observe(case)
    label = case['label']
    if label == 'retained title surrogate':
        assert python['answer']['results'][1]['title'] == '\ud800 kept'
        assert python['calls'][1] == ['docs/wiki/surrogate.md', 3, '# Body']
        assert rust == {'unsupported': 'Title(LoneSurrogate)', 'calls': python['calls'][:1]}
    elif label == 'nonfinite score admitted by resolver':
        assert python['answer']['results'][1]['score'] == math.inf
        assert len(python['calls']) == 3
        assert rust == {'unsupported': 'NonFiniteScore', 'calls': python['calls'][:2]}
    elif label in ('finite score refused by resolver', 'overflowing integer score',
                   'nonfinite literal score', 'surrogate evidence on wire'):
        assert rust == {'resolver': 'OAH_WIKI_INDEX_TOOL_FAILED', 'calls': []}
        if label == 'finite score refused by resolver':
            assert python['answer']['results'][1]['score'] == sys.float_info.max
        elif label == 'overflowing integer score':
            assert python == {'overflow': True, 'calls': [['docs/wiki/empty.md', 0, ''],
                                                           ['docs/wiki/한국어.md', 4, '# Main ##']]}
        elif label == 'nonfinite literal score':
            assert math.isnan(python['answer']['results'][1]['score'])
        else:
            assert python['answer']['results'][0]['match'] is None
            assert python['calls'] == [['docs/wiki/empty.md', 0, '']]
    else:
        assert json.dumps(rust, sort_keys=True) == json.dumps(python, sort_keys=True), (
            label, next(((a,b) for a,b in zip(rust.get('calls', []), python['calls']) if a != b), None),
            next(((a,b) for a,b in zip(rust.get('answer', {}).get('results', []),
                                      python.get('answer', {}).get('results', []))
                  if json.dumps(a, sort_keys=True) != json.dumps(b, sort_keys=True)), None),
            {key: value for key, value in rust.items() if key not in ('answer', 'calls')},
            len(rust.get('calls', [])), len(python['calls']))
        continue
    differences += 1
print(f'wiki result replay: {len(cases) - differences} exact observations and {differences} compatibility boundaries at {release} (CPython {sys.version.split()[0]})')
"#;
