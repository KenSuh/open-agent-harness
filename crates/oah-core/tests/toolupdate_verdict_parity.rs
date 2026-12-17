use oah_core::toolupdate::verdict::{
    self, ComponentEvidence, ComponentKind, Evidence, EvidenceState,
};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

const ORACLE: &str = r#"
import json, sys
from oah.toolupdate import verdict

def ev(item):
    if item is None: return None
    return verdict.Evidence(item['state'], item.get('value'), item.get('reason', ''), item.get('timed_out', False))

def run(case):
    fields = {name: ev(case.get(name)) for name in ('cli', 'help', 'before', 'after', 'update', 'inventory')}
    component = verdict.ComponentEvidence(kind=case['kind'], command=case['command'], attempted=case['attempted'],
        unsupported_step=case['unsupported_step'], **fields)
    status, reason, next_step = verdict.decide(component)
    return {'status': status, 'reason': reason, 'next_step': next_step}

cases = json.load(sys.stdin)
print(json.dumps([run(case) for case in cases], ensure_ascii=True))
"#;

fn evidence(value: &Value) -> Option<Evidence> {
    if value.is_null() {
        return None;
    }
    let state = match value["state"].as_str().unwrap() {
        "confirmed" => EvidenceState::Confirmed,
        "absent" => EvidenceState::Absent,
        _ => EvidenceState::Unknown,
    };
    Some(Evidence {
        state,
        value: value["value"].as_str().map(str::to_owned),
        reason: value["reason"].as_str().unwrap_or_default().into(),
        timed_out: value["timed_out"].as_bool().unwrap_or(false),
    })
}

fn run(case: &Value) -> Value {
    let kind = match case["kind"].as_str().unwrap() {
        "cli" => ComponentKind::Cli,
        "marketplace" => ComponentKind::Marketplace,
        "plugin" => ComponentKind::Plugin,
        _ => ComponentKind::Plugins,
    };
    let input = ComponentEvidence {
        kind,
        command: case["command"].as_str().unwrap().into(),
        cli: evidence(&case["cli"]).unwrap(),
        help: evidence(&case["help"]),
        before: evidence(&case["before"]),
        after: evidence(&case["after"]),
        update: evidence(&case["update"]),
        inventory: evidence(&case["inventory"]),
        attempted: case["attempted"].as_bool().unwrap(),
        unsupported_step: case["unsupported_step"].as_str().unwrap().into(),
    };
    let decision = verdict::decide(&input);
    json!({"status": decision.status, "reason": decision.reason, "next_step": decision.next_step})
}

fn ev(state: &str, value: Option<&str>, reason: &str, timed_out: bool) -> Value {
    json!({"state": state, "value": value, "reason": reason, "timed_out": timed_out})
}

fn case(kind: &str) -> Value {
    json!({"kind": kind, "command": "claude plugin update demo@m", "attempted": true,
        "unsupported_step": "update it the way you installed it", "cli": ev("confirmed", Some("claude"), "", false),
        "help": ev("confirmed", Some("true"), "", false), "before": ev("confirmed", Some("1.0"), "", false),
        "after": ev("confirmed", Some("1.0"), "", false), "update": ev("confirmed", Some("up-to-date"), "", false),
        "inventory": ev("confirmed", Some("demo@m"), "", false)})
}

#[test]
fn native_verdict_cases_decide_cleanly() {
    assert_eq!(run(&case("cli"))["status"], verdict::CURRENT);
    let mut changed = case("cli");
    changed["after"] = ev("confirmed", Some("2.0"), "", false);
    assert_eq!(run(&changed)["status"], verdict::UPDATED);
    let mut absent_cli = case("cli");
    absent_cli["cli"] = ev("absent", None, "CLI missing", false);
    assert_eq!(run(&absent_cli)["status"], verdict::UNSUPPORTED);
    let mut confirmation = case("plugin");
    confirmation["update"] = ev("confirmed", Some("confirmation-required"), "", false);
    assert_eq!(run(&confirmation)["status"], verdict::NEEDS_CONFIRMATION);
    assert_eq!(verdict::UP_TO_DATE, "up-to-date");
}

#[test]
#[ignore = "requires pinned 1.7.14 source via OAH_TOOLUPDATE_ORACLE_SOURCE"]
fn synthetic_cases_match_pinned_v1714_python() {
    let mut cases = vec![
        case("cli"),
        case("marketplace"),
        case("plugin"),
        case("plugins"),
    ];
    let mut changed = case("cli");
    changed["after"] = ev("confirmed", Some("2.0"), "", false);
    cases.push(changed);
    let mut timeout = case("cli");
    timeout["before"] = ev("unknown", None, "version timeout", true);
    timeout["attempted"] = json!(false);
    cases.push(timeout);
    let mut unknown_precedence = case("cli");
    unknown_precedence["cli"] = ev("absent", None, "not installed", false);
    unknown_precedence["after"] = ev("unknown", None, "after unreadable", false);
    cases.push(unknown_precedence);
    let mut absent_cli = case("cli");
    absent_cli["cli"] = ev("absent", None, "CLI missing", false);
    cases.push(absent_cli);
    let mut absent_help = case("cli");
    absent_help["help"] = ev("absent", None, "update absent from help", false);
    cases.push(absent_help);
    let mut empty_plugins = case("plugins");
    empty_plugins["inventory"] = ev("absent", None, "no plugins", false);
    cases.push(empty_plugins);
    let mut confirmation = case("plugin");
    confirmation["update"] = ev("confirmed", Some("confirmation-required"), "", false);
    cases.push(confirmation);
    let mut failed_update = case("cli");
    failed_update["update"] = ev("unknown", None, "update exited 1", false);
    cases.push(failed_update);
    let mut timeout_after_attempt = case("cli");
    timeout_after_attempt["update"] = ev("unknown", None, "timeout", true);
    cases.push(timeout_after_attempt);
    let mut missing_versions = case("cli");
    missing_versions["before"] = ev("absent", None, "version unavailable", false);
    cases.push(missing_versions);
    let mut duplicate_reason = case("cli");
    duplicate_reason["after"] = ev("unknown", None, "before unreadable", false);
    duplicate_reason["before"] = ev("unknown", None, "before unreadable", false);
    cases.push(duplicate_reason);

    let python =
        std::env::var_os("OAH_TOOLUPDATE_ORACLE_PYTHON").unwrap_or_else(|| "python3".into());
    let source = std::env::var_os("OAH_TOOLUPDATE_ORACLE_SOURCE").unwrap_or_else(|| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../src")
            .into_os_string()
    });
    let mut child = Command::new(python)
        .env("PYTHONPATH", source)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(["-B", "-c", ORACLE])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start pinned v1.7.14 Python oracle");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&cases).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(expected.len(), cases.len());
    for (index, (input, expected)) in cases.iter().zip(expected).enumerate() {
        assert_eq!(run(input), expected, "case {index}: {input}");
    }
    assert_eq!(verdict::UP_TO_DATE, "up-to-date");
}
