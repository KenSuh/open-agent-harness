use oah_core::packet_check::check_file;
use std::fs;

const PACKET: &str = concat!(
    "<!-- OAH_INTENT:BEGIN -->\n## Intent\nIntent-ID: demo\nRevision: 1\nStatus: accepted\n\n",
    "### Problem\nReports miss files.\n\n### Desired outcome\nReports include files.\n\n",
    "### Success conditions\n- AC1: The report contains the complete file list.\n\n",
    "### Constraints\nRead only.\n\n### Non-goals\nUpdating reports.\n\n### Open questions\nNone.\n\n",
    "<!-- OAH_INTENT:END -->\n## Scope\n- src/app.py\n## Plan\n## Acceptance\n## Return\n"
);

#[test]
fn missing_packet_precedes_an_invalid_ledger_and_creates_nothing() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("PACKET.md");
    let gates = root.path().join("GATES.md");
    let invalid = [0xff];
    fs::write(&gates, invalid).unwrap();

    let result = check_file(&path, Some("demo"), true);
    assert_eq!(result.problems.len(), 1);
    assert_eq!(result.problems[0].code, "OAH_INTENT_SOURCE_MISSING");
    assert!(result.intent.is_none());
    assert!(!path.exists());
    assert_eq!(fs::read(&gates).unwrap(), invalid);
}

#[test]
fn reads_a_bom_packet_with_absent_gates_without_creating_the_ledger() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("PACKET.md");
    let original = format!("\u{feff}{PACKET}");
    fs::write(&path, &original).unwrap();

    let result = check_file(&path, Some("demo"), true);
    assert!(result.problems.is_empty(), "{:?}", result.problems);
    assert_eq!(result.intent.unwrap().id, "demo");
    assert_eq!(result.scope, ["src/app.py"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert!(!root.path().join("GATES.md").exists());
}

#[test]
fn appends_the_gate_source_refusal_after_the_packet_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("PACKET.md");
    let gates = root.path().join("GATES.md");
    let draft = PACKET.replace("Status: accepted", "Status: draft");
    fs::write(&path, &draft).unwrap();
    fs::create_dir(&gates).unwrap();

    let result = check_file(&path, Some("demo"), true);
    assert_eq!(
        result
            .problems
            .iter()
            .map(|item| item.code)
            .collect::<Vec<_>>(),
        ["OAH_INTENT_NOT_ACCEPTED", "OAH_GATES_INVALID"]
    );
    assert!(
        result.problems[1]
            .message
            .starts_with("OAH_INTENT_SOURCE_INVALID:")
    );
    assert!(
        result.problems[1]
            .message
            .ends_with("is not a regular file")
    );
    assert!(gates.is_dir());
    assert_eq!(fs::read_to_string(path).unwrap(), draft);
}

#[cfg(unix)]
#[test]
fn refuses_a_dangling_gate_link_as_an_existing_invalid_source() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("PACKET.md");
    let gates = root.path().join("GATES.md");
    fs::write(&path, PACKET).unwrap();
    std::os::unix::fs::symlink("missing", &gates).unwrap();

    let result = check_file(&path, None, true);
    assert_eq!(result.problems.len(), 1);
    assert_eq!(result.problems[0].code, "OAH_GATES_INVALID");
    assert!(result.problems[0].message.contains("is a symbolic link"));
    assert!(fs::symlink_metadata(&gates).unwrap().is_symlink());
    assert!(!root.path().join("missing").exists());
}

#[test]
#[ignore = "requires CPython 3.14 and the pinned Python checkout via OAH_PACKET_ORACLE"]
fn file_outcomes_match_the_pinned_python_packet_checker() {
    use serde_json::{Value, json};
    use std::{env, process::Command};

    let root = tempfile::tempdir().unwrap();
    let cases = [
        ("missing-packet", None, Some(&[0xff][..])),
        ("invalid-utf8-packet", Some(&[0xff][..]), None),
        ("packet-without-gates", Some(PACKET.as_bytes()), None),
        (
            "malformed-gates",
            Some(PACKET.as_bytes()),
            Some(&b"- [ ] G1: check\n"[..]),
        ),
        (
            "invalid-utf8-gates",
            Some(PACKET.as_bytes()),
            Some(&[0xff][..]),
        ),
    ];
    let mut paths = Vec::new();
    for (name, packet, gates) in cases {
        let folder = root.path().join(name);
        fs::create_dir(&folder).unwrap();
        let path = folder.join("PACKET.md");
        if let Some(bytes) = packet {
            fs::write(&path, bytes).unwrap();
        }
        if let Some(bytes) = gates {
            fs::write(folder.join("GATES.md"), bytes).unwrap();
        }
        paths.push(path);
    }
    let oracle = env::var_os("OAH_PACKET_ORACLE").expect("path to the pinned Python checkout");
    let command = if cfg!(windows) {
        "python3.14.exe"
    } else {
        "python3.14"
    };
    let output = Command::new(command)
        .args([
            "-I",
            "-S",
            "-B",
            "-c",
            r#"
import json
import pathlib
import sys
sys.path.insert(0, sys.argv[1] + '/src')
from oah import packet
assert sys.version_info[:2] == (3, 14)
rows = []
for filename in sys.argv[2:]:
    result = packet.check(pathlib.Path(filename), task='demo')
    rows.append([result.intent.id if result.intent else None, result.scope,
                 [[p.code, p.level, p.message] for p in result.problems]])
print(json.dumps(rows, ensure_ascii=True))
"#,
        ])
        .arg(oracle)
        .args(&paths)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rows.len(), paths.len());
    for (path, expected) in paths.iter().zip(rows) {
        let actual = check_file(path, Some("demo"), true);
        let intent = actual.intent.map(|item| item.id);
        let problems: Vec<_> = actual
            .problems
            .into_iter()
            .map(|p| json!([p.code, p.level, p.message]))
            .collect();
        assert_eq!(
            json!([intent, actual.scope, problems]),
            expected,
            "{}",
            path.display()
        );
    }
    println!("packet_file_replay matched={0}/{0}", paths.len());
}
