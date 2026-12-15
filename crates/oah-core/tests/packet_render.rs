use std::{env, path::Path, process::Command};

use oah_core::{
    packet_design::PacketDesign,
    packet_render::{self, Skill, StagePlan, UnavailableSkill},
};
use serde_json::Value;

const ORACLE_REF: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const ORACLE: &str = r#"
import json
import sys
from types import SimpleNamespace as Fields

assert sys.version_info[:2] == (3, 14), sys.version
sys.path.insert(0, sys.argv[1] + "/src")
from oah import packet
from oah.design.binding import PacketDesign

old = PacketDesign("acme", "0" * 32, "old", 1, "sha256:" + "0" * 64)
new = PacketDesign("acme", "1" * 32, "booking", 2, "sha256:" + "a" * 64)
heading, marker, *bullets = old.lines()
marked = "\n".join(old.lines())
legacy = "\n".join([heading, *bullets])

axes = Fields(kind="implementation", intensity="medium", reasoning="high", risk="normal")
selection = Fields(
    skills=[Fields(id="docs/한글", origin="mandatory", reasons=["선택됨", "source path"]),
            Fields(id="qa", origin="optional", reasons=[])],
    unavailable=[Fields(skill="missing", reason="찾을 수 없음"),
                 Fields(skill="optional", reason="not installed")],
    warnings=["주의 ⚠", "second warning"],
)
plans = [
    packet.StagePlan("initial implementation", "codex", axes, "sol", ("파일 범위", "two reasons"),
                     "rules", selection, "used"),
    packet.StagePlan("review", "claude", Fields(kind="review", intensity="low", reasoning="medium", risk="low"),
                     "sonnet", (), "advisory", Fields(skills=[], unavailable=[], warnings=[]),
                     "unused(no candidates)"),
]
scored = packet.plan_text(plans)
cases = [
    ("default", "A9.valid_task-id", None, [], None),
    ("max-task", "a" * 64, None, [], None),
    ("empty", "demo", "", [], None),
    ("custom", "demo", "- custom → codex", ["src/한글.rs", "docs/表 1.md"], None),
    ("substitution-order", "demo", "{{TASK}} {{PLAN}} {{SCOPE}}", ["{{PLAN}}/{{SCOPE}}"], None),
    ("trailing-lines", "demo", "- custom\n\n", ["repo"], None),
    ("unlinked-mixed-endings", "demo", "- one\r\n- two\r- three\n", [], None),
    ("linked", "demo", None, [], new),
    ("linked-with-crlf", "demo", "custom\r\n", [], new),
    ("linked-with-lone-cr", "demo", "custom\r", [], new),
    ("replace-marked", "demo", f"- before\n{marked}\n \t\n## Following\n- after", [], new),
    ("replace-legacy", "demo", f"{legacy}\n# Following\n- after", [], new),
    ("replace-malformed-marked", "demo", f"{heading}\u00a0\n{marker}\n- revision: bad", [], new),
    ("replace-first-structured", "demo", f"{heading}\nNotes.\n{marked}\n{legacy}", [], new),
    ("replace-mixed-endings", "demo", marked.replace("\n", "\r\n", 1) + "\r\n\n", [], new),
    ("replace-lone-cr-ending", "demo", marked + "\r# Following\n", [], new),
    ("replace-unicode-boundary", "demo", "intro\u2028" + marked + "\u2029# Following\n", [], new),
    ("ignore-design-in-intent", "demo", f"{packet.intent.BEGIN}\n{marked}\n{packet.intent.END}\n", [], new),
    ("scored-packet", "demo", scored, ["src/한글.rs", "repo"], new),
]
rows = [
    dict(label=label, task=task, plan=plan, scope=scope, linked=design is not None,
         expected=packet.render(task, plan=plan, scope=scope, design=design))
    for label, task, plan, scope, design in cases
]
invalid = []
for task in ("", "-x", "a/b", "a b", "한", "a\n", "a" * 65):
    try:
        packet.render(task)
    except packet.PacketError as error:
        invalid.append([task, error.code, str(error).removeprefix(error.code + ": ")])
print(json.dumps(dict(rows=rows, scored=scored, no_stages=packet.plan_text([]), invalid=invalid)))
"#;

