use oah_core::packet_gates::check_gates;
use std::{env, process::Command};

#[test]
fn accepts_both_checkbox_cases_and_opaque_field_values() {
    let text = concat!(
        "# Gates\r\n",
        "ABANDON:G21 forward reference\r",
        "- [ ] G1: pending\n",
        "\x1cCHECK:\r\n\tEXPECT: [placeholder]\r    EVIDENCE: pending\n",
        "- [X] G21:\u{2028}complete\r",
        "\u{a0}CHECK: placeholder\n  EXPECT:\n  EVIDENCE: value: note\n",
    );
    assert!(check_gates(text).is_empty());
}

#[test]
fn keeps_line_issues_then_field_counts_then_unknown_references() {
    let text = concat!(
        "ABANDON: G10 before any gate\r\n",
        "  CHECK: orphan\r",
        "- [x] G2: original\n",
        "  CHECK: replaced\n  EXPECT: replaced\n  EVIDENCE: replaced\n",
        "- [ ] G1: other\n",
        "- [?] G3: invalid box\n",
        "\tEVIDENCE: orphan\n",
        "- [ ] G2: duplicate\n",
        "ABANDON: G1\n",
        "\tEXPECT: first\n\tEXPECT: second\n",
        "ABANDON: G3 only malformed\n",
    );
    assert_eq!(
        check_gates(text),
        [
            "line 2: CHECK appears before any gate line",
            "line 8: a gate line looks like '- [ ] G1: <result>' or '- [x] G1: <result>'",
            "line 9: EVIDENCE appears before any gate line",
            "line 10: G2 is used more than once",
            "line 11: write 'ABANDON: G<n> <reason>'",
            "G2 has 0 CHECK lines; it needs exactly one",
            "G2 has 2 EXPECT lines; it needs exactly one",
            "G2 has 0 EVIDENCE lines; it needs exactly one",
            "G1 has 0 CHECK lines; it needs exactly one",
            "G1 has 0 EXPECT lines; it needs exactly one",
            "G1 has 0 EVIDENCE lines; it needs exactly one",
            "line 1: ABANDON names G10, which is not a gate",
            "line 14: ABANDON names G3, which is not a gate",
        ]
    );
    assert_eq!(check_gates(""), ["no gate lines ('- [ ] G1: <result>')"]);
}

const ORACLE: &str = r#"
from hashlib import sha256
import json
from pathlib import Path
import sys
import unicodedata

assert sys.version_info[:2] == (3, 14) and unicodedata.unidata_version == '16.0.0'
source = Path(sys.argv[1]).resolve() / 'src'
for name, digest in {
    'packet': 'f17b2dfae1a5e4c5ec206690f415cc2e9d7397b058444c8ab26a100beddc5558',
    'intent': 'c16cd5419e33855b4b212b81301224e4ca853ccaca38ebdcef875d12fdb24ef8',
}.items():
    assert sha256((source / 'oah' / (name + '.py')).read_bytes()).hexdigest() == digest, name
sys.path.insert(0, str(source))
from oah import intent, packet

spaces = [c for c in map(chr, range(sys.maxunicode + 1)) if c.isspace() and c not in '\r\n']
fields = '  CHECK: placeholder\n  EXPECT: placeholder\n  EVIDENCE: pending\n'
normal = '- [ ] G1: pending\n' + fields + '- [x] G2: complete\n' + fields
cases = {
    'empty': '',
    'no_gates': '# Gates\n  CHECK:\nABANDON: G1 absent\nABANDON: missing',
    'normal': 'ABANDON:G2 forward\n' + normal + ' \tABANDON: G1 a reason',
    'id_as_text': '- [X] G184467440737095516160: result\n' + fields + 'ABANDON: G184467440737095516160 long',
    'duplicates': normal + '- [ ] G2: reset\n  EXPECT:\n  EXPECT: again\n- [ ] G1: reset\n  CHECK:\n',
    'bad_headers': '\n'.join([
        '- [v] G1: bad box', '- [ ]  G1: extra space', '- [ ]\tG1: tab',
        '- [ ] g1: lowercase', '- [ ] G0: zero', '- [ ] G01: leading zero',
        '- [ ] G1\u0662: non-ASCII digit', '- [ ] G\uff11: non-ASCII digit',
        '- [ ] G+1: sign', '- [ ] G1 : gap', '- [ ] G3:\x1f\t', '- [',
    ]),
    'bad_abandons': normal + '\n'.join([
        'ABANDON: G1', 'ABANDON: G2\x1c ', '  ABANDON: G02 invalid',
        'ABANDON: G1: reason', 'ABANDON: G1reason', 'ABANDON: G1\u0662 reason',
        'ABANDON: G11 unknown', 'ABANDON: G9 unknown', 'ABANDON: G11 unknown again',
    ]),
    'association': (
        '  EVIDENCE: orphan\n- [ ] G4: present\n'
        'ABANDON: G4\nCHECK: unindented\n  CHECK : gap\n\tCHECK: counted\n'
        '  - [x] G9: ignored\n\tEXPECT: counted\n## Other\n  EVIDENCE:\n'
        '- [z] G9: resets association\n  EXPECT: orphan\nABANDON: G9 unknown\n'
    ),
    'opaque_values': '- [ ] G1: result\n  CHECK:\n  EXPECT:\x00 [text]:\u2028note\n  EVIDENCE:\n',
    'whitespace': ''.join(
        f'- [ ] G{n}:{c}result\n{c}CHECK:{c}\n{c}EXPECT:{c}\n{c}EVIDENCE:{c}\n'
        f'{c}ABANDON:{c}G{n}{c}reason{c}\n'
        for n, c in enumerate(spaces, 1)
    ),
    'near_whitespace': (
        '\ufeff- [ ] G9: ignored\n- [ ] G1:\u200b\n'
        '\u200bCHECK: ignored\n\u180eEXPECT: ignored\n\ufeffEVIDENCE: ignored\n'
        'ABANDON: G1\u200bmissing separator'
    ),
    'mixed_newlines': '- [ ] G1: result\r\n\r  CHECK:\r  EXPECT:\n  EVIDENCE:\r\nABANDON: G9 unknown',
}
for name, text in cases.items():
    lf = intent.normalize_newlines(text)
    variants = {'original': text, 'crlf': lf.replace('\n', '\r\n'), 'cr': lf.replace('\n', '\r')}
    for newline, variant in variants.items():
        print(json.dumps([name + '/' + newline, variant, packet.check_gates(variant)]))
"#;

#[test]
#[ignore = "requires CPython 3.14 and the a02ace8a61a8 source tree via OAH_PACKET_ORACLE"]
fn matches_the_public_python_gate_checker() {
    let oracle = env::var_os("OAH_PACKET_ORACLE").expect("path to the pinned Python source tree");
    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(oracle)
        .output()
        .expect("run the Python packet gate oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = std::str::from_utf8(&output.stdout).expect("UTF-8 oracle output");
    for row in rows.lines() {
        let (case, input, expected): (String, String, Vec<String>) =
            serde_json::from_str(row).expect("packet gate oracle case");
        assert_eq!(check_gates(&input), expected, "{case}");
    }
    assert_eq!(rows.lines().count(), 36);
    println!("packet_gate_replay matched=36/36");
}
