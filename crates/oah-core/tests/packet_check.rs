use oah_core::packet_check::check_text;
use oah_core::packet_design::parse_section;

const MARKER: &str = "<!-- The product design this task implements; oah packet design <task> rewrites this section. -->";
const UID: &str = "0123456789abcdef0123456789abcdef";
const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn design_body(design: &str, revision: &str) -> String {
    format!(
        "- design: {design}\n- project uid: {UID}\n- revision: {revision}\n- digest: {DIGEST}\n"
    )
}

#[test]
fn reads_structured_design_and_ignores_an_ordinary_design_heading() {
    let body = design_body("project-one/my-design", "7");
    let text = format!("## Design\nSome notes.\n## Design\n{body}## Scope\n");
    let found = parse_section(&text.replace('\n', "\r\n")).unwrap().unwrap();
    assert_eq!(
        (
            found.project.as_str(),
            found.design.as_str(),
            found.uid.as_str(),
            found.revision,
            found.digest.as_str()
        ),
        ("project-one", "my-design", UID, 7, DIGEST)
    );
    assert_eq!(parse_section("## Design\nSome notes.\n").unwrap(), None);
}

#[test]
fn diagnoses_marked_failures_in_public_order_without_confusing_unmarked_prose() {
    let text = format!(
        "## Design\n{MARKER}\n- design: con/design\n- revision: 01\n- revision: 2\nUnexpected.\n"
    );
    let problem = parse_section(&text).unwrap_err();
    assert_eq!(problem.code, "OAH_DESIGN_SECTION_INVALID");
    assert_eq!(
        problem.message,
        concat!(
            "the packet's ## Design section is invalid: revision appears more than once; ",
            "line 6 is not one of the bullets design:, project uid:, revision:, digest:; ",
            "the project uid bullet is missing; the digest bullet is missing; ",
            "design 'con/design' is not <project>/<design> with valid IDs; ",
            "revision '01' is not a whole number from 1. ",
            "Rewrite it with oah packet design <task>, or remove it to keep the task without a design"
        )
    );
    assert_eq!(
        parse_section(&format!("## Design\n{}", design_body("con/design", "1"))).unwrap(),
        None
    );
}

#[test]
fn design_comment_delimiters_cannot_overlap() {
    let body = design_body("project-one/my-design", "7");
    let packet = |comment| format!("## Design\n{MARKER}\n{comment}\n{body}");
    assert!(parse_section(&packet("<!---->")).unwrap().is_some());
    for invalid in ["<!-->", "<!--->"] {
        let problem = parse_section(&packet(invalid)).unwrap_err();
        assert_eq!(problem.code, "OAH_DESIGN_SECTION_INVALID");
        assert!(problem.message.contains("line 3 is not one of the bullets"));
    }
}

#[test]
fn packet_diagnostics_keep_the_released_order_across_parsers() {
    let text = format!(
        "<!-- OAH_INTENT:BEGIN -->\n## Intent\nIntent-ID: old-task\nRevision: 1\nStatus: draft\n\n\
         ### Problem\n<what is wrong or missing today>\n\n### Desired outcome\nA file opens.\n\n\
         ### Success conditions\n- AC1: Take a lease on src before editing.\n\n\
         ### Constraints\nLocal only.\n\n### Non-goals\nOther tasks.\n\n### Open questions\nNone.\n\n\
         <!-- OAH_INTENT:END -->\n## Scope\n## Acceptance\n## Return\n## Design\n{MARKER}\n"
    );
    let check = check_text(&text, Some("new-task"), true, Some("- [ ] G1: Check"));
    let diagnostics: Vec<_> = check.problems.iter().map(|problem| problem.code).collect();
    assert_eq!(
        diagnostics,
        [
            "OAH_PACKET_SECTION_MISSING",
            "OAH_INTENT_NOT_ACCEPTED",
            "OAH_INTENT_ID_CHANGED",
            "OAH_INTENT_PROCESS_STEP",
            "OAH_PACKET_PLACEHOLDER",
            "OAH_SCOPE_EMPTY",
            "OAH_GATES_INVALID",
            "OAH_DESIGN_SECTION_INVALID",
        ]
    );
    assert_eq!(check.intent.unwrap().id, "old-task");
    assert!(check.scope.is_empty());
    assert!(check.design.is_none());
}

const ORACLE: &str = r####"
import json
import sys
import unicodedata
root = sys.argv[1]
sys.path[:0] = [root + '/src', root]
from oah import packet
from oah.design.binding import SECTION_MARKER
from tests.test_packet import accepted

