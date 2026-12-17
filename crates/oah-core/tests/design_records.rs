use num_bigint::BigUint;
use oah_core::Coded;
use oah_core::design_records::{
    AcceptanceInfo, DesignError, DesignErrorKind, MAX_DIRECTORY_ENTRIES, MAX_RECORD_BYTES, Pointer,
    ProjectRecord, RecordSource, RevisionInfo, load_design, load_project,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

const PROJECT: &str = ".oah/designs/acme/project.json";
const POINTER: &str = ".oah/designs/acme/booking/design.json";
const R1: &str = ".oah/designs/acme/booking/revisions/r1/revision.json";
const A2: &str = ".oah/designs/acme/booking/acceptances/a2.json";
const REVISIONS: &str = ".oah/designs/acme/booking/revisions";
const ACCEPTANCES: &str = ".oah/designs/acme/booking/acceptances";

#[derive(Default)]
struct Source {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeMap<String, Vec<String>>,
    calls: RefCell<Vec<String>>,
    unavailable: Option<String>,
}

impl RecordSource for Source {
    type Error = DesignError;

    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, DesignError> {
        self.calls.borrow_mut().push(path.into());
        if self.unavailable.as_deref() == Some(path) {
            return Err(DesignError {
                kind: DesignErrorKind::Limit,
                path: path.into(),
                problem: "adapter limit".into(),
            });
        }
        Ok(self.files.get(path).cloned())
    }

    fn list_dir(&self, path: &str) -> Result<Vec<String>, DesignError> {
        self.calls.borrow_mut().push(path.into());
        Ok(self.dirs.get(path).cloned().unwrap_or_default())
    }
}

fn fixture() -> Source {
    let objects: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("design_records_replay/booking.json")).unwrap();
    Source {
        files: objects
            .into_iter()
            .map(|(path, data)| (path, serde_json::to_vec(&data).unwrap()))
            .collect(),
        ..Source::default()
    }
}

#[test]
fn sparse_chains_keep_raw_bytes_and_order_orphans_numerically() {
    let mut source = fixture();
    source.dirs.insert(
        REVISIONS.into(),
        ["r21", "r1", "r02", "r²", "r6", "r٦", "r0", "r10"]
            .map(String::from)
            .into(),
    );
    source.dirs.insert(
        ACCEPTANCES.into(),
        ["a7.json", "a19.json", "a3.json", "a01.json", "a².json"]
            .map(String::from)
            .into(),
    );
    let project = load_project(&source, "acme").unwrap();
    let design = load_design(&source, &project, "booking").unwrap();
    assert_eq!(project.record_bytes, source.files[PROJECT]);
    assert_eq!(design.pointer_bytes, source.files[POINTER]);
    assert_eq!(project.authority, "refs/heads/정본");
    assert_eq!(design.status(), "draft");
    assert_eq!(design.current().revision, BigUint::from(10u8));
    assert_eq!(design.accepted().unwrap().revision, BigUint::from(3u8));
    assert_eq!(
        design
            .chain()
            .iter()
            .map(|r| r.revision.to_string())
            .collect::<Vec<_>>(),
        ["10", "3", "1"]
    );
    assert_eq!(
        design
            .acceptances()
            .iter()
            .map(|a| a.sequence.to_string())
            .collect::<Vec<_>>(),
        ["2", "7"]
    );
    assert_eq!(design.revision(&1u8.into()).unwrap().reason, " Initial ");
    assert!(design.revision(&6u8.into()).is_none());
    assert_eq!(
        design.orphans,
        [
            format!("{REVISIONS}/r6"),
            format!("{REVISIONS}/r21"),
            format!("{ACCEPTANCES}/a3.json"),
            format!("{ACCEPTANCES}/a19.json"),
        ]
    );
    assert!(!design.numbers.contains(&3u8.into()));
    assert!(!design.sequences.contains(&2u8.into()));
}

#[test]
fn only_missing_roots_are_not_found() {
    for path in [PROJECT, POINTER, R1, A2] {
        let mut source = fixture();
        source.files.remove(path);
        let error = load_project(&source, "acme")
            .and_then(|project| load_design(&source, &project, "booking").map(|_| ()))
            .unwrap_err();
        assert_eq!(error.path, path);
        if matches!(path, PROJECT | POINTER) {
            assert_eq!(
                (error.code(), error.exit_code()),
                ("OAH_DESIGN_NOT_FOUND", 1)
            );
        } else {
            assert_eq!(
                (error.code(), error.exit_code()),
                ("OAH_DESIGN_CORRUPT", 69)
            );
            assert!(error.to_string().contains("history names it"));
        }
    }
}

