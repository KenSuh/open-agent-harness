use std::{collections::BTreeMap, path::Path, process::Command};

use chrono::{TimeZone, Utc};
use oah_core::Coded;
use oah_core::design_records::{DesignError, DesignJournal, PointerState, RecordSource};
use oah_core::lease_document::{
    DesignProjectAction, DesignProjectOperation, DesignProjectPlan, DesignProjectRequest,
    plan_design_project,
};
use oah_core::wiki::LogDate;
use serde::Deserialize;
use serde_json::{Value, json};

const PROJECT: &str = ".oah/designs/acme/project.json";
const UID: &str = "0123456789abcdef0123456789abcdef";
const BRANCH: &str = "refs/heads/정본";
const LOG: &[u8] = b"# Log\n\n<!-- OAH:LOG_INSERT_BELOW -->\n";

type Files = BTreeMap<String, Vec<u8>>;

fn registration() -> DesignProjectRequest<'static> {
    DesignProjectRequest {
        operation: DesignProjectOperation::Add { uid: UID },
        project: "acme",
        title: "  Acme [한글]|  ",
        event: "plan.Event-1",
        head: Some(BRANCH),
        now: Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap(),
        today: LogDate::from_ymd_opt(2026, 2, 3).unwrap(),
        root: "synthetic",
        common_dir: "synthetic/.git",
        wiki_dir: "wiki",
        index_line_limit: 120,
    }
}

struct Snapshot<'a>(&'a Files);

impl RecordSource for Snapshot<'_> {
    type Error = DesignError;

    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, DesignError> {
        Ok(self.0.get(path).cloned())
    }

    fn list_dir(&self, path: &str) -> Result<Vec<String>, DesignError> {
        panic!("a project journal should only read the project pointer, listed {path}");
    }
}

fn assert_journal_replay(files: &Files, journal: &DesignJournal) {
    let encoded = journal.encode().unwrap();
    let decoded = DesignJournal::decode(Some(&encoded)).unwrap().unwrap();
    let rebuilt = decoded.rebuild().unwrap();
    assert_eq!(rebuilt.pointer_path, PROJECT);
    assert!(rebuilt.files.is_empty());
    assert_eq!(
        decoded.verify_change(&Snapshot(files)).unwrap(),
        PointerState::Baseline
    );
    let mut applied = files.clone();
    applied.insert(rebuilt.pointer_path, rebuilt.pointer_after.to_vec());
    assert_eq!(
        decoded.verify_change(&Snapshot(&applied)).unwrap(),
        PointerState::Applied
    );
}

#[test]
fn registration_emits_journal_and_snapshot_edits_and_retry_is_empty() {
    let mut files = BTreeMap::from([
        ("wiki/index.md".into(), b"# Index\r\n".to_vec()),
        ("wiki/log.md".into(), LOG.to_vec()),
    ]);
    let plan = plan_design_project(registration(), &files).unwrap();
    assert_eq!(plan.action, DesignProjectAction::Registered);
    assert_eq!(plan.page, "wiki/designs/acme.md");
    assert_eq!(plan.edits.len(), 2);
    assert_eq!(plan.edits[0].path, plan.page);
    assert_eq!(plan.edits[0].before, None);
    assert_eq!(
        plan.edits[1].before.as_deref(),
        Some(b"# Index\r\n".as_slice())
    );
    assert_eq!(
        plan.edits[1].after,
        "# Index\r\n\r\n<!-- OAH:DESIGN_INDEX:BEGIN -->\r\nDesigns:\r\n- [[designs/acme|Acme 한글]]\r\n<!-- OAH:DESIGN_INDEX:END -->\r\n".as_bytes(),
    );
    let journal = plan.journal.unwrap();
    assert_journal_replay(&files, &journal);
    files.insert(PROJECT.into(), journal.pointer.after);
    let replay = plan_design_project(
        DesignProjectRequest {
            head: None,
            ..registration()
        },
        &files,
    )
    .unwrap();
    assert_eq!(replay.action, DesignProjectAction::Present);
    assert!(replay.journal.is_none());
    assert!(replay.edits.is_empty());
}

#[derive(Deserialize)]
struct Case {
    name: String,
    files: Files,
    operation: String,
    title: String,
    project: String,
    event: String,
    head: Option<String>,
    wiki: String,
    limit: usize,
    root: String,
    common_dir: String,
    expected: Value,
}

fn observation(plan: DesignProjectPlan) -> Value {
    let journal = plan
        .journal
        .as_ref()
        .map(|journal| serde_json::from_slice::<Value>(&journal.encode().unwrap()).unwrap());
    let edits: Vec<_> = plan
        .edits
        .into_iter()
        .map(|edit| (edit.path, edit.before, edit.after))
        .collect();
    json!({
        "action": plan.action, "event": plan.event, "page": plan.page, "journal": journal,
        "edits": edits, "diagnostics": plan.diagnostics,
    })
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_DESIGN_REFERENCE pointing at a pinned v1.7.14 archive"]
fn replay_project_plans_against_release() {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_project_plan_oracle.py");
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| "python3.14".into());
    let output = Command::new(python)
        .args(["-I", "-S", "-B"])
        .arg(oracle)
        .arg(std::env::var_os("OAH_DESIGN_REFERENCE").expect("pinned v1.7.14 archive"))
        .output()
        .expect("run pinned design project oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut count = 0;
    let mut differences = Vec::new();
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let case: Case = serde_json::from_str(line).unwrap();
        let request = DesignProjectRequest {
            operation: match case.operation.as_str() {
                "add" => DesignProjectOperation::Add { uid: UID },
                "rename" => DesignProjectOperation::Rename,
                operation => panic!("unknown operation {operation}"),
            },
            title: &case.title,
            project: &case.project,
            event: &case.event,
            head: case.head.as_deref(),
            wiki_dir: &case.wiki,
            index_line_limit: case.limit,
            root: &case.root,
            common_dir: &case.common_dir,
            ..registration()
        };
        let actual = match plan_design_project(request, &case.files) {
            Ok(plan) => {
                if let Some(journal) = &plan.journal {
                    assert_journal_replay(&case.files, journal);
                }
                observation(plan)
            }
            Err(error) => json!({"error": [error.code(), error.message(), error.exit_code()]}),
        };
        if actual != case.expected {
            let expected = case.expected.as_object().unwrap();
            let fields: Vec<_> = expected
                .keys()
                .filter(|field| actual.get(field) != expected.get(*field))
                .collect();
            if fields.iter().any(|field| field.as_str() == "error") || actual.get("error").is_some()
            {
                differences.push(format!(
                    "{}: actual {:?}, expected {:?}",
                    case.name,
                    actual.get("error"),
                    expected.get("error")
                ));
            } else {
                differences.push(format!("{}: mismatched fields {fields:?}", case.name));
            }
        }
        count += 1;
    }
    assert_eq!(count, 30);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    println!("{count} pinned v1.7.14 synthetic project plans matched");
}
