use oah_core::{
    intent::{BEGIN, END, Problem},
    packet_structure::scan,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, env, process::Command};

fn problems(items: &[Problem]) -> Vec<(&str, &str, &str)> {
    items
        .iter()
        .map(|p| (p.code, p.level, p.message.as_str()))
        .collect()
}

#[test]
fn reports_required_sections_in_contract_order_and_uses_the_first_scope() {
    let result = scan(concat!(
        "## Return\n## Scope\n<!--\n- hidden\n-->\n## Extra\n## Scope\n- later\n",
        "## Acceptance\n## Acceptance\n## Acceptance\n",
    ));
    assert_eq!(
        result.section_names,
        [
            "Return",
            "Scope",
            "Extra",
            "Scope",
            "Acceptance",
            "Acceptance",
            "Acceptance"
        ]
    );
    assert!(result.scope.is_empty());
    assert_eq!(
        problems(&result.problems),
        [
            (
                "OAH_PACKET_SECTION_DUPLICATE",
                "error",
                "## Scope appears 2 times; keep one"
            ),
            (
                "OAH_PACKET_SECTION_MISSING",
                "error",
                "the ## Plan section is missing; add it after the intent section"
            ),
            (
                "OAH_PACKET_SECTION_DUPLICATE",
                "error",
                "## Acceptance appears 3 times; keep one"
            ),
            (
                "OAH_SCOPE_EMPTY",
                "warning",
                concat!(
                    "## Scope lists no paths. Add one bullet per path this task may write, or ",
                    "'- repo' for the whole repository; oah start --packet refuses an empty Scope"
                )
            ),
        ]
    );
}

#[test]
fn only_exact_marker_lines_change_the_scanner_state() {
    let text = format!(
        "## Scope\n- first\n{END}\n- after-stray-end\n {BEGIN}\n- after-padded-begin\n\
         {BEGIN}\n## Hidden\n{BEGIN}\n{END} \n## StillHidden\n{END}\n- after-intent\n\
         ## Plan\n## Acceptance\n## Return\n{BEGIN}\n## HiddenAtEof"
    );
    let result = scan(&text);
    assert_eq!(
        result.section_names,
        ["Scope", "Plan", "Acceptance", "Return"]
    );
    assert_eq!(
        result.scope,
        ["first", "after-stray-end", "after-padded-begin"]
    );
    assert!(result.problems.is_empty());
}

#[test]
fn extracts_top_level_bullets_with_python_whitespace_and_comment_rules() {
    let text = concat!(
        "## Scope annotation\n",
        "- \t`` src/lib.rs `` \u{a0}\n*\x1c`src/lib.rs`\x1f\n",
        " + nested\n2. numbered\n-no-separator\n+ `` \n",
        "+ <!-- open\n- hidden\n-->docs<!-- inline -->/guide.md\n",
        "- `docs/Guide.md`\n- path\u{2028}part\n- keep <!-- unfinished\n",
        "## \tPlan\n- still-in-scope\n##  Plan (informal)\n## Acceptance\n## Return",
    );
    let result = scan(text);
    assert_eq!(
        result.section_names,
        ["Scope", "Plan", "Acceptance", "Return"]
    );
    assert_eq!(
        result.scope,
        [
            "src/lib.rs",
            "docs/guide.md",
            "docs/Guide.md",
            "path\u{2028}part",
            "keep <!-- unfinished",
            "still-in-scope",
        ]
    );
    assert!(result.problems.is_empty());
    assert_eq!(scan(&text.replace('\n', "\r\n")), result);
    assert_eq!(scan(&text.replace('\n', "\r")), result);
}

const ORACLE: &str = r#"
import json
import sys
import unicodedata

assert sys.version_info[:2] == (3, 14) and unicodedata.unidata_version == '16.0.0'
root = sys.argv[1]
sys.path[:0] = [root + '/src', root]
from oah import intent, packet
from tests.test_intent import full_packet
from tests.test_packet import accepted

codes = {'OAH_PACKET_SECTION_MISSING', 'OAH_PACKET_SECTION_DUPLICATE', 'OAH_SCOPE_EMPTY'}
normal = accepted()
spaces = [c for c in map(chr, range(sys.maxunicode + 1)) if c.isspace() and c not in '\r\n']
cases = {
    'canonical': full_packet(),
    'accepted': normal,
    'draft': normal.replace('Status: accepted', 'Status: draft'),
    'template': packet.render('demo'),
    'empty': '',
    'duplicate_and_missing': normal.replace('## Plan\n', '') + '## Return\n## Scope\n- later',
    'empty_first_scope': accepted(
        scope='<!-- one path per line -->', acs=('- AC1: Take a lease on src before editing',)
    ).replace('Reports miss files.', '<what is wrong or missing today>') + '## Scope\n- later',
    'comments': accepted(scope='- a<!--\n- ignored\n-->b\n* ` ab `\n + nested\n+ docs'),
    'headings_in_comments': accepted(scope='- a<!--\n## Extra\n-->b\n- hidden-by-heading'),
    'headings': normal.replace(
        '## Plan', '### Plan\n ## Plan\n##\tPlan\n## \u00a0Plan\n##  Plan (informal)'
    ) + '## extra name\n## 자료\x1csuffix',
    'exact_markers': '## Scope\n- before\n' + intent.END + '\n- after\n' + normal,
    'near_markers': '\ufeff' + normal.replace(intent.END, intent.END + ' ') + '\n## Scope\n- later',
    'whitespace': accepted(scope=''.join(
        f'-{c}` path/{ord(c):04x} `{c}\n' for c in spaces
    ) + '- a\u2028b\n-\u200bno-separator\n-\ufeffno-separator\n-\u180eno-separator'),
    'mixed_newlines': normal.replace(
        '## Scope\n- src/app.py\n## Plan\n', '## Scope\r\n- src/app.py\r## Plan\n'
    ),
}
for name, text in cases.items():
    lf = intent.normalize_newlines(text)
    variants = {'original': text, 'crlf': lf.replace('\n', '\r\n'), 'cr': lf.replace('\n', '\r')}
    for newline, variant in variants.items():
        found = packet._sections(intent.normalize_newlines(variant).split('\n'))
        result = packet.check_text(variant)
        problems = [(p.code, p.level, p.message) for p in result.problems if p.code in codes]
        counts = {key: len(bodies) for key, bodies in found.items()}
        print(json.dumps([name + '/' + newline, variant, [counts, result.scope, problems]]))
"#;

#[test]
#[ignore = "requires CPython 3.14 and the pinned Python checkout via OAH_PACKET_ORACLE"]
fn matches_the_public_python_packet_slice() {
    let oracle = env::var_os("OAH_PACKET_ORACLE").expect("path to the pinned Python checkout");
    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(oracle)
        .output()
        .expect("run the Python packet oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = std::str::from_utf8(&output.stdout).expect("UTF-8 oracle output");
    for row in rows.lines() {
        let (case, text, expected): (String, String, Value) =
            serde_json::from_str(row).expect("packet oracle case");
        let result = scan(&text);
        let mut counts = BTreeMap::new();
        for name in &result.section_names {
            *counts.entry(name).or_insert(0) += 1;
        }
        assert_eq!(
            json!([counts, result.scope, problems(&result.problems)]),
            expected,
            "{case}"
        );
    }
    assert_eq!(rows.lines().count(), 42);
    println!("packet_structure_replay matched=42/42");
}
