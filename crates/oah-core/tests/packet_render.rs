use std::{env, fs, path::Path, process::Command, sync::Arc};

use oah_core::{
    app::{self, Session},
    dto::{JevInput, WorkflowProjectReq},
    net::{RecordingTransport, Response},
    packet_design::PacketDesign,
    packet_render::{self, Skill, StagePlan, StagePlanOptions, UnavailableSkill, stage_plans},
    paths::{Env, canonical_folder},
    tasks::{CancelToken, NoProgress},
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

fn oracle_matrix(base: &Path, script: &str) -> Value {
    let archive = base.join("oracle.zip");
    let output = Command::new("git")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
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
    let safe_env = ["PATH", "SYSTEMROOT", "WINDIR"]
        .into_iter()
        .filter_map(|name| env::var_os(name).map(|value| (name, value)));
    let output = Command::new(python)
        .env_clear()
        .envs(safe_env)
        .args(["-I", "-S", "-B", "-c", script])
        .arg(&archive)
        .arg(base)
        .output()
        .expect("run the pinned Python oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
#[ignore = "requires the pinned Git commit and CPython 3.14 (OAH_PACKET_ORACLE_PYTHON)"]
fn packet_drafts_match_the_pinned_python_bytes() {
    let oracle = tempfile::tempdir().unwrap();
    let matrix = oracle_matrix(oracle.path(), ORACLE);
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

#[test]
#[ignore = "requires the pinned Git commit and CPython 3.14 (OAH_PACKET_ORACLE_PYTHON)"]
fn packet_stage_plans_match_the_pinned_python_bytes_and_warnings() {
    let fixture = tempfile::tempdir().unwrap();
    let base = canonical_folder(fixture.path()).unwrap();
    let home = base.join("home");
    let expected = oracle_matrix(&base, include_str!("packet_stages_oracle.py"));
    let rows = expected["plans"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    for row in rows {
        let name = row["name"].as_str().unwrap();
        let repo = base.join(name);
        let state = repo.join(".git").join("oah");
        let env = Env::new(&repo)
            .unwrap()
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("XDG_CONFIG_HOME", &home)
            .with("LOCALAPPDATA", &home)
            .with("OAH_HOME", home.join("oah"));
        let transport = Arc::new(RecordingTransport::new());
        let session = Session::with_transport(env, transport.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);
        let scope: Vec<String> = serde_json::from_value(row["scope"].clone()).unwrap();
        let paths: Vec<_> = scope.iter().map(String::as_str).collect();
        let args = &row["args"];
        let options = StagePlanOptions {
            kind: args["kind"].as_str(),
            intensity: args["intensity"].as_str(),
            reasoning: args["reasoning"].as_str(),
            risk: args["risk"].as_str(),
            no_rerank: args["no_rerank"].as_bool().unwrap(),
        };
        let config = repo.join(".oah/config.toml");
        let telemetry = state.join("skills-telemetry.jsonl");
        let existing_config = fs::read(&config).ok();
        let existing_log = fs::read(&telemetry).unwrap_or_default();
        assert_eq!(row["had_log"].as_bool().unwrap(), !existing_log.is_empty());
        let actual = stage_plans(&ctx, &repo, &state, &paths, options, |notice| {
            panic!("{name}: unexpected advice notice: {notice}")
        })
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        let plan = actual.plan_text();
        assert_eq!(plan, row["plan"].as_str().unwrap(), "{name}: plan bytes");
        assert_eq!(
            packet_render::render("trial", Some(&plan), &scope, None).unwrap(),
            row["packet"].as_str().unwrap(),
            "{name}: packet bytes"
        );
        assert_eq!(
            serde_json::json!(actual.warnings),
            row["warnings"],
            "{name}: stage settings warnings"
        );
        let order: Vec<_> = actual.stages.iter().map(|stage| stage.stage).collect();
        assert_eq!(
            serde_json::json!(order),
            row["order"],
            "{name}: stage order"
        );
        let warnings: Vec<_> = actual.stages.iter().map(|stage| &stage.warnings).collect();
        assert_eq!(
            serde_json::json!(warnings),
            row["selection_warnings"],
            "{name}: stage selection warnings"
        );
        assert!(
            transport.requests().is_empty(),
            "{name}: unexpected provider request"
        );
        assert_eq!(
            fs::read(&config).ok(),
            existing_config,
            "{name}: config changed"
        );
        assert!(
            !repo.join(".oah/tasks").exists(),
            "{name}: packet published"
        );

        let recorded = fs::read(&telemetry).unwrap_or_default();
        let added = recorded.strip_prefix(existing_log.as_slice()).unwrap();
        let records: Vec<_> = std::str::from_utf8(added)
            .unwrap()
            .lines()
            .map(|line| {
                let mut record: Value = serde_json::from_str(line).unwrap();
                assert!(record.as_object_mut().unwrap().remove("at").is_some());
                record
            })
            .collect();
        assert_eq!(
            serde_json::json!(records),
            row["telemetry"],
            "{name}: telemetry"
        );
    }
    println!(
        "packet stage replay matched {} pinned plans and packets, including warnings and telemetry",
        rows.len()
    );
    compare_skill_ranking(&base, &home, &expected["ranking"]);
}

fn compare_skill_ranking(base: &Path, home: &Path, ranking: &Value) {
    const KEY: &str = "synthetic-transport-sentinel";
    const URL: &str = "https://api.typesafe.ai/v1/systemone";
    let rows = ranking.as_array().unwrap();
    for row in rows {
        let name = row["name"].as_str().unwrap();
        let repo = base.join(format!("rank-{name}"));
        let state = repo.join(".git/oah");
        let mut env = Env::new(&repo)
            .unwrap()
            .with("HOME", home)
            .with("USERPROFILE", home)
            .with("XDG_CONFIG_HOME", home)
            .with("LOCALAPPDATA", home)
            .with("OAH_HOME", home.join("oah"))
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with("TYPESAFE_API_KEY", KEY);
        for name in ["PATH", "SYSTEMROOT", "WINDIR"] {
            if let Some(value) = env::var_os(name) {
                env.set(name, value);
            }
        }
        let transport = Arc::new(RecordingTransport::new());
        let body = if row["oversized"] == true {
            vec![b'x'; 4 * 1024 * 1024 + 1]
        } else {
            serde_json::to_vec(&row["reply"]).unwrap()
        };
        let status = u16::try_from(row["http"].as_u64().unwrap()).unwrap();
        transport.answer(URL, Response::new(status, body));
        let session = Session::with_transport(env, transport.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);
        if row["consent"] == true {
            let project_id = app::project_open(&ctx, &repo).unwrap().id;
            let action = |input| {
                app::project_jev_action(
                    &ctx,
                    WorkflowProjectReq {
                        project_id: project_id.clone(),
                        input,
                    },
                )
                .unwrap()
                .result
            };
            let approval =
                action(serde_json::from_str(r#"{"kind":"prepare","scopes":["skills"]}"#).unwrap());
            assert!(approval.ok, "{name}: {}", approval.status);
            let enabled = action(JevInput::Enable {
                token: approval.token.unwrap(),
            });
            assert!(enabled.ok, "{name}: {}", enabled.status);
        }

        let options = StagePlanOptions {
            no_rerank: row["opt_out"].as_bool().unwrap(),
            ..StagePlanOptions::default()
        };
        for expected in row["results"].as_array().unwrap() {
            let actual = stage_plans(&ctx, &repo, &state, &[], options, |_| {
                panic!("{name}: Skills approval must not enable difficulty advice")
            })
            .unwrap_or_else(|error| panic!("{name}: {error}"));
            let [stage] = actual.stages.as_slice() else {
                panic!("{name}: expected a single packet stage")
            };
            let skills: Vec<_> = stage
                .skills
                .iter()
                .map(|skill| (&skill.id, &skill.origin, &skill.reasons))
                .collect();
            assert_eq!(stage.rerank, expected["status"].as_str().unwrap(), "{name}");
            assert_eq!(serde_json::json!(skills), expected["skills"], "{name}");
        }

        let requests = transport.requests();
        let expected = row["calls"].as_array().unwrap();
        assert_eq!(requests.len(), expected.len(), "{name}: request count");
        for (actual, expected) in requests.iter().zip(expected) {
            let body: Value = serde_json::from_slice(actual.body().unwrap()).unwrap();
            assert_eq!(body, expected["body"], "{name}: POST body");
            assert_eq!(actual.url, expected["url"].as_str().unwrap(), "{name}");
            assert_eq!(
                actual.deadline.as_secs_f64(),
                expected["timeout"].as_f64().unwrap(),
                "{name}"
            );
            assert_eq!(actual.limit, 4 * 1024 * 1024, "{name}");
            assert_eq!(
                actual.header_value("content-type"),
                Some("application/json")
            );
            assert_eq!(
                actual.header_value("authorization"),
                Some("Bearer synthetic-transport-sentinel")
            );
        }
    }
    println!(
        "packet skill ranking matched {} pinned synthetic cases",
        rows.len()
    );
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
