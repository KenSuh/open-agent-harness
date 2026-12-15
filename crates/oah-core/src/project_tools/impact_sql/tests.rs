use super::extract;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Oracle {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    dialect: String,
    files: BTreeMap<String, String>,
    graph: Value,
}

#[test]
fn release_v1_7_14_serialized_graphs() {
    let oracle: Oracle = serde_json::from_str(include_str!("oracle.json")).unwrap();
    for case in oracle.cases {
        let graph = extract(&case.files, &case.dialect);
        let output = serde_json::to_string(&graph).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&output).unwrap(),
            case.graph,
            "{}",
            case.name
        );
        assert_eq!(
            serde_json::to_string(&extract(&case.files, &case.dialect)).unwrap(),
            output
        );
    }
}

#[test]
fn scans_deep_compound_routine_and_unfinished_comment_without_recursion() {
    let depth = 8_192;
    let text = format!(
        "CREATE TABLE inventory (id int);\nCREATE PROCEDURE update_count() {}UPDATE inventory SET id = 1;{};\n{}",
        "BEGIN ".repeat(depth),
        " END".repeat(depth),
        "/* ".repeat(depth),
    );
    let files = BTreeMap::from([("migration.sql".into(), text)]);
    let graph = serde_json::to_value(extract(&files, "sqlite")).unwrap();
    assert_eq!(
        graph["links"],
        json!([[
            "db_routine:update_count",
            "db_table:inventory",
            "uses",
            "migration.sql",
            2
        ],])
    );
    assert_eq!(
        graph["unparsed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|region| { region["line"].as_u64().unwrap() })
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
}
