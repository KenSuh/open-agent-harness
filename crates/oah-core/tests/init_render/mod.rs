use oah_core::init::render::{
    AsideFact, CiFact, CompanionFact, HookFact, Outcome, RenderPlan, RuleFact, SignInFact,
    ToolFact, UnlazyFact, render_plan, summary,
};
use oah_core::init::{Answer, AnswerSource, FileAction, FileChange, FileGroup};
use serde_json::{Value, json};

fn s(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn strings(value: &Value) -> Vec<String> {
    rows(value).iter().map(|item| s(item).into()).collect()
}

fn bytes(value: &Value) -> Option<Vec<u8>> {
    if value.is_null() {
        None
    } else if let Some(text) = value.as_str() {
        Some(text.as_bytes().into())
    } else {
        Some(serde_json::from_value(value.clone()).unwrap())
    }
}

fn file(row: &Value) -> FileChange {
    FileChange {
        action: match s(&row[0]) {
            "create" => FileAction::Create,
            "replace" => FileAction::Replace,
            "update" => FileAction::Update,
            "keep" => FileAction::Keep,
            "unchanged" => FileAction::Unchanged,
            "blocked" => FileAction::Blocked,
            unexpected => panic!("unexpected fixture action: {unexpected}"),
        },
        group: match s(&row[1]) {
            "gitignore" => FileGroup::Gitignore,
            "config" => FileGroup::Config,
            "wiki" => FileGroup::Wiki,
            unexpected => panic!("unexpected fixture group: {unexpected}"),
        },
        path: s(&row[2]).into(),
        target: s(&row[3]).into(),
        before: bytes(&row[4]),
        data: bytes(&row[5]),
        note: s(&row[6]).into(),
    }
}

pub(super) fn run_case(case: &Value) -> Value {
    let answers = rows(&case["answers"])
        .iter()
        .map(|row| {
            let key = oah_core::init::QUESTIONS
                .iter()
                .find(|question| question.key == s(&row[0]))
                .unwrap()
                .key;
            let source = match s(&row[2]) {
                "flag" => AnswerSource::Flag,
                "asked" => AnswerSource::Asked,
                "config" => AnswerSource::Config,
                "default" => AnswerSource::Default,
                unexpected => panic!("unexpected fixture answer source: {unexpected}"),
            };
            (
                key,
                Answer {
                    value: row[1].as_bool().unwrap(),
                    source,
                },
            )
        })
        .collect();
    let agents = &case["rules"][0];
    let claude = &case["rules"][1];
    let aside = &case["aside"];
    let unlazy = &case["unlazy"];
    let ci = &case["ci"];
    let plan = RenderPlan {
        root: s(&case["root"]).into(),
        answers,
        notes: strings(&case["notes"]),
        files: rows(&case["files"]).iter().map(file).collect(),
        tool_steps: rows(&case["tools"])
            .iter()
            .map(|row| ToolFact {
                name: s(&row[0]).into(),
                requirement: s(&row[1]).into(),
                purpose: s(&row[2]).into(),
                display: s(&row[3]).into(),
                url: s(&row[4]).into(),
                note: s(&row[5]).into(),
                manual: row[6].as_bool().unwrap(),
            })
            .collect(),
        sign_ins: rows(&case["sign_ins"])
            .iter()
            .map(|row| SignInFact {
                name: s(&row[0]).into(),
                check: strings(&row[1]).join(" "),
                login: s(&row[2]).into(),
            })
            .collect(),
        rules: RuleFact {
            lang: "ko".into(),
            block_bytes: 42,
            agents: s(&agents[0]).into(),
            target_agents: s(&agents[1]).into(),
            agents_before: bytes(&agents[2]),
            agents_after: bytes(&agents[3]),
            claude: s(&claude[0]).into(),
            target_claude: s(&claude[1]).into(),
            claude_before: bytes(&claude[2]),
            claude_after: bytes(&claude[3]),
        },
        aside: (!aside.is_null()).then(|| AsideFact {
            local: file(&aside[0]),
            agents: s(&aside[1]).into(),
            claude: s(&aside[2]).into(),
            block_bytes: aside[3].as_u64().unwrap().try_into().unwrap(),
        }),
        hooks: rows(&case["hooks"])
            .iter()
            .map(|row| HookFact {
                action: s(&row[0]).into(),
                kind: s(&row[1]).into(),
                path: s(&row[2]).into(),
                target: s(&row[3]).into(),
                before: bytes(&row[4]),
                data: bytes(&row[5]),
                note: s(&row[6]).into(),
                diff: s(&row[7]).into(),
            })
            .collect(),
        unlazy: (!unlazy.is_null()).then(|| UnlazyFact {
            action: s(&unlazy[0]).into(),
            note: s(&unlazy[1]).into(),
            backup: s(&unlazy[2]).into(),
            digest: s(&unlazy[3]).into(),
            runs: strings(&unlazy[4]),
        }),
        ci: (!ci.is_null()).then(|| CiFact {
            action: s(&ci[0]).into(),
            target: s(&ci[1]).into(),
            before: bytes(&ci[2]),
            text: s(&ci[3]).into(),
            note: s(&ci[4]).into(),
        }),
        apps: strings(&case["apps"]),
        companions: rows(&case["companions"])
            .iter()
            .map(|row| CompanionFact {
                key: s(&row[0]).into(),
                app: s(&row[1]).into(),
                title: s(&row[2]).into(),
                global_write: row[3].as_bool().unwrap(),
                display: row[4].as_str().map(str::to_owned),
                instruction: s(&row[5]).into(),
                source: s(&row[6]).into(),
                check: row[7].is_array().then(|| strings(&row[7])),
                project: row[8].as_str().map(str::to_owned),
            })
            .collect(),
        branch: s(&case["branch"][0]).into(),
        how: s(&case["branch"][1]).into(),
        map_state: s(&case["map"][0]).into(),
        map_reason: s(&case["map"][1]).into(),
    };
    let outcomes: Vec<_> = rows(&case["outcomes"])
        .iter()
        .map(|row| {
            summary(&Outcome {
                changed: row[0].as_u64().unwrap().try_into().unwrap(),
                pending: strings(&row[1]),
                impact: s(&row[2]).into(),
            })
        })
        .collect();
    json!({"lines": render_plan(&plan), "changes": plan.changes(), "map_action": plan.map_action(), "outcomes": outcomes})
}

pub(super) fn cases() -> Vec<Value> {
    let mut cases: Vec<Value> =
        serde_json::from_str(include_str!("../init_render_cases.json")).unwrap();
    let previews = cases
        .iter_mut()
        .find(|case| case["name"] == "unified diff and privacy boundaries")
        .unwrap();
    let repeated = "repeat\n".repeat(210);
    let before = format!("head\n{repeated}old mark\n");
    let after = format!("new head\n{repeated}new mark\n");
    previews["files"].as_array_mut().unwrap().push(json!([
        "replace",
        "wiki",
        "notes/autojunk.md",
        "",
        before,
        after,
        "",
    ]));
    cases
}
