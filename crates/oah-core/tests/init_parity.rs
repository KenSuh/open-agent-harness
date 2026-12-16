mod init_agent_files;
mod init_file_plans;
mod init_hook_plan;
mod init_render;

use chrono::NaiveDate;
use oah_core::config::SourceConfig;
use oah_core::init::{
    QUESTIONS, RecordedAnswers, add_gitignore_entries, default_branch, plan_rules,
    recorded_answers, recorded_override_notes, render_config, resolve_answers,
};
use oah_core::rules::{ProjectFile, RulesFiles};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn answer_case(
    given: Value,
    config: Option<&str>,
    interactive: bool,
    dry_run: bool,
    replies: &[Option<&str>],
) -> Value {
    json!({
        "op": "answers", "given": given, "config": config,
        "interactive": interactive, "dry_run": dry_run, "replies": replies,
    })
}

fn answers(case: &Value) -> Value {
    let events = RefCell::new(Vec::new());
    let mut replies = case["replies"].as_array().unwrap().iter();
    let given: BTreeMap<String, bool> = case["given"]
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(key, value)| value.as_bool().map(|value| (key.clone(), value)))
        .collect();
    let recorded = case["config"]
        .as_str()
        .map(|text| {
            let config = SourceConfig::parse(text.as_bytes().to_vec(), None, None)?;
            recorded_answers(&config)
        })
        .transpose();
    let recorded = match recorded {
        Ok(recorded) => recorded,
        Err(error) => return json!({"config_error": error.to_string()}),
    };
    let result = resolve_answers(
        &given,
        recorded,
        case["interactive"].as_bool().unwrap(),
        case["dry_run"].as_bool().unwrap(),
        |prompt| {
            events.borrow_mut().push(json!(["ask", prompt]));
            replies.next()?.as_str().map(str::to_owned)
        },
        |line| events.borrow_mut().push(json!(["out", line])),
    );
    let result = match result {
        Ok(answers) => json!(
            answers
                .iter()
                .map(|(key, a)| json!([key, a.value, a.source.as_str()]))
                .collect::<Vec<_>>()
        ),
        Err(error) => json!([error.code, error.exit_code, error.to_string()]),
    };
    json!({"events": events.into_inner(), "result": result})
}

fn run_case(case: &Value) -> Value {
    let file_bytes = |key| case[key].as_str().map(|value| value.as_bytes().to_vec());
    let file = |key| file_bytes(key).map_or(ProjectFile::Missing, ProjectFile::Regular);
    match case["op"].as_str().unwrap() {
        "questions" => json!(QUESTIONS.map(|q| json!([
            q.key,
            q.title,
            q.what,
            q.prompt,
            q.default,
            q.recorded,
            q.flag_yes(),
            q.flag_no(),
        ]))),
        "answers" => answers(case),
        "config" => json!(render_config(
            case["branch"].as_str().unwrap(),
            case["how"].as_str().unwrap(),
            RecordedAnswers {
                jev: case["jev"].as_bool().unwrap(),
                skill_updates: case["skills"].as_bool().unwrap(),
                tool_updates: case["tools"].as_bool().unwrap(),
            },
            NaiveDate::parse_from_str(case["date"].as_str().unwrap(), "%Y-%m-%d").unwrap(),
        )),
        "branch" => {
            let mut calls = Vec::new();
            let selection = default_branch(|args| {
                let command = args.join(" ");
                calls.push(command.clone());
                case["outputs"][command].as_str().map(str::to_owned)
            });
            json!([selection, calls])
        }
        "ignore" => {
            let bytes: Option<Vec<u8>> = serde_json::from_value(case["bytes"].clone()).unwrap();
            let copy = case["unlazy"].as_bool().unwrap();
            match add_gitignore_entries(bytes.as_deref(), copy) {
                Ok(update) => {
                    let again = add_gitignore_entries(update.as_deref().or(bytes.as_deref()), copy)
                        .unwrap();
                    json!([update, again])
                }
                Err(_) => json!("invalid UTF-8"),
            }
        }
        "rules" => {
            let plan = plan_rules(
                &RulesFiles {
                    agents: file("agents"),
                    claude: file("claude"),
                    local_rules: file_bytes("local"),
                },
                case["lang"].as_str(),
            )
            .unwrap();
            json!([
                plan.lang.as_str(),
                plan.agents_after,
                plan.claude_after,
                plan.block_bytes,
            ])
        }
        "plan_files" => init_file_plans::run_case(case),
        "render" => init_render::run_case(case),
        other => init_agent_files::run_case(other, case),
    }
}

