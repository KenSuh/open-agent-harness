use num_bigint::BigUint;
use oah_core::Coded;
use oah_core::design_records::{
    AcceptanceInfo, BuiltAcceptance, BuiltRevision, Current, DesignChange, DesignError, Pointer,
    ProjectRecord, RecordSource, RevisionInfo, SaveRevision, load_design,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

#[derive(Default)]
struct Files(BTreeMap<String, Vec<u8>>);

impl RecordSource for Files {
    type Error = DesignError;

    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, Self::Error> {
        Ok(self.0.get(path).cloned())
    }

    fn list_dir(&self, path: &str) -> Result<Vec<String>, Self::Error> {
        let prefix = format!("{path}/");
        Ok(self
            .0
            .keys()
            .filter_map(|path| path.strip_prefix(&prefix))
            .map(|path| path.split('/').next().unwrap().into())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect())
    }
}

impl Files {
    fn revision(&mut self, root: &str, built: BuiltRevision) -> Value {
        let directory = format!("{root}/revisions/r{}", built.info.revision);
        let parts: Vec<_> = built
            .part_files
            .iter()
            .map(|(name, data)| [name.as_str(), utf8(data)])
            .collect();
        let actual = json!({
            "file": utf8(&built.manifest_bytes), "pointer": utf8(&built.pointer_bytes),
            "digest": built.info.digest, "identifier": built.info.manifest, "parts": parts,
        });
        assert_eq!(
            Pointer::decode(&built.pointer_bytes, "pointer").unwrap(),
            built.pointer
        );
        self.0
            .insert(format!("{root}/design.json"), built.pointer_bytes);
        self.0
            .insert(format!("{directory}/revision.json"), built.manifest_bytes);
        for (name, data) in built.part_files {
            self.0.insert(format!("{directory}/{name}.md"), data);
        }
        actual
    }

    fn acceptance(&mut self, root: &str, built: BuiltAcceptance) -> Value {
        let actual = json!({
            "file": utf8(&built.record_bytes), "pointer": utf8(&built.pointer_bytes),
            "digest": built.info.digest, "identifier": built.info.record,
        });
        assert_eq!(
            Pointer::decode(&built.pointer_bytes, "pointer").unwrap(),
            built.pointer
        );
        self.0
            .insert(format!("{root}/design.json"), built.pointer_bytes);
        self.0.insert(
            format!("{root}/acceptances/a{}.json", built.info.sequence),
            built.record_bytes,
        );
        actual
    }
}

fn utf8(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

fn number(value: &Value) -> BigUint {
    value.as_str().map_or_else(
        || value.as_u64().unwrap().into(),
        |number| number.parse().unwrap(),
    )
}

fn build(files: &mut Files, case: &Value, project: &ProjectRecord) -> Result<Value, DesignError> {
    let text = |key: &str| case[key].as_str().unwrap();
    let action = text("action");
    let design = text("design");
    let root = format!(".oah/designs/{}/{design}", project.id);
    let change = DesignChange {
        reason: text("reason"),
        event: text("event"),
        at: text("at"),
    };
    let allocated = case.get("number").map_or_else(|| 99u8.into(), number);
    let parts = case["parts"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, text)| (name.clone(), text.as_str().unwrap().as_bytes().to_vec()))
        .collect();
    if action == "new" {
        let built =
            RevisionInfo::build_new(project, design, allocated, text("title"), &parts, change)?;
        return Ok(files.revision(&root, built));
    }
    let record = load_design(files, project, design)?;
    let observation = match action {
        "save" => {
            let expected = Current {
                revision: number(&case["expect_revision"]),
                digest: text("expect_digest").into(),
                manifest: record.pointer.current.manifest.clone(),
            };
            let built = RevisionInfo::build_saved(
                &record,
                SaveRevision {
                    expected: &expected,
                    revision: allocated,
                    title: case["title"].as_str(),
                    parts: &parts,
                    previous_request: case["previous_request"].as_str(),
                    origin: case["origin"].as_str().unwrap_or("save"),
                    change,
                },
            )?;
            built.map_or_else(
                || json!({"status": "unchanged"}),
                |built| files.revision(&root, built),
            )
        }
        "accept" => {
            let built = AcceptanceInfo::build(
                &record,
                &number(&case["revision"]),
                text("digest"),
                allocated,
                change,
            )?;
            built.map_or_else(
                || json!({"status": "already-accepted"}),
                |built| files.acceptance(&root, built),
            )
        }
        _ => panic!("unknown operation {action}"),
    };
    Ok(observation)
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_DESIGN_REFERENCE with the pinned v1.7.14 source"]
fn revision_build_matches_pinned_python() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/design_records_replay/design_revision_build_oracle.py");
    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-X", "utf8"])
        .arg(script)
        .arg(std::env::var_os("OAH_DESIGN_REFERENCE").expect("pinned v1.7.14 archive"))
        .output()
        .expect("run pinned Design writer");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let oracle: Value = serde_json::from_slice(&output.stdout).unwrap();
    let project = ProjectRecord::decode(
        oracle["project"].as_str().unwrap().as_bytes(),
        "project",
        "acme",
    )
    .unwrap();
    let cases = oracle["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 26);
    let mut files = Files::default();
    for case in cases {
        let actual = build(&mut files, case, &project)
            .unwrap_or_else(|error| json!({"error": error.code()}));
        assert_eq!(
            actual, case["expected"],
            "{} {}",
            case["design"], case["event"]
        );
    }
}

#[test]
fn constructor_validates_typed_and_byte_boundaries() {
    let raw = br#"{"authority":"refs/heads/main","created_at":"2026-12-10T01:02:03+00:00",
        "event":"register","former_titles":[],"id":"acme","kind":"oah-design-project","title":"ACME",
        "title_revision":1,"uid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","version":1}"#;
    let project = ProjectRecord::decode(raw, "project", "acme").unwrap();
    let at = "2026-12-10T01:02:03+00:00";
    let change = || DesignChange {
        reason: "Test",
        event: "build",
        at,
    };
    let parts = BTreeMap::from([("design".into(), b"body".to_vec())]);
    for (number, parts) in [
        (0u8.into(), parts.clone()),
        (10u8.into(), BTreeMap::from([("design".into(), vec![0xff])])),
        (
            10u8.into(),
            BTreeMap::from([("design".into(), vec![b'x'; 1024 * 1024 - 1])]),
        ),
        (BigUint::from(10u8).pow(4300), parts.clone()),
    ] {
        assert!(
            RevisionInfo::build_new(&project, "draft", number, "Title", &parts, change()).is_err()
        );
    }
    assert!(
        RevisionInfo::build_new(
            &project,
            "draft",
            1u8.into(),
            "Title",
            &parts,
            DesignChange {
                at: "malformed",
                ..change()
            }
        )
        .is_err()
    );
    let initial =
        RevisionInfo::build_new(&project, "draft", 1u8.into(), "Title", &parts, change()).unwrap();
    let mut files = Files::default();
    files.revision(".oah/designs/acme/draft", initial);
    let mut record = load_design(&files, &project, "draft").unwrap();
    let save = |expected| SaveRevision {
        expected,
        revision: 2u8.into(),
        title: Some("Changed"),
        parts: &parts,
        previous_request: None,
        origin: "save",
        change: DesignChange {
            event: "different",
            ..change()
        },
    };
    let mut expected = record.pointer.current.clone();
    expected.manifest = expected.digest.clone();
    let error = RevisionInfo::build_saved(&record, save(&expected)).unwrap_err();
    assert_eq!(error.code(), "OAH_DESIGN_CONTEXT_STALE");
    record.pointer.design = "other".into();
    let error = RevisionInfo::build_saved(&record, save(&expected)).unwrap_err();
    assert_eq!(error.code(), "OAH_DESIGN_CORRUPT");
}
