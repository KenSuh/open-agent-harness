use super::*;

const SECTION: &str = "\
<!-- OAH_INTENT:BEGIN -->
## Intent
Intent-ID: demo
Revision: 1
Status: accepted
### Problem
Agents forget the goal.
### Desired outcome
### Success conditions
- AC1: the report lists every file
- AC2: the digest is stable
### Constraints
### Non-goals
### Open questions
<!-- OAH_INTENT:END -->
";
const DIGEST: &str = "sha256:5b28f1c4323624ff4c26198a0f893c60b6bb30bd9627a136731600777acfb4ee";

fn diagnostics(text: &str) -> Vec<String> {
    parse(text)
        .expect_err("invalid Intent section")
        .problems
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn public_packet_fixture_has_canonical_identity_and_digest() {
    let packet = format!(
        "See the `{BEGIN}` line below.\n\n{SECTION}## Scope\n- src\n## Plan\n## Acceptance\n## Return\n"
    );
    let expected = parse(&packet).unwrap();
    assert_eq!(expected.id, "demo");
    assert_eq!(expected.revision, BigUint::from(1u8));
    assert_eq!(expected.status, Status::Accepted);
    assert_eq!(expected.section, SECTION);
    assert_eq!(expected.digest, DIGEST);
    assert_eq!(expected.line(), format!("INTENT demo@r1 {DIGEST}"));
    assert_eq!(expected.acs().collect::<Vec<_>>(), ["AC1", "AC2"]);
    assert_eq!(
        expected.conditions,
        [
            ("AC1".to_owned(), "the report lists every file".to_owned()),
            ("AC2".to_owned(), "the digest is stable".to_owned())
        ]
    );
    for eol in ["\r", "\r\n"] {
        assert_eq!(parse(&packet.replace('\n', eol)).unwrap(), expected);
        assert_eq!(
            digest_of(&format!("{}{eol}", SECTION.replace('\n', eol))),
            DIGEST
        );
    }
    assert_eq!(parse(SECTION.trim_end()).unwrap(), expected);
    assert_eq!(digest_of(SECTION), DIGEST);
}

#[test]
fn markers_must_be_exact_whole_lines_anywhere_in_the_input() {
    let malformed = |lines| {
        format!(
            "OAH_INTENT_MARKERS_INVALID: malformed intent marker on line {lines}; each marker must be exactly {BEGIN} or {END} on its own line, at the start of the line"
        )
    };
    let count = |begins, ends| {
        format!(
            "OAH_INTENT_MARKERS_INVALID: found {begins} BEGIN and {ends} END markers; a packet holds exactly one intent section"
        )
    };
    for (text, expected) in [
        (
            format!("See {BEGIN} here."),
            vec![format!(
                "OAH_INTENT_MISSING: no {BEGIN} … {END} section found; add the intent section (oah packet new scaffolds one)"
            )],
        ),
        (SECTION.replace(END, "end"), vec![count(1, 0)]),
        (SECTION.replace(BEGIN, "begin"), vec![count(0, 1)]),
        (format!("{BEGIN}\n{SECTION}"), vec![count(2, 1)]),
        (format!("{SECTION}{END}"), vec![count(1, 2)]),
        (SECTION.repeat(2), vec![count(2, 2)]),
        (format!("\u{feff}{SECTION}"), vec![count(0, 1)]),
        (
            format!("\x1c{BEGIN}\r\n{END}\r{BEGIN}\n{END} \n"),
            vec![
                malformed("1, 4"),
                "OAH_INTENT_MARKERS_INVALID: the END marker comes before the BEGIN marker".into(),
            ],
        ),
        (
            SECTION.replace(BEGIN, "<!-- OAH_INTENT:BEGIN-->"),
            vec![malformed("1"), count(0, 1)],
        ),
        (format!("{SECTION}{END} x"), vec![malformed("16")]),
    ] {
        assert_eq!(diagnostics(&text), expected, "{text:?}");
    }
}

#[test]
fn draft_comments_and_conditions_keep_python_whitespace_and_source_order() {
    let text = SECTION
        .replace("## Intent\n", "## Intent\x1f\n")
        .replace("Intent-ID: demo", "Intent-ID: A._-9\x1e# comment")
        .replace("Status: accepted", "Status: draft\u{a0}# approve later")
        .replace("### Constraints\n", "### \tConstraints\x1c\n")
        .replace(
            "- AC1: the report lists every file\n- AC2: the digest is stable",
            "<!-- outcomes -->\n- AC10:\x1dfirst\u{2028}part\u{3000}\n  - continuation\n-AC3: prose\n- AC2:second",
        );
    let intent = parse(&text).unwrap();
    assert_eq!(intent.status, Status::Draft);
    assert_eq!(intent.id, "A._-9");
    assert_eq!(intent.acs().collect::<Vec<_>>(), ["AC10", "AC2"]);
    assert_eq!(intent.conditions[0].1, "first\u{2028}part");
    assert_eq!(intent.conditions[1].1, "second");
    assert_eq!(intent.section, text);
    assert_ne!(intent.digest, DIGEST);
    assert_eq!(
        diagnostics(&SECTION.replace("Status: accepted", "Status: accepted#comment")),
        [
            "OAH_INTENT_FIELD_INVALID: Status 'accepted#comment': use draft, or accepted once you approve the intent"
        ]
    );
}

#[test]
fn decimal_revision_preserves_the_python_limit_after_validation() {
    for invalid in ["0", "01", "two", "+1", "１"] {
        assert_eq!(
            diagnostics(&SECTION.replace("Revision: 1", &format!("Revision: {invalid}"))),
            [format!(
                "OAH_INTENT_FIELD_INVALID: Revision '{invalid}': use a whole number from 1, without leading zeros"
            )]
        );
    }
    for digits in [20, 4_300] {
        let revision = "9".repeat(digits);
        let section = SECTION.replace("Revision: 1", &format!("Revision: {revision}"));
        let parsed = parse(&section).unwrap();
        assert_eq!(parsed.revision.to_string(), revision);
        assert!(
            parsed
                .line()
                .starts_with(&format!("INTENT demo@r{revision} "))
        );
    }
    for digits in [4_301, 5_000] {
        let section = SECTION.replace("Revision: 1", &format!("Revision: {}", "9".repeat(digits)));
        assert_eq!(
            diagnostics(&section),
            [
                "OAH_INTENT_FIELD_INVALID: Revision is too large to read; use a smaller positive whole number"
            ]
        );
        assert_eq!(
            diagnostics(&section.replace("Status: accepted", "Status: done")),
            [
                "OAH_INTENT_FIELD_INVALID: Status 'done': use draft, or accepted once you approve the intent"
            ]
        );
    }
}

#[test]
fn overlapping_problems_follow_the_oracle_order() {
    let text = "\
<!-- OAH_INTENT:BEGIN -->
## Original intent
free 'text'
Status: done
Revision: 0
Status: draft
Unexpected: \"word\"
### Desired outcome
# stray 'heading'
## Another stray
### Problem
### Success conditions
- AC2:
- AC10: valid
- AC10: repeat
* doesn't parse
### Constraints
### Success conditions
- ignored second section
<!-- OAH_INTENT:END -->
";
    let expected = [
        "OAH_INTENT_SECTION_INVALID: the line after BEGIN must be '## Intent'",
        "OAH_INTENT_FIELD_INVALID: unexpected line \"free 'text'\" before the first ### heading; only Intent-ID, Revision, Status belong there",
        "OAH_INTENT_FIELD_INVALID: Status appears more than once",
        "OAH_INTENT_FIELD_INVALID: unexpected line 'Unexpected: \"word\"' before the first ### heading; only Intent-ID, Revision, Status belong there",
        "OAH_INTENT_FIELD_INVALID: the Intent-ID line is missing",
        "OAH_INTENT_FIELD_INVALID: Revision '0': use a whole number from 1, without leading zeros",
        "OAH_INTENT_FIELD_INVALID: Status 'done': use draft, or accepted once you approve the intent",
        "OAH_INTENT_SECTION_INVALID: the headings are ['Desired outcome', 'Problem', 'Success conditions', 'Constraints', 'Success conditions']; use exactly these ### headings in this order: Problem, Desired outcome, Success conditions, Constraints, Non-goals, Open questions",
        "OAH_INTENT_SECTION_INVALID: heading \"# stray 'heading'\" inside the intent section; use ### headings only",
        "OAH_INTENT_AC_INVALID: AC2 has no text; describe the outcome",
        "OAH_INTENT_AC_DUPLICATE: AC10 is used more than once; give each success condition its own id",
        "OAH_INTENT_AC_INVALID: \"* doesn't parse\": each success condition is a bullet '- AC<n>: <outcome>'",
    ];
    assert_eq!(diagnostics(text), expected);
    let error = parse(text).unwrap_err();
    assert_eq!(error.to_string(), expected.join("; "));
    assert!(error.problems.iter().all(|p| p.level == "error"));
}

#[test]
fn empty_conditions_diagnostic_depends_on_earlier_problems() {
    let empty = SECTION.replace(
        "- AC1: the report lists every file\n- AC2: the digest is stable\n",
        "",
    );
    assert_eq!(
        diagnostics(&empty),
        [
            "OAH_INTENT_AC_INVALID: ### Success conditions lists no '- AC<n>: <outcome>' bullet; add at least one"
        ]
    );
    assert_eq!(
        diagnostics(&empty.replace("Intent-ID: demo", "Intent-ID: bad id")),
        [
            "OAH_INTENT_FIELD_INVALID: Intent-ID 'bad id': use letters, digits, '.', '_' or '-' (max 64)"
        ]
    );
    assert_eq!(
        diagnostics(&empty.replace("### Success conditions\n", ""))[1],
        "OAH_INTENT_AC_INVALID: there is no ### Success conditions heading"
    );
}

#[test]
fn invalid_values_use_python_repr() {
    let text = SECTION.replace(
        "Intent-ID: demo",
        "Intent-ID: ñ\u{0378}\u{2028}x\u{1fae9}\u{f0000}",
    );
    assert_eq!(
        diagnostics(&text),
        [
            "OAH_INTENT_FIELD_INVALID: Intent-ID 'ñ\\u0378\\u2028x🫩\\U000f0000': use letters, digits, '.', '_' or '-' (max 64)"
        ]
    );
}