fn cases() -> Vec<Value> {
    let flags = json!({
        "agents": false, "hooks": true, "unlazy": false, "graph": true, "ci": false,
        "orca": true, "aside": false, "jev": true, "skill_updates": false, "tool_updates": true,
    });
    let replies = [
        Some(""),
        Some("N"),
        Some("\u{1c}YeS\u{a0}"),
        Some("bad"),
        Some("y"),
        Some(""),
        Some(""),
        Some("no"),
        Some(""),
        Some("YES"),
        Some(""),
        Some("n"),
    ];
    let mut cases = vec![
        json!({"op": "questions"}),
        answer_case(json!({}), None, true, false, &replies),
        answer_case(json!({"agents":true}), None, true, false, &[None]),
        answer_case(json!({}), None, true, false, &[Some("?"); 5]),
        answer_case(flags.clone(), None, false, false, &[]),
        answer_case(json!({"ci":true}), None, false, false, &[]),
        answer_case(json!({"ci":true, "agents":null}), None, false, true, &[]),
        answer_case(
            json!({"jev":true, "skill_updates":false}),
            None,
            true,
            true,
            &[],
        ),
        answer_case(flags.clone(), Some(""), false, false, &[]),
        answer_case(
            flags,
            Some(
                "[rerank]\nenabled=true\nprovider='typesafe'\n[skills]\nauto_update=false\n[updates]\nafter_finish=true\n",
            ),
            false,
            true,
            &[],
        ),
        answer_case(
            json!({}),
            Some(
                "[rerank]\nenabled=true\nprovider='Typesafe'\n[skills.discovery]\nmax_queries=3\n",
            ),
            false,
            true,
            &[],
        ),
        answer_case(
            json!({}),
            Some("[skills]\nauto_update=3\n"),
            false,
            true,
            &[],
        ),
        answer_case(
            json!({}),
            Some("[skills.file_kinds]\n'.py'=3\n"),
            false,
            true,
            &[],
        ),
        answer_case(
            json!({}),
            Some("[updates]\ntimeout_seconds='wrong'\n"),
            false,
            true,
            &[],
        ),
        json!({"op":"config","branch":"trunk","how":"from origin/HEAD","date":"2024-02-29","jev":true,"skills":false,"tools":true}),
        json!({"op":"config","branch":"기능/특수\"\\{{BRANCH_HOW}}","how":"{{RERANK}}","date":"0009-01-02","jev":false,"skills":true,"tools":false}),
        json!({"op":"branch","outputs":{"remote":"mirror\norigin\n","symbolic-ref --quiet --short refs/remotes/origin/HEAD":"origin/기본\n","rev-parse --verify --quiet refs/heads/main":"id"}}),
        json!({"op":"branch","outputs":{"remote":"upstream\r\n","symbolic-ref --quiet --short refs/remotes/upstream/HEAD":"another/main","rev-parse --verify --quiet refs/remotes/upstream/master":"id","rev-parse --verify --quiet refs/heads/main":"id"}}),
        json!({"op":"branch","outputs":{"remote":"one\ntwo\n","rev-parse --verify --quiet refs/remotes/one/main":"unused","rev-parse --verify --quiet refs/heads/main":"id","rev-parse --verify --quiet refs/heads/master":"id"}}),
        json!({"op":"branch","outputs":{"symbolic-ref --quiet --short HEAD":"  topic/예제\r\n"}}),
        json!({"op":"branch","outputs":{}}),
        json!({"op":"rules"}),
        json!({"op":"rules","lang":"ko","agents":"# User\r\nText","claude":"# Claude\r\n","local":"지역 규칙\r\nsecond\rlast\n"}),
        json!({"op":"rules","agents":concat!("# User\n\n<!-- OAH:RULES:BEGIN v1 -->\r\n",
            "<!-- oah rules lang=ko; original -->\r\nold\r\n<!-- OAH:RULES:END -->\r\nTail\n"),
            "claude":"@AGENTS.md\n"}),
        json!({"op":"rules","lang":"en","agents":concat!("<!-- OAH:RULES:BEGIN v1 -->\n",
            "<!-- oah rules lang=ko; original -->\nold\n<!-- OAH:RULES:END -->")}),
    ];
    for (bytes, unlazy) in [
        (None, false),
        (Some(b"".as_slice()), true),
        (Some(b"# User\r\n.env \r\n*.key\n!important.key"), true),
        (Some(b"# User\n*.pem\r\n\n"), false),
        (Some(b" \t\x0b\x0c"), false),
        (
            Some(b"# User\r.env\x1c.env.*\xe2\x80\xa8*.pem\xc2\x85*.key"),
            false,
        ),
        (Some(b"# User\r\n\r\n\r\n"), true),
        (Some(&[0xff]), false),
    ] {
        cases.push(json!({"op":"ignore","bytes":bytes,"unlazy":unlazy}));
    }
    cases
}

