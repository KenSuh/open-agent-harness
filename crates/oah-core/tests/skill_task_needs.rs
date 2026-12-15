use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use oah_core::{Coded, design_coverage as coverage, skills::task_needs as tasks};
use serde_json::{Value, json};
use tasks::{
    DesignBasis, NeedOptions, NeedsInvalid, RequirementRange, RequirementSource, TaskBasis,
    TaskSkillNeedV1,
};

const TEXT: &str = "머리🧪\u{2028}next\r\n<!-- OAH_INTENT:BEGIN -->\r\n요구🧪\r\n<!-- OAH_INTENT:END -->\r\n작업🧪\r\n";

#[test]
fn pinned_ranges_ids_and_parse_boundaries() {
    let policy = format!("sha256:{}", "a".repeat(64));
    let intent =
        json!({"id": "demo", "revision": 1, "digest": format!("sha256:{}", "b".repeat(64))});
    let mut basis = TaskBasis {
        task: "demo",
        text: TEXT,
        intent: &intent,
        scope: &["src", "문서"],
        axes: &BTreeMap::from([("initial", ("implementation", "normal"))]),
        lease: ("fixture", 1),
        design: None,
        platform: "linux",
        bound: false,
    };
    assert_eq!(
        basis.section(RequirementSource::PacketIntent).unwrap(),
        19..83
    );
    assert_eq!(
        basis
            .section(RequirementSource::PacketInstructions)
            .unwrap(),
        83..95
    );
    let mut records = tasks::derive(&basis, "initial", &policy).unwrap();
    assert_eq!(
        records[0].as_value()["id"],
        "sha256:b6ef6aa237ef9213ded68bb64a3c152d34e09e8a0d38ecbbf7d4757f7a1cd06f"
    );
    assert!(!tasks::answerable(&records[0]));
    let explicit = tasks::need(
        &basis,
        "initial",
        &policy,
        NeedOptions {
            requirement: RequirementRange {
                source: RequirementSource::PacketInstructions,
                offset: Some(84),
                length: Some(1),
            },
            tech: &[
                ("runtime", "rust"),
                ("database", "postgresql"),
                ("auth", "other:fixture"),
            ],
            constraints: &["한글🧪", "local", "한글🧪"],
            scope: Some(&["문서//./요구.md", "src/lib.rs", "src/lib.rs"]),
            required: true,
            subtask: Some("Demo_2"),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        explicit.as_value()["id"],
        "sha256:4f4e31e4fea2433f7ea06a6b5cbef5793f87d12413525cb99dcbb5b2a1d7c36c"
    );
    assert_eq!(
        explicit.as_value()["requirement"]["sha256"],
        "sha256:35af2d15ebde4d67b29569ec19749e813c76f02286afc5a2a9871c2bfbdaab32"
    );
    assert!(tasks::answerable(&explicit));
    assert!(
        tasks::installed_terms(std::slice::from_ref(&explicit)).contains(&"fixture".to_owned())
    );
    records.push(explicit);
    let data = tasks::needs_file(basis.task, &records);
    let mut raw = serde_json::to_vec(&data).unwrap();
    raw.resize(tasks::NEEDS_BYTES, b' ');
    assert_eq!(tasks::parse_needs(&raw, &basis, &policy).unwrap(), records);
    raw.push(b' ');
    assert_eq!(
        tasks::parse_needs(&raw, &basis, &policy)
            .unwrap_err()
            .reason(),
        "malformed"
    );
    let deep = format!("{}null{}", "[".repeat(32), "]".repeat(32));
    assert_eq!(
        tasks::parse_needs(deep.as_bytes(), &basis, &policy)
            .unwrap_err()
            .message(),
        "nests deeper than 32 levels"
    );
    let duplicate = data.to_string().replace(
        "\"source_digest\":",
        "\"source_digest\":null,\"source_dig\\u0065st\":",
    );
    assert_eq!(
        tasks::parse_needs(duplicate.as_bytes(), &basis, &policy)
            .unwrap_err()
            .message(),
        "is not valid JSON (a key appears twice)"
    );
    basis.text = TEXT.trim_end();
    assert_eq!(
        tasks::verify(records[0].as_value(), &basis, &policy)
            .unwrap_err()
            .reason(),
        "stale"
    );
    basis.text = "<!-- OAH_INTENT:END -->\n<!-- OAH_INTENT:BEGIN -->\n";
    assert_eq!(
        basis
            .section(RequirementSource::PacketIntent)
            .unwrap_err()
            .reason(),
        "stale"
    );
}

#[test]
fn accepted_coverage_is_explicit_and_uses_original_bytes() {
    let coverage = coverage::render(&coverage::empty("en").unwrap());
    let crlf = coverage.replace('\n', "\r\n");
    let intent = json!({"id": "demo", "revision": 1, "digest": "fixture"});
    let reference =
        json!({"project": "fiction", "design": "demo", "revision": 2, "digest": "fixture"});
    let mut basis = TaskBasis {
        task: "demo",
        text: TEXT,
        intent: &intent,
        scope: &["repo"],
        axes: &BTreeMap::from([("initial", ("implementation", "normal"))]),
        lease: ("fixture", 1),
        design: None,
        platform: "linux",
        bound: true,
    };
    assert!(
        tasks::derive(&basis, "initial", "policy")
            .unwrap()
            .is_empty()
    );
    basis.design = Some(DesignBasis::from_accepted(&reference, &coverage).unwrap());
    let result = tasks::need(
        &basis,
        "initial",
        "policy",
        NeedOptions {
            stage: Some("access"),
            check: Some("rules"),
            tech: &[("auth", "oauth")],
            ..Default::default()
        },
    )
    .unwrap();
    let (public, local) = tasks::queries(&result);
    assert_eq!(
        public,
        [json!({"text": "oauth authorization patterns", "used": {"auth": "oauth"}})]
    );
    assert_eq!(
        local,
        [
            json!({"template": "{platform} row level security", "reason": "public-term-required", "labels": ["platform"]})
        ]
    );
    basis.design = Some(DesignBasis::from_accepted(&reference, &crlf).unwrap());
    assert_eq!(
        tasks::verify(result.as_value(), &basis, "policy")
            .unwrap_err()
            .reason(),
        "stale"
    );
}

fn text(value: &Value) -> &str {
    value.as_str().expect("fixture text")
}

fn range(value: &Value) -> RequirementRange {
    if value.is_null() {
        return RequirementRange::default();
    }
    let source = match text(&value[0]) {
        "packet-intent" => RequirementSource::PacketIntent,
        "packet-instructions" => RequirementSource::PacketInstructions,
        source => panic!("unknown fixture source {source}"),
    };
    RequirementRange {
        source,
        offset: value[1].as_u64().map(|n| usize::try_from(n).unwrap()),
        length: value[2].as_u64().map(|n| usize::try_from(n).unwrap()),
    }
}

fn strings(value: &Value) -> Vec<&str> {
    value.as_array().into_iter().flatten().map(text).collect()
}

fn project(task: &str, needs: Vec<TaskSkillNeedV1>) -> Value {
    json!({
        "file": tasks::needs_file(task, &needs),
        "queries": needs.iter().map(tasks::queries).collect::<Vec<_>>(),
        "answerable": needs.iter().map(tasks::answerable).collect::<Vec<_>>(),
        "terms": tasks::installed_terms(&needs),
    })
}

fn replay(case: &Value, basis: &TaskBasis<'_>, policy: &str) -> Result<Value, NeedsInvalid> {
    let input = &case["input"];
    let needs = match text(&case["operation"]) {
        "derive" => tasks::derive(basis, text(input), policy)?,
        "requirement" => return basis.requirement(range(input)),
        "verify" => vec![tasks::verify(input, basis, policy)?],
        "parse" => {
            let raw = if let Some(text) = input[0].as_str() {
                text.as_bytes().to_vec()
            } else {
                input[0]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|byte| u8::try_from(byte.as_u64().unwrap()).unwrap())
                    .collect()
            };
            tasks::parse_needs(&raw, basis, text(&input[1]))?
        }
        "need" => {
            let tech: Vec<_> = input["tech"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|pair| (text(&pair[0]), text(&pair[1])))
                .collect();
            let paths = strings(&input["scope"]);
            vec![tasks::need(
                basis,
                input["dispatch_stage"].as_str().unwrap_or("initial"),
                policy,
                NeedOptions {
                    subtask: input["subtask"].as_str(),
                    requirement: range(&input["requirement"]),
                    tech: &tech,
                    constraints: &strings(&input["constraints"]),
                    scope: (!input["scope"].is_null()).then_some(paths.as_slice()),
                    required: input["required"] == true,
                    stage: input["stage"].as_str(),
                    check: input["check"].as_str(),
                },
            )?]
        }
        operation => panic!("unknown fixture operation {operation}"),
    };
    Ok(project(basis.task, needs))
}

