use oah_core::intent::{self, Status};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, process::Command};

fn observe(text: &str) -> Value {
    let parsed = match intent::parse(text) {
        Ok(found) => json!({
            "id": found.id,
            "revision": found.revision.to_string(),
            "status": match found.status {
                Status::Draft => "draft",
                Status::Accepted => "accepted",
            },
            "section": found.section,
            "digest": found.digest,
            "acs": found.acs().collect::<Vec<_>>(),
            "conditions": found.conditions,
            "line": found.line(),
        }),
        Err(error) => json!({
            "problems": error.problems.iter().map(|problem| json!({
                "code": problem.code,
                "message": problem.message,
                "level": problem.level,
            })).collect::<Vec<_>>(),
            "message": error.to_string(),
        }),
    };
    json!({
        "parse": parsed,
        "normalized": intent::normalize_newlines(text),
        "digest": intent::digest_of(text),
    })
}

#[test]
#[ignore = "requires the CPython 3.14 diagnostic profile"]
fn matches_the_public_python_parser() {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/intent_replay/oracle.py");
    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B"])
        .arg(oracle)
        .output()
        .expect("run the Intent oracle with python3.14 on PATH");
    assert!(
        output.status.success(),
        "Intent oracle exited with {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let mut lines = std::str::from_utf8(&output.stdout)
        .expect("UTF-8 oracle output")
        .lines();
    let profile = lines.next().expect("Python diagnostic profile");

    let mut counts = BTreeMap::new();
    for line in lines {
        let (group, text, python): (&str, String, Value) =
            serde_json::from_str(line).expect("oracle case");
        let count = counts.entry(group).or_insert(0);
        *count += 1;
        let rust = observe(&text);
        if rust != python {
            let differing_fields: Vec<_> = ["parse", "normalized", "digest"]
                .into_iter()
                .filter(|key| rust[*key] != python[*key])
                .collect();
            panic!("Intent replay {group} case {count} differs in {differing_fields:?}");
        }
    }
    assert_eq!(
        counts,
        BTreeMap::from([
            ("public", 44),
            ("boundary", 153),
            ("seeded", 512),
            ("unicode", 1)
        ])
    );
    let total = counts.values().sum::<usize>();
    println!(
        "intent_replay matched={total}/{total} public={} boundary={} seeded={} unicode={} ({profile})",
        counts["public"], counts["boundary"], counts["seeded"], counts["unicode"]
    );
}