#[test]
fn dry_run_and_recorded_answers_work_without_an_oracle() {
    let config =
        SourceConfig::parse(b"[skills]\nauto_update=false\n".to_vec(), None, None).unwrap();
    let given = BTreeMap::from([("skill_updates".into(), true), ("ci".into(), true)]);
    let resolved = resolve_answers(
        &given,
        Some(recorded_answers(&config).unwrap()),
        true,
        true,
        |_| panic!("dry run asked a question"),
        |_| panic!("dry run printed a question"),
    )
    .unwrap();
    let names: Vec<_> = resolved.iter().map(|(name, _)| *name).collect();
    assert_eq!(names, QUESTIONS.map(|question| question.key));
    assert!(resolved[0].1.value);
    assert!(resolved[4].1.value);
    assert!(!resolved[7].1.value);
    assert!(!resolved[8].1.value);
    assert!(!resolved[9].1.value);
    assert_eq!(
        recorded_override_notes(&resolved, &given),
        [
            "--with-skill-updates was not applied: .oah/config.toml already records this answer, and init does not edit an existing config. Edit the file, or pass --force to rewrite it."
        ]
    );
}

#[test]
fn output_bytes_and_idempotence_work_without_an_oracle() {
    let original = b"# Existing\r\n.env";
    let updated = add_gitignore_entries(Some(original), true)
        .unwrap()
        .unwrap();
    let text = std::str::from_utf8(&updated).unwrap();
    assert!(text.starts_with("# Existing\r\n.env\r\n\r\n# oah gate"));
    assert!(text.ends_with(".agents/skills/unlazy/\r\n"));
    assert_eq!(text.matches("\r\n.env\r\n").count(), 1);
    assert_eq!(add_gitignore_entries(Some(&updated), true).unwrap(), None);
    let config = render_config(
        "topic/한글",
        "from origin/HEAD",
        RecordedAnswers {
            jev: false,
            skill_updates: true,
            tool_updates: false,
        },
        NaiveDate::from_ymd_opt(2024, 2, 29).unwrap(),
    );
    assert!(config.contains("default_branch = \"topic/한글\"\n"));
    assert!(config.contains("2024-02-29"));
    assert!(!config.contains('\r'));
}

#[test]
#[ignore = "requires pinned v1.7.14 Git objects and OAH_INIT_ORACLE_PYTHON"]
fn pinned_python_init_parity() {
    let mut cases = cases();
    cases.extend(init_agent_files::cases());
    cases.extend(init_file_plans::cases());
    assert_pinned_cases(&cases);
}

#[test]
#[ignore = "requires pinned v1.7.14 Git objects and OAH_INIT_ORACLE_PYTHON"]
fn pinned_python_init_render_parity() {
    assert_pinned_cases(&init_render::cases());
}

fn pinned_results(cases: &[Value]) -> Vec<Value> {
    let python = std::env::var_os("OAH_INIT_ORACLE_PYTHON")
        .expect("set OAH_INIT_ORACLE_PYTHON to Python 3.11+");
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut child = Command::new(python)
        .current_dir(crate_root.join("../.."))
        .args(["-I", "-B", "-S", "-X", "utf8"])
        .arg(crate_root.join("tests/init_oracle.py"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the local Python init oracle");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(cases).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn assert_pinned_cases(cases: &[Value]) {
    let reference = pinned_results(cases);
    assert_eq!(cases.len(), reference.len());
    for (index, (case, expected)) in cases.iter().zip(reference).enumerate() {
        let actual = run_case(case);
        if case["op"] == "render" {
            let name = &case["name"];
            for key in ["changes", "map_action", "outcomes"] {
                assert_eq!(actual[key], expected[key], "{name}: {key}");
            }
            let actual = actual["lines"].as_array().unwrap();
            let expected = expected["lines"].as_array().unwrap();
            for (line, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                assert_eq!(actual, expected, "{name}: line {}", line + 1);
            }
            assert_eq!(actual.len(), expected.len(), "{name}: line count");
        } else {
            assert_eq!(actual, expected, "case {index}: {case}");
        }
    }
    eprintln!("{} synthetic cases matched pinned v1.7.14", cases.len());
}
