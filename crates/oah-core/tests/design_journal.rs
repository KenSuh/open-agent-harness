use oah_core::Coded;
use oah_core::design_records::{
    DesignError, DesignErrorKind, DesignJournal, JournalError, JournalKind, JournalLog,
    JournalPointer, JournalPointerRole, PointerState, RebuiltJournal, RecordSource,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

const PROJECT: &str = ".oah/designs/acme/project.json";
const REGISTRATION_LOG_DIGEST: &str =
    "40b8cb0eb741e1901b8c93e22616e24dd8c3e193564a7778063e01166efbc64d";

#[derive(Default)]
struct Source {
    files: BTreeMap<String, Vec<u8>>,
    unavailable: bool,
}

impl RecordSource for Source {
    type Error = DesignError;

    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, DesignError> {
        if self.unavailable {
            return Err(DesignError {
                kind: DesignErrorKind::Limit,
                path: path.into(),
                problem: "synthetic read failure".into(),
            });
        }
        Ok(self.files.get(path).cloned())
    }

    fn list_dir(&self, path: &str) -> Result<Vec<String>, DesignError> {
        let prefix = format!("{path}/");
        Ok(self
            .files
            .keys()
            .filter_map(|name| Some(name.strip_prefix(&prefix)?.split('/').next()?.to_owned()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect())
    }
}

fn registration() -> DesignJournal {
    let after = serde_json::to_vec(&json!({
        "authority": "refs/heads/정본", "created_at": "2026-01-02T03:04:05+00:00", "event": "P-register",
        "former_titles": [], "id": "acme", "kind": "oah-design-project", "title": "학원", "title_revision": 1,
        "uid": "0123456789abcdef0123456789abcdef", "version": 1,
    })).unwrap();
    DesignJournal {
        kind: JournalKind::Registered,
        root: "synthetic worktree".into(),
        common_dir: "synthetic common directory".into(),
        branch: "refs/heads/정본".into(),
        created_at: None,
        wiki_dir: Some("wiki".into()),
        project: "acme".into(),
        design: None,
        event: "P-register".into(),
        files: Vec::new(),
        pointer: JournalPointer {
            role: JournalPointerRole::Project,
            before: None,
            after,
        },
        log: JournalLog {
            key: REGISTRATION_LOG_DIGEST.into(),
            title: "합성".into(),
            body: "예약 🚀\n".into(),
            date: "2026-01-02".into(),
        },
        page: None,
    }
}

#[test]
fn build_and_check_pointer_states_without_writing() {
    let original = registration();
    let bytes = original.encode().unwrap();
    let journal = DesignJournal::decode(Some(&bytes)).unwrap().unwrap();
    let rebuilt = journal.rebuild().unwrap();
    assert!(rebuilt.files.is_empty());
    assert_eq!(rebuilt.pointer_path, PROJECT);
    assert!(rebuilt.pointer_before.is_none());
    assert_eq!(rebuilt.pointer_after, original.pointer.after);

    let mut live = Source::default();
    assert_eq!(
        journal.verify_change(&live).unwrap(),
        PointerState::Baseline
    );
    live.files
        .insert(PROJECT.into(), journal.pointer.after.clone());
    assert_eq!(journal.verify_change(&live).unwrap(), PointerState::Applied);
    live.files
        .insert(PROJECT.into(), b"unrelated live bytes".to_vec());
    assert_eq!(
        journal.verify_change(&live).unwrap(),
        PointerState::Conflict
    );
    assert_eq!(live.files[PROJECT], b"unrelated live bytes");
}

#[test]
fn distinguish_structure_change_and_source_errors() {
    let mut journal = registration();
    journal.log.key = "f".repeat(64);
    let bytes = journal.encode().unwrap();
    let journal = DesignJournal::decode(Some(&bytes)).unwrap().unwrap();
    let error = journal.verify_change(&Source::default()).unwrap_err();
    assert!(matches!(error, JournalError::Invalid(_)));
    assert_eq!(error.code(), "OAH_DESIGN_JOURNAL_CORRUPT");
    assert!(error.message().contains("log key"));

    let source = Source {
        unavailable: true,
        ..Source::default()
    };
    let error = registration().verify_change(&source).unwrap_err();
    assert!(matches!(error, JournalError::Read(_)));
    assert_eq!(
        error.message(),
        format!("{PROJECT}: synthetic read failure")
    );
    assert!(DesignJournal::decode(None).unwrap().is_none());
    assert!(DesignJournal::decode(Some(b" null\n")).unwrap().is_none());
    assert_eq!(
        DesignJournal::decode(Some(b"{")).unwrap_err().code(),
        "OAH_DESIGN_JOURNAL_CORRUPT"
    );
}

type Plan = (BTreeMap<String, Vec<u8>>, String, Option<String>, Vec<u8>);

#[derive(Deserialize)]
struct Case {
    name: String,
    data: Option<Vec<u8>>,
    live: BTreeMap<String, Vec<u8>>,
    plan: Option<Plan>,
    state: Option<String>,
    error: Option<(String, String)>,
    canonical: bool,
}

fn plan(rebuilt: &RebuiltJournal<'_>) -> Plan {
    (
        rebuilt
            .files
            .iter()
            .map(|(path, data)| (path.clone(), data.to_vec()))
            .collect(),
        rebuilt.pointer_path.clone(),
        rebuilt.pointer_before.map(|digest| digest.to_hex()),
        rebuilt.pointer_after.to_vec(),
    )
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_DESIGN_REFERENCE pointing at the pinned 1.7.14 archive"]
fn replay_journals_against_release() {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/design_records_replay/design_journal_oracle.py");
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| "python3.14".into());
    let output = Command::new(python)
        .args(["-I", "-S", "-B"])
        .arg(oracle)
        .arg(std::env::var_os("OAH_DESIGN_REFERENCE").expect("pinned 1.7.14 archive"))
        .output()
        .expect("run pinned design journal oracle");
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
            files: case.live,
            unavailable: false,
        };
        let mut state = None;
        let error: Option<(String, String)> = match DesignJournal::decode(case.data.as_deref()) {
            Err(error) => Some(("structure".into(), error.code().into())),
            Ok(None) => None,
            Ok(Some(journal)) => {
                let actual = plan(&journal.rebuild().unwrap());
                assert_eq!(
                    Some(&actual),
                    case.plan.as_ref(),
                    "{}: rebuilt bytes",
                    case.name
                );
                let encoded = journal.encode().unwrap();
                let round_trip = DesignJournal::decode(Some(&encoded)).unwrap().unwrap();
                assert_eq!(
                    plan(&round_trip.rebuild().unwrap()),
                    actual,
                    "{}: encoded bytes",
                    case.name
                );
                if case.canonical {
                    let decode = |bytes: &[u8]| serde_json::from_slice::<Value>(bytes).unwrap();
                    assert_eq!(
                        decode(&encoded),
                        decode(case.data.as_deref().unwrap()),
                        "{}: journal envelope",
                        case.name
                    );
                }
                match journal.verify_change(&source) {
                    Ok(pointer) => {
                        state = Some(format!("{pointer:?}"));
                        None
                    }
                    Err(error) => Some(("change".into(), error.code().into())),
                }
            }
        };
        let category = error
            .as_ref()
            .map(|(stage, _)| stage.as_str())
            .or(state.as_deref())
            .unwrap_or("absent");
        *counts.entry(category.to_owned()).or_insert(0) += 1;
        if error != case.error || state != case.state {
            differences.push(format!(
                "{}: {error:?} {state:?} vs {:?} {:?}",
                case.name, case.error, case.state
            ));
        }
    }
    println!("journal replay: {counts:?}");
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    assert_eq!(counts.values().sum::<usize>(), 65);
}