#[test]
fn edits_to_old_metadata_break_the_child_link() {
    for (path, field, reason) in [(R1, "manifest", "saved"), (A2, "record", "accepted")] {
        let mut source = fixture();
        let mut data: Value = serde_json::from_slice(&source.files[path]).unwrap();
        data["reason"] = json!(reason);
        source
            .files
            .insert(path.into(), serde_json::to_vec(&data).unwrap());
        let project = load_project(&source, "acme").unwrap();
        let error = load_design(&source, &project, "booking").unwrap_err();
        assert_eq!(error.path, path);
        assert!(error.problem.contains(&format!("{field} digest differs")));
    }
}

#[test]
fn source_failures_on_listed_files_propagate_before_history_validation() {
    let mut source = fixture();
    source.files.insert(R1.into(), b"{".to_vec());
    source
        .dirs
        .insert(REVISIONS.into(), vec!["r5".into(), "r1".into()]);
    source.unavailable = Some(format!("{REVISIONS}/r5/revision.json"));
    let project = load_project(&source, "acme").unwrap();
    let error = load_design(&source, &project, "booking").unwrap_err();
    assert_eq!(error.problem, "adapter limit");
    assert_eq!(source.calls.borrow()[3], R1);
    assert_eq!(source.calls.borrow().len(), 5);
}

#[test]
fn path_components_are_validated_before_reads() {
    let source = fixture();
    let project = load_project(&source, "acme").unwrap();
    for bad in ["", ".", "../other", "a/b", "a--b", "LPT1", "com9", "a\n"] {
        assert_eq!(
            load_project(&source, bad).unwrap_err().kind,
            DesignErrorKind::InvalidId
        );
        assert_eq!(
            load_design(&source, &project, bad).unwrap_err().kind,
            DesignErrorKind::InvalidId
        );
    }
    assert_eq!(*source.calls.borrow(), [PROJECT]);
}

#[test]
fn version_uses_all_exponent_digits() {
    let source = fixture();
    let project = std::str::from_utf8(&source.files[PROJECT]).unwrap();
    let mantissa = format!("1{}", "0".repeat(70_000));
    for (exponent, accepted) in [("-70000", true), ("-700000", false)] {
        let raw = project.replace(
            "\"version\":1",
            &format!("\"version\":{mantissa}e{exponent}"),
        );
        assert_eq!(
            ProjectRecord::decode(raw.as_bytes(), PROJECT, "acme").is_ok(),
            accepted,
            "exponent {exponent}"
        );
    }
}

#[test]
fn surrogate_fails_at_field_validation() {
    let source = fixture();
    let mut project: Value = serde_json::from_slice(&source.files[PROJECT]).unwrap();
    project["authority"] = json!("refs/heads/SURROGATE");
    for (created_at, problem) in [
        ("invalid", "created_at is not a UTC time"),
        (
            "2026-01-01T00:00:00+00:00",
            "authority is not a refs/heads/<branch> ref",
        ),
    ] {
        project["created_at"] = json!(created_at);
        let raw = project.to_string().replace("SURROGATE", r"\ud800");
        let error = ProjectRecord::decode(raw.as_bytes(), PROJECT, "acme").unwrap_err();
        assert_eq!(error.problem, problem);
    }
}