#[test]
#[ignore = "requires Python 3.12+ and the local pinned v1.7.14 Git object"]
fn replay_task_needs_against_pinned_python() {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/skill_task_needs_oracle.py");
    let default_python = if cfg!(windows) {
        "python"
    } else {
        "python3.14"
    };
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| default_python.into());
    let output = Command::new(python)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-X", "utf8", "-I", "-S", "-B"])
        .arg(oracle)
        .output()
        .expect("run pinned needs oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut cases = 0;
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let scenario: Value = serde_json::from_str(line).unwrap();
        let axes: BTreeMap<_, _> = scenario["axes"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(stage, axes)| (stage.as_str(), (text(&axes[0]), text(&axes[1]))))
            .collect();
        let basis = TaskBasis {
            task: text(&scenario["task"]),
            text: text(&scenario["text"]),
            intent: &scenario["intent"],
            scope: &strings(&scenario["scope"]),
            axes: &axes,
            lease: ("fixture", 1),
            design: scenario["coverage"].as_str().map(|coverage| {
                DesignBasis::from_accepted(&scenario["design_ref"], coverage).unwrap()
            }),
            platform: text(&scenario["platform"]),
            bound: scenario["bound"] == true,
        };
        for case in scenario["cases"].as_array().unwrap() {
            let actual = replay(case, &basis, text(&scenario["policy"]))
                .unwrap_or_else(|error| json!({"code": error.code(), "reason": error.reason()}));
            assert_eq!(
                actual, case["expected"],
                "{} / {}",
                scenario["name"], case["name"]
            );
            cases += 1;
        }
    }
    assert_eq!(cases, 82);
}