assert sys.version_info[:2] == (3, 14) and unicodedata.unidata_version == "16.0.0"
uid = "0123456789abcdef" * 2
digest = "sha256:" + uid * 2
body = f"- design: sample/checkout\n- project uid: {uid}\n- revision: 7\n- digest: {digest}\n"
design = "## Design\n" + SECTION_MARKER + "\n" + body
normal = accepted()
cases = [
    ("empty", "", None, True, None),
    ("canonical", normal, None, True, None),
    ("draft allowed", normal.replace("Status: accepted", "Status: draft"), None, False, None),
    ("template", packet.render("demo") + design, "elsewhere", True, "- [ ] G1: check"),
    ("marked design", normal + design, None, True, None),
    ("legacy CRLF", (normal + "## Design\n" + body).replace("\n", "\r\n"), None, True, None),
    ("duplicate bindings", normal + design + design, None, True, None),
    ("invalid binding", normal + design.replace("sample/checkout", "com3/checkout").replace(uid, uid.upper()).replace("- revision: 7", "- revision: 007"), None, True, None),
    ("unknown design prose", normal + "## Design\nLocal description.\n", None, True, None),
    ("last legacy value", normal + "## Design\n- revision: unknown\n" + body, None, True, None),
    ("ignored intent section", normal.replace("### Problem\n", "### Problem\n" + design), None, True, None),
    ("number boundary", normal + design.replace("- revision: 7", "- revision: 999999999"), None, True, None),
    ("overlapping comment", normal + design.replace("- revision: 7", "- revision: 7\n<!-->"), None, True, None),
    ("partially overlapping comment", normal + design.replace("- revision: 7", "- revision: 7\n<!--->"), None, True, None),
    ("non-overlapping empty comment", normal + design.replace("- revision: 7", "- revision: 7\n<!---->"), None, True, None),
]
for condition in (
    "Take a lease.", "The lease was held.", "Commit the change.", "It gets merged.",
    "Use small logical commits.", "Open a PR.", "The pull request was created.",
    "Review rounds happened.", "Codex review approves.", "Pass the review.",
    "It is reviewed.", "R9.", "The return carries proof.", "Return format is checked.",
    "Use `oah finish`.", "outline take a lease and R2", "éTake a lease",
    "\u0345Take a lease", "Take\x1fa lease", "Rev\u0131ew rounds", "ſmall logical commits",
    "Rev\u0130ew rounds", "Ta\u212ae a lease",
    "open a pull\u00a0request", "open a pull request", "R1é", "R1\u0345", "r1",
):
    cases.append((condition, accepted(acs=("- AC1: " + condition,)), None, True, None))
rows = []
for label, text, task, required, gates in cases:
    result = packet.check_text(text, task=task, require_accepted=required, gates_text=gates)
    intent = result.intent
    rows.append({
        "label": label,
        "text": text, "task": task, "required": required, "gates": gates,
        "expected": {
            "intent": None if intent is None else {
                "id": intent.id, "revision": str(intent.revision), "digest": intent.digest,
            },
            "scope": result.scope,
            "design": None if result.design is None else result.design.to_json(),
            "problems": [[p.code, p.level, p.message] for p in result.problems],
        },
    })
print(json.dumps(rows, ensure_ascii=True))
"####;

#[test]
#[ignore = "requires CPython 3.14 and the pinned Python checkout via OAH_PACKET_ORACLE"]
fn packet_text_matches_the_released_python_oracle() {
    use serde_json::{Value, json};
    use std::{env, process::Command};

    let oracle = env::var_os("OAH_PACKET_ORACLE").expect("path to the pinned Python checkout");
    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(oracle)
        .output()
        .expect("run the CPython packet oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cases: Vec<Value> = serde_json::from_slice(&output.stdout).expect("oracle fixtures");
    assert_eq!(cases.len(), 43);
    for case in &cases {
        let actual = check_text(
            case["text"].as_str().unwrap(),
            case["task"].as_str(),
            case["required"].as_bool().unwrap(),
            case["gates"].as_str(),
        );
        let intent = actual.intent.map(|intent| {
            json!({"id": intent.id, "revision": intent.revision.to_string(), "digest": intent.digest})
        });
        let design = actual.design.map(|design| {
            json!({
                "project": design.project, "uid": design.uid, "design": design.design,
                "revision": design.revision, "digest": design.digest,
            })
        });
        let problems: Vec<_> = actual
            .problems
            .into_iter()
            .map(|p| json!([p.code, p.level, p.message]))
            .collect();
        assert_eq!(
            json!({"intent": intent, "scope": actual.scope, "design": design, "problems": problems}),
            case["expected"],
            "oracle fixture {}",
            case["label"]
        );
    }
    println!("matched {} packet check fixtures", cases.len());
}