#[test]
#[ignore = "requires the pinned Git commit and CPython 3.14 (OAH_PACKET_ORACLE_PYTHON)"]
fn packet_drafts_match_the_pinned_python_bytes() {
    let oracle = tempfile::tempdir().unwrap();
    let archive = oracle.path().join("oracle.zip");
    let output = Command::new("git")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args(["archive", "--format=zip", "--output"])
        .arg(&archive)
        .args([ORACLE_REF, "src/oah"])
        .output()
        .expect("archive the pinned Python oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let python = env::var_os("OAH_PACKET_ORACLE_PYTHON").unwrap_or_else(|| {
        if cfg!(windows) {
            "python.exe"
        } else {
            "python3.14"
        }
        .into()
    });
    let output = Command::new(python)
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(&archive)
        .output()
        .expect("run the pinned Python oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let matrix: Value = serde_json::from_slice(&output.stdout).unwrap();

    let design = PacketDesign {
        project: "acme".into(),
        uid: "1".repeat(32),
        design: "booking".into(),
        revision: 2,
        digest: format!("sha256:{}", "a".repeat(64)),
    };
    let scored = scored_plan();
    let rows = matrix["rows"].as_array().unwrap();
    let mut mismatches = Vec::new();
    for row in rows {
        let task = row["task"].as_str().unwrap();
        let label = row["label"].as_str().unwrap();
        let plan = if label == "scored-packet" {
            Some(scored.as_str())
        } else {
            row["plan"].as_str()
        };
        let scope: Vec<String> = serde_json::from_value(row["scope"].clone()).unwrap();
        let linked = row["linked"].as_bool().unwrap().then_some(&design);
        let result = packet_render::render(task, plan, &scope, linked).unwrap();
        let expected = row["expected"].as_str().unwrap();
        if result.as_bytes() != expected.as_bytes() {
            mismatches.push(label);
        }
    }
    assert_eq!(rows.len(), 19);
    assert!(
        mismatches.is_empty(),
        "pinned packet bytes differ in {mismatches:?}"
    );
    assert_eq!(
        scored.as_bytes(),
        matrix["scored"].as_str().unwrap().as_bytes()
    );
    assert_eq!(
        packet_render::plan_text(&[]).as_bytes(),
        matrix["no_stages"].as_str().unwrap().as_bytes()
    );
    let invalid: Vec<(String, String, String)> =
        serde_json::from_value(matrix["invalid"].clone()).unwrap();
    assert_eq!(invalid.len(), 7);
    for (task, code, message) in invalid {
        let error = packet_render::render(&task, None, &[], None).unwrap_err();
        assert_eq!(
            (error.code, error.message.as_str()),
            (code.as_str(), message.as_str())
        );
    }
    println!("packet draft replay matched 19 packets, 2 stage plans, and 7 task refusals");
}

fn scored_plan() -> String {
    packet_render::plan_text(&[
        StagePlan {
            stage: "initial implementation",
            engine: "codex",
            kind: "implementation",
            intensity: "medium",
            reasoning: "high",
            risk: "normal",
            tier: "sol",
            reasons: &["파일 범위".into(), "two reasons".into()],
            advice: "rules",
            skills: &[
                Skill {
                    id: "docs/한글".into(),
                    origin: "mandatory".into(),
                    reasons: vec!["선택됨".into(), "source path".into()],
                },
                Skill {
                    id: "qa".into(),
                    origin: "optional".into(),
                    reasons: vec![],
                },
            ],
            unavailable: &[
                UnavailableSkill {
                    skill: "missing".into(),
                    reason: "찾을 수 없음".into(),
                },
                UnavailableSkill {
                    skill: "optional".into(),
                    reason: "not installed".into(),
                },
            ],
            warnings: &["주의 ⚠".into(), "second warning".into()],
            rerank: "used",
        },
        StagePlan {
            stage: "review",
            engine: "claude",
            kind: "review",
            intensity: "low",
            reasoning: "medium",
            risk: "low",
            tier: "sonnet",
            reasons: &[],
            advice: "advisory",
            skills: &[],
            unavailable: &[],
            warnings: &[],
            rerank: "unused(no candidates)",
        },
    ])
}