#[test]
fn limits_cover_ignored_data_and_directory_breadth() {
    let mut source = fixture();
    let original = std::str::from_utf8(&source.files[POINTER]).unwrap();
    for value in [
        "9".repeat(4301),
        format!("{}0{}", "[".repeat(32_768), "]".repeat(32_768)),
    ] {
        let input = format!(r#"{{"extra":{value},{}"#, &original[1..]);
        let error = Pointer::decode(input.as_bytes(), POINTER).unwrap_err();
        assert!(error.problem.starts_with("is not UTF-8 JSON"));
    }
    let input = format!(
        r#"{{"extra":[{}0],{}"#,
        "0,".repeat(131_072),
        &original[1..]
    );
    let error = Pointer::decode(input.as_bytes(), POINTER).unwrap_err();
    assert_eq!(error.kind, DesignErrorKind::Limit);
    let error = Pointer::decode(&vec![0; MAX_RECORD_BYTES + 1], POINTER).unwrap_err();
    assert_eq!(error.kind, DesignErrorKind::Limit);
    source.dirs.insert(
        REVISIONS.into(),
        vec![String::new(); MAX_DIRECTORY_ENTRIES + 1],
    );
    let project = load_project(&source, "acme").unwrap();
    let error = load_design(&source, &project, "booking").unwrap_err();
    assert_eq!(error.kind, DesignErrorKind::Limit);
    assert_eq!(error.path, REVISIONS);
}

#[derive(Deserialize)]
struct Case {
    group: String,
    name: String,
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeMap<String, Vec<String>>,
    calls: Vec<String>,
    expected: Value,
}

fn encoded(record: &impl Serialize, hash: Option<&str>) -> Vec<String> {
    let mut result = vec![
        serde_json::to_string(record).unwrap(),
        format!("{}\n", serde_json::to_string_pretty(record).unwrap()),
    ];
    if let Some(hash) = hash {
        result.push(hash.into());
    }
    result
}

fn observe(source: &Source, group: &str) -> Result<Value, DesignError> {
    if group != "store" {
        let raw = &source.files[group];
        let result = match group {
            "project" => encoded(&ProjectRecord::decode(raw, group, "acme")?, None),
            "pointer" => encoded(&Pointer::decode(raw, group)?, None),
            "revision" => {
                let revision = RevisionInfo::decode(raw, group)?;
                encoded(&revision, Some(&revision.manifest))
            }
            "acceptance" => {
                let acceptance = AcceptanceInfo::decode(raw, group)?;
                encoded(&acceptance, Some(&acceptance.record))
            }
            _ => panic!("unexpected fixture group {group}"),
        };
        return Ok(json!(result));
    }
    let project = load_project(source, "acme")?;
    let design = load_design(source, &project, "booking")?;
    assert_eq!(project.record_bytes, source.files[PROJECT]);
    assert_eq!(design.pointer_bytes, source.files[POINTER]);
    Ok(json!({
        "project": encoded(&project, None), "pointer": encoded(&design.pointer, None),
        "chain": design.chain().iter().map(|r| encoded(r, Some(&r.manifest))).collect::<Vec<_>>(),
        "acceptances": design.acceptances().iter().map(|a| encoded(a, Some(&a.record))).collect::<Vec<_>>(),
        "current": design.current().revision.to_string(), "status": design.status(),
        "accepted": design.accepted().map(|a| a.revision.to_string()),
        "numbers": design.numbers.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "sequences": design.sequences.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "orphans": design.orphans,
    }))
}

fn diagnostic(error: DesignError) -> Value {
    let message = if error.problem.starts_with("is not UTF-8 JSON (") {
        format!("{}: {}: is not UTF-8 JSON", error.code(), error.path)
    } else {
        error.to_string()
    };
    json!([error.code(), error.exit_code(), message])
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_DESIGN_REFERENCE pointing at public 1.7.14"]
fn replay_against_release() {
    let oracle =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_records_replay/design_oracle.py");
    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B"])
        .arg(oracle)
        .arg(std::env::var_os("OAH_DESIGN_REFERENCE").expect("pinned 1.7.14 checkout"))
        .output()
        .expect("run Design model and store oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut counts = BTreeMap::new();
    let mut differences = Vec::new();
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let case: Case = serde_json::from_str(line).unwrap();
        let source = Source {
            files: case.files,
            dirs: case.dirs,
            ..Source::default()
        };
        let actual = observe(&source, &case.group).unwrap_or_else(diagnostic);
        assert_eq!(
            source.calls.into_inner(),
            case.calls,
            "{} {}",
            case.group,
            case.name
        );
        if actual != case.expected {
            differences.push(format!(
                "{} {}: {actual} vs {}",
                case.group, case.name, case.expected
            ));
        }
        *counts.entry(case.group).or_insert(0) += 1;
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    assert_eq!(
        counts,
        BTreeMap::from([
            ("project".into(), 112),
            ("pointer".into(), 46),
            ("revision".into(), 81),
            ("acceptance".into(), 58),
            ("store".into(), 47),
        ])
    );
    println!("design_records replay matched {counts:?}");
}
