use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use oah_core::{
    design_sources::{
        AssessmentJudgement, AssessmentProvider, AssessmentProviderError, AssessmentRequest,
        ProposalReport, ReadError, SourceReader,
    },
    paths::Env,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const AT: &str = "2020-01-02T03:04:05+00:00";
const ABSENT: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const STAMP: &str = "0123456789abcdef0123456789abcdef";

fn hash(bytes: impl AsRef<[u8]>) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Fixture {
    _repo: tempfile::TempDir,
    env: Env,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let repo = tempfile::tempdir().unwrap();
        let mut env = Env::new(repo.path()).unwrap();
        for key in [
            "PATH",
            "PATHEXT",
            "SYSTEMROOT",
            "WINDIR",
            "TMP",
            "TEMP",
            "TMPDIR",
        ] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        let state = repo.path().join("state");
        env.set("OAH_STATE_DIR", &state);
        env.set("HOME", repo.path());
        env.set("USERPROFILE", repo.path());
        env.set("GIT_CONFIG_NOSYSTEM", "1");
        env.set(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
        env.set("GIT_ALLOW_PROTOCOL", "");
        let git = Command::new("git")
            .current_dir(env.cwd())
            .env_clear()
            .envs(env.vars())
            .args(["init", "-q", "--template="])
            .output()
            .unwrap();
        assert!(
            git.status.success(),
            "{}",
            String::from_utf8_lossy(&git.stderr)
        );
        Self {
            _repo: repo,
            env,
            state,
        }
    }

    fn write(&self, rel: &str, data: impl AsRef<[u8]>) {
        let path = self.state.join("sources").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn json(&self, rel: &str, value: &Value) {
        self.write(rel, serde_json::to_vec(value).unwrap());
    }

    fn addressed(&self, kind: &str, suffix: &str, data: &[u8]) -> String {
        let hash = hash(data);
        self.write(&format!("{kind}/{}/{hash}{suffix}", &hash[..2]), data);
        hash
    }

    fn snapshot(&self, spec: &Value, content: &str, release: Value, license: Value) -> String {
        let mut verification = spec.clone();
        let fields = verification.as_object_mut().unwrap();
        for key in ["id", "registration", "registered_at", "for", "spec_digest"] {
            fields.remove(key);
        }
        let content_key = format!("sha256:{}", hash(content));
        let body = json!({
            "version": 1, "kind": "oah-source-snapshot", "spec": verification,
            "spec_digest": spec["spec_digest"], "content_key": content_key, "verified": true,
            "files": [], "notices": [], "problems": [], "observed": {"release": release},
            "license": license,
        });
        format!(
            "sha256:{}",
            self.addressed("snapshots", ".json", &serde_json::to_vec(&body).unwrap())
        )
    }

    fn license(&self, bytes: &[u8]) -> Value {
        let sha = self.addressed("blobs", "", bytes);
        json!({
            "files": [{"path": "LICENSE", "blob": &sha[..40], "sha256": sha, "size": bytes.len()}],
            "scopes": [{"path": "src", "level": "", "files": ["LICENSE"], "nested": []}],
            "notices": [], "declared": null, "problems": [],
        })
    }

    fn compare(&self, case: &str, filter: Option<(&str, &str)>, allow: &[&str]) -> Value {
        let before = inventory(&self.state);
        let reader = SourceReader::open(&self.env).unwrap();
        let native = match reader.proposals(filter) {
            Ok(report) => serde_json::to_value(report).unwrap(),
            Err(error) => json!({"error": error.to_string()}),
        };
        assert_eq!(
            inventory(&self.state),
            before,
            "{case}: native changed state"
        );

        if let Some(source) = std::env::var_os("OAH_SOURCE_PROPOSALS_ORACLE_SRC") {
            let python = std::env::var_os("OAH_SOURCE_PROPOSALS_ORACLE_PYTHON").unwrap();
            let reference = Command::new(python)
                .current_dir(self.env.cwd())
                .env_clear()
                .envs(self.env.vars())
                .env("PYTHONPATH", source)
                .env("PYTHONIOENCODING", "utf-8")
                .args([
                    "-B",
                    "-c",
                    r#"
import json, os, sys
from oah.design.sources.check import Sources
from oah.design.sources.model import SourceError

sources = Sources(os.environ['OAH_STATE_DIR'], settings={'license_allow': json.loads(sys.argv[1])})
try:
    proposals, findings = sources.proposals(design=tuple(sys.argv[2:]) or None)
except SourceError as exc:
    result = {'error': str(exc)}
else:
    result = {'proposals': [item.to_json() for item in proposals],
              'findings': [item.to_json() for item in findings]}
print(json.dumps(result))
"#,
                ])
                .arg(serde_json::to_string(allow).unwrap())
                .args(filter.into_iter().flat_map(|(uid, name)| [uid, name]))
                .output()
                .unwrap();
            assert!(
                reference.status.success(),
                "{case}: {}",
                String::from_utf8_lossy(&reference.stderr)
            );
            assert_eq!(
                native,
                serde_json::from_slice::<Value>(&reference.stdout).unwrap(),
                "{case}"
            );
            assert_eq!(
                inventory(&self.state),
                before,
                "{case}: oracle changed state"
            );
            println!("v1.7.14 matched {case}");
        }
        native
    }
}

fn inventory(root: &Path) -> BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)> {
    fn walk(root: &Path, path: &Path, out: &mut BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)>) {
        if !path.exists() {
            return;
        }
        let meta = path.metadata().unwrap();
        out.insert(
            path.strip_prefix(root).unwrap().into(),
            (
                meta.modified().unwrap(),
                meta.is_file().then(|| fs::read(path).unwrap()),
            ),
        );
        if meta.is_dir() {
            for entry in path.read_dir().unwrap() {
                walk(root, &entry.unwrap().path(), out);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn registration(id: &str, track: &str) -> Value {
    let release = track == "release";
    let mut spec = json!({
        "provider": if release { "github" } else { "http" },
        "locator": if release { format!("https://github.com/example/{id}") }
                   else { format!("https://docs.example.invalid/{id}") },
        "track": track, "tag_prefix": if release { "pkg@" } else { "" },
        "channel": if release { "prerelease" } else { "stable" }, "ref": "", "paths": [],
        "manifest_path": null, "release_order": if release { "published" } else { "" },
        "selection_policy": release.then_some("release-selection-v2"),
        "verification_policy": "source-verification-v1",
    });
    spec["spec_digest"] = json!(format!(
        "sha256:{}",
        hash(serde_json::to_vec(&spec).unwrap())
    ));
    spec["id"] = json!(id);
    spec["registration"] = json!(STAMP);
    spec["registered_at"] = json!(AT);
    spec["for"] = json!([]);
    spec
}

fn head(spec: &Value, target: &str) -> Value {
    json!({
        "version": 1, "kind": "oah-source-head", "id": spec["id"], "registration": STAMP,
        "spec_digest": spec["spec_digest"], "generation": 3, "attempted_at": AT,
        "confirmed_at": AT, "outcome": "changed", "problems": [], "failure": null,
        "retry_after": null, "verified": {"snapshot": target, "at": AT}, "discovered": null,
        "seen": null, "observation": null, "selection": null,
    })
}

fn release(tag: &str, metadata: &str, pre: bool) -> Value {
    json!({
        "id": 2, "tag": tag, "tag_object": null, "commit": "2".repeat(40), "tree": "3".repeat(40),
        "prerelease": pre, "published_at": AT, "metadata_digest": metadata, "notes": null,
        "release_observation": ABSENT, "selection": ABSENT,
    })
}

fn reference(spec: &Value, from: &str) -> Value {
    json!({"id": spec["id"], "locator": spec["locator"], "spec_digest": spec["spec_digest"], "snapshot": from})
}

fn association(uid: &str, name: &str, sources: Vec<Value>) -> Value {
    json!({
        "version": 1, "kind": "oah-source-association", "project_uid": uid, "design": name, "project": "display",
        "current": {"revision": 2, "digest": ABSENT}, "accepted": {"revision": 1, "digest": ABSENT},
        "sources": sources, "generation": 3, "observed_at": AT, "policy": ABSENT, "conflict": null,
    })
}

#[test]
fn recorded_assessments_validate_pointers_even_without_proposals() {
    let f = Fixture::new();
    let reader = SourceReader::open(&f.env).unwrap();
    let replay = || reader.recorded_assessments(&f.env, reader.proposals(None).unwrap());
    assert!(replay().unwrap().proposals.is_empty());
    assert!(!f.state.exists());
    f.json(
        "assessment-index.json",
        &json!({"version": 1, "assessments": {"bad-key": ABSENT}}),
    );
    let before = inventory(&f.state);
    assert!(
        replay()
            .unwrap_err()
            .to_string()
            .contains("is not a bounded assessment index")
    );
    assert_eq!(inventory(&f.state), before);
}

#[test]
fn recorded_assessments_match_v1_7_14() {
    let Some(source) = std::env::var_os("OAH_SOURCE_PROPOSALS_ORACLE_SRC") else {
        return;
    };
    let python = std::env::var_os("OAH_SOURCE_PROPOSALS_ORACLE_PYTHON").unwrap();
    let f = Fixture::new();
    let oracle = |case: &str| assessment_oracle(&f, &python, &source, &[case]);
    oracle("fixture");
    for (case, expected) in [
        ("valid", "yes"),
        ("missing-pointer", "no(not-assessed)"),
        ("missing-evidence", "no(not-assessed)"),
        ("dismissed", "no(dismissed)"),
        ("unused", "no(insufficient-input)"),
        ("source-not-fresh", "no(source-not-fresh)"),
        ("association-changed", "no(stale-or-unknown)"),
        ("stale-input", "no(stale-input)"),
        ("disabled", "no(disabled)"),
        ("constructor-changed", "no(constructor-changed)"),
        ("policy-changed", "no(policy-changed)"),
        ("provider-changed", "no(provider-changed)"),
        ("thresholds-changed", "no(thresholds-changed)"),
        ("settings-changed", "no(settings-changed)"),
        ("field-changed", "no(field-changed:from_tag)"),
        ("field-unavailable", "no(field-unavailable:from_tag)"),
        ("bad-response", "no(bad-response)"),
        ("probability-boundary", "yes"),
        ("uncertain", "no(uncertain)"),
        ("invalid-index", "is not a bounded assessment index"),
        (
            "unknown-envelope",
            "assessment evidence has an unknown shape",
        ),
        ("digest-mismatch", "holds other bytes than its name says"),
        ("oversize-evidence", "is larger than 262144 bytes"),
        ("view-unavailable", "no(stale-or-unknown)"),
    ] {
        let python: Value = serde_json::from_slice(&oracle(case)).unwrap();
        let before = inventory(f.env.cwd());
        let reader = SourceReader::open(&f.env).unwrap();
        let report = reader.proposals(None).unwrap();
        let native = match reader.recorded_assessments(&f.env, report) {
            Ok(report) => serde_json::to_value(report).unwrap(),
            Err(error) => json!({"error": error.to_string()}),
        };
        assert_eq!(
            inventory(f.env.cwd()),
            before,
            "{case}: native replay wrote to the fixture"
        );
        assert_eq!(native, python, "{case}");
        if let Some(error) = native["error"].as_str() {
            assert!(error.contains(expected), "{case}: {error}");
        } else {
            let row = &native["proposals"][1];
            assert_eq!(row["assessment"]["applied"], expected, "{case}");
            if case == "valid" {
                assert_eq!(native["proposals"][0]["assessment"]["applied"], "yes");
                assert_eq!(row["assessment"]["urgency"], "2");
                assert_eq!(
                    row["assessment"]["labels"],
                    json!([
                        {"label": "may_break_users", "probability": 0.7},
                        {"label": "drops_platform", "probability": 0.92},
                    ])
                );
            }
        }
        println!("v1.7.14 recorded assessments matched {case}");
    }
}

fn assessment_oracle(f: &Fixture, python: &OsStr, source: &OsStr, args: &[&str]) -> Vec<u8> {
    let reference = Command::new(python)
        .current_dir(f.env.cwd())
        .env_clear()
        .envs(f.env.vars())
        .env("PYTHONPATH", source)
        .env("PYTHONIOENCODING", "utf-8")
        .args([
            "-B",
            "-c",
            include_str!("design_source_proposals_recorded.py"),
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        reference.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&reference.stderr)
    );
    reference.stdout
}

struct Adapter<F>(F);

impl<F> AssessmentProvider for Adapter<F>
where
    F: FnMut(AssessmentRequest<'_>) -> Result<AssessmentJudgement, AssessmentProviderError>,
{
    fn judge(
        &mut self,
        request: AssessmentRequest<'_>,
    ) -> Result<AssessmentJudgement, AssessmentProviderError> {
        (self.0)(request)
    }
}

fn synthetic_assessment(
    requests: &mut Vec<Value>,
    request: AssessmentRequest<'_>,
    case: &str,
) -> Result<AssessmentJudgement, AssessmentProviderError> {
    assert_eq!(request.provider, "typesafe");
    assert_eq!(request.requested_model, Some("jev-latest"));
    requests.push(json!({
        "state": {"purpose": request.purpose(), "fields": request.fields()
            .map(|(role, text)| (role.into(), json!(text))).collect::<serde_json::Map<_, _>>()},
        "questions": request.questions(),
    }));
    match case {
        "denied" => Err(AssessmentProviderError::Denied),
        "unavailable" => Err(AssessmentProviderError::Unavailable),
        _ => Ok(AssessmentJudgement {
            may_break_users: 0.7,
            security_fix: 0.2,
            drops_platform: 0.92,
            urgency_score: 1.7,
            urgency_confidence: 0.8,
            urgency_probabilities: [0.1, 0.1, if case == "invalid-response" { 1.0 } else { 0.8 }],
            answered_model: Some("jev-1.2.3".into()),
        }),
    }
}

fn report_json(report: Result<ProposalReport, ReadError>) -> Value {
    match report {
        Ok(report) => serde_json::to_value(report).unwrap(),
        Err(error) => json!({"error": error.to_string()}),
    }
}

fn state_bytes(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    inventory(root)
        .into_iter()
        .map(|(path, (_, bytes))| (path, bytes))
        .collect()
}

#[test]
fn explicit_assessments_match_v1_7_14_reports_requests_and_state() {
    let Some(source) = std::env::var_os("OAH_SOURCE_PROPOSALS_ORACLE_SRC") else {
        return;
    };
    let python = std::env::var_os("OAH_SOURCE_PROPOSALS_ORACLE_PYTHON").unwrap();
    let f = Fixture::new();
    let oracle = |args: &[&str]| assessment_oracle(&f, &python, &source, args);
    oracle(&["fixture"]);
    for (case, index, expected, expected_calls) in [
        ("used", 0, "yes", 2),
        ("used-retry", 0, "yes", 2),
        ("denied", 0, "no(error:unauthorized)", 2),
        ("unavailable", 0, "no(error:network)", 2),
        ("invalid-response", 0, "no(error:bad-response)", 2),
        ("no-adapter", 0, "no(no key)", 0),
        ("disabled", 0, "no(not-enabled)", 0),
        ("judgement-off", 0, "no(judgement-off)", 0),
        ("insufficient-input", 0, "no(insufficient-input)", 0),
        ("dismissed", 0, "no(dismissed)", 1),
        ("source-not-fresh", 1, "no(source-not-fresh)", 2),
        ("corrupt-index", 0, "is not a bounded assessment index", 1),
        (
            "corrupt-address",
            0,
            "holds other bytes than its name says",
            1,
        ),
        (
            "index-full",
            0,
            "assessment index is full; evidence is retained",
            1,
        ),
        ("index-full-replace", 0, "yes", 1),
        ("budget", 64, "no(budget)", 8),
        ("concurrent-index", 0, "yes", 2),
        ("concurrent-basis", 0, "no(stale-or-unknown)", 1),
    ] {
        oracle(&["assessment-fixture", case]);
        let before = state_bytes(&f.state);
        let expected_run: Value = serde_json::from_slice(&oracle(&["explicit", case])).unwrap();
        let expected_state = state_bytes(&f.state);
        oracle(&["assessment-fixture", case]);
        assert!(
            state_bytes(&f.state) == before,
            "{case}: initial bytes differ"
        );
        let evidence = f.state.join("sources/assessments");
        let evidence_before = inventory(&evidence);

        let at = DateTime::parse_from_rfc3339(expected_run["at"].as_str().unwrap())
            .unwrap()
            .with_timezone(&Utc);
        let reader = SourceReader::open(&f.env).unwrap();
        let mut report = reader.proposals(None).unwrap();
        if case == "budget" {
            report.proposals.truncate(1);
            for _ in 1..65 {
                report
                    .proposals
                    .push(reader.proposals(None).unwrap().proposals.remove(0));
            }
        } else if matches!(
            case,
            "concurrent-index" | "concurrent-basis" | "index-full" | "index-full-replace"
        ) {
            report.proposals.truncate(1);
        }
        let ticks = Cell::new(0);
        let now = || {
            ticks.set(ticks.get() + 1);
            if case == "concurrent-basis" && ticks.get() == 2 {
                fs::remove_file(f.state.join("sources/designs.json")).unwrap();
            }
            at
        };
        let mut requests = Vec::new();
        let mut adapter = Adapter(|request: AssessmentRequest<'_>| {
            let answer = synthetic_assessment(&mut requests, request, case);
            if case == "concurrent-index" && requests.len() == 1 {
                let mut other = reader.proposals(None).unwrap();
                other.proposals.remove(0);
                let mut nested = Adapter(|request: AssessmentRequest<'_>| {
                    synthetic_assessment(&mut requests, request, case)
                });
                let other = reader
                    .assess_proposals(&f.env, other, Some(&mut nested), now)
                    .unwrap();
                assert_eq!(other.proposals[0].assessment["applied"], "yes");
            }
            answer
        });
        let provider =
            (case != "no-adapter").then_some(&mut adapter as &mut dyn AssessmentProvider);
        let native = report_json(reader.assess_proposals(&f.env, report, provider, now));
        if case == "used-retry" {
            assert_eq!(
                inventory(&evidence),
                evidence_before,
                "the retry rewrote evidence"
            );
        }
        let replay =
            report_json(reader.recorded_assessments(&f.env, reader.proposals(None).unwrap()));
        let actual_state = state_bytes(&f.state);
        assert_eq!(
            actual_state.keys().collect::<Vec<_>>(),
            expected_state.keys().collect::<Vec<_>>(),
            "{case}"
        );
        for (path, bytes) in actual_state {
            assert!(
                bytes == expected_state[&path],
                "{case}: saved bytes differ for {}",
                path.display()
            );
        }
        assert_eq!(native, expected_run["report"], "{case}: explicit report");
        assert_eq!(replay, expected_run["replay"], "{case}: replay");
        assert_eq!(requests.len(), expected_calls, "{case}: request count");
        assert_eq!(
            json!(requests),
            expected_run["requests"],
            "{case}: provider input"
        );
        if let Some(error) = native["error"].as_str() {
            assert!(error.contains(expected), "{case}: {error}");
            assert!(expected_state == before, "{case}: error changed state");
        } else {
            assert_eq!(
                native["proposals"][index]["assessment"]["applied"], expected,
                "{case}"
            );
        }
        if case == "budget" {
            let rows = native["proposals"].as_array().unwrap();
            assert_eq!(rows.len(), 65);
            assert!(
                rows[..8]
                    .iter()
                    .all(|row| row["assessment"]["applied"] == "yes")
            );
            assert!(
                rows[8..64]
                    .iter()
                    .all(|row| row["assessment"]["applied"] == "no(budget)"
                        && row["assessment"]["record"].is_string())
            );
            assert!(rows[64]["assessment"]["record"].is_null());
        }
        println!("v1.7.14 explicit assessments matched {case}");
    }
}

#[test]
fn proposals_and_findings_match_saved_v1_7_14_state() {
    let f = Fixture::new();
    let allow = ["MIT"];
    let all = |case| f.compare(case, None, &allow);
    assert_eq!(
        all("absent state"),
        json!({"proposals": [], "findings": []})
    );
    assert!(!f.state.exists());

    let release_spec = registration("release", "release");
    let meta_spec = registration("metadata", "release");
    let docs = registration("docs", "doc");
    let missing = registration("missing", "doc");
    let corrupt = registration("corrupt", "doc");
    let discovered = registration("discovered", "doc");
    let registry = json!({
        "version": 1, "kind": "oah-sources-registry", "sources": {
            "release": release_spec, "metadata": meta_spec, "docs": docs, "missing": missing,
            "corrupt": corrupt, "discovered": discovered, "bad-registry-entry": 42,
        },
    });
    f.json("registry.json", &registry);

    let mit_text =
        include_str!("../../../LICENSE").replace("open-agent-harness contributors", "Acme");
    let mit = f.license(mit_text.as_bytes());
    let gpl = f.license(b"GNU GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007\n");
    let old_release = release("pkg@v1.5.0+build.01", ABSENT, false);
    let new_release = release("pkg@v1.6.0-rc.1", ABSENT, true);
    let old = f.snapshot(&release_spec, "old", old_release.clone(), mit.clone());
    let new = f.snapshot(&release_spec, "new", new_release, gpl);
    let meta_old = f.snapshot(&meta_spec, "meta old", old_release.clone(), mit.clone());
    let mut new_metadata = old_release;
    new_metadata["metadata_digest"] = json!("sha256:".to_owned() + &"2".repeat(64));
    let meta_new = f.snapshot(&meta_spec, "meta new", new_metadata, mit);
    let doc_old = f.snapshot(&docs, "doc old", Value::Null, Value::Null);
    let doc_new = f.snapshot(&docs, "doc new", Value::Null, Value::Null);
    let doc_same_key = f.snapshot(&discovered, "doc new", Value::Null, Value::Null);
    let corrupt_snapshot = format!("sha256:{}", f.addressed("snapshots", ".json", b"{}"));

    f.json("heads/release.json", &head(&release_spec, &new));
    f.json("heads/metadata.json", &head(&meta_spec, &meta_new));
    f.json("heads/docs.json", &head(&docs, &doc_new));
    let mut missing_head = head(&missing, ABSENT);
    missing_head["problems"] = json!(["path-missing", "ref-missing"]);
    f.json("heads/missing.json", &missing_head);
    f.write("heads/corrupt.json", b"{}");
    let mut discovered_head = head(&discovered, &doc_same_key);
    discovered_head["discovered"] = json!({"snapshot": corrupt_snapshot, "at": AT});
    f.json("heads/discovered.json", &discovered_head);

    let mut wrong = reference(&docs, &doc_old);
    wrong["spec_digest"] = json!(ABSENT);
    let mut null_snapshot = reference(&docs, ABSENT);
    null_snapshot.as_object_mut().unwrap().remove("snapshot");
    let mut designs = json!({"version": 1, "kind": "oah-sources-designs", "designs": {
        "a-key": association("uid-é", "대시", vec![
            reference(&meta_spec, &meta_old), reference(&release_spec, &old), wrong,
            reference(&docs, &doc_old), reference(&docs, &doc_new), reference(&docs, &doc_same_key),
            reference(&docs, ABSENT), reference(&docs, &corrupt_snapshot), null_snapshot,
            reference(&missing, ABSENT), reference(&corrupt, ABSENT), reference(&discovered, ABSENT),
            json!({"id": "bad-registry-entry"}), json!({"id": "unregistered"}),
        ]),
        "m-key": {"version": 1, "kind": "oah-source-association", "generation": true, "sources": []},
        "z-key": association("uid-2", "dashboard", vec![reference(&docs, &doc_old)]),
    }});
    f.json("designs.json", &designs);
    let first = all("mixed state and ordering");
    let proposals = first["proposals"].as_array().unwrap();
    assert_eq!(proposals.len(), 7);
    assert_eq!(proposals[0]["kind"], "release-metadata-changed");
    assert_eq!(proposals[0]["labels"], json!(["semver-pre"]));
    assert_eq!(proposals[1]["kind"], "new-release");
    assert_eq!(
        proposals[1]["labels"],
        json!(["semver-minor", "prerelease", "license eligible -> excluded"])
    );
    assert_eq!(proposals[2]["kind"], "content-changed");
    assert_eq!(proposals[5]["from_snapshot"], "None");
    assert_eq!(proposals[6]["uid"], "uid-2");
    let kinds: Vec<_> = first["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "locator-mismatch",
            "snapshot-missing",
            "snapshot-missing",
            "snapshot-missing",
            "attention",
            "state-corrupt",
            "state-corrupt",
            "unregistered",
            "unregistered",
            "state-corrupt"
        ]
    );

    let key = |index: usize| proposals[index]["key"].as_str().unwrap();
    f.json(
        "dismissals.json",
        &json!({"version": 1, "dismissed": {
            (key(0)): [], (key(1)): {"reason": "deferred for review", "at": AT}, (key(2)): true,
            (key(3)): {"reason": 7},
        }}),
    );
    let dismissed = all("dismissed and malformed dismissal entries");
    assert_eq!(dismissed["proposals"][0]["status"], "open");
    assert_eq!(dismissed["proposals"][1]["reason"], "deferred for review");
    assert_eq!(dismissed["proposals"][2]["status"], "dismissed");
    assert_eq!(dismissed["proposals"][3]["reason"], 7);
    assert_eq!(
        dismissed["proposals"][1]["assessment"]["jev"],
        "unused(not-assessed)"
    );

    let filter = Some(("uid-2", "dashboard"));
    let filtered = f.compare("design by UID and key", filter, &allow);
    assert_eq!(filtered["proposals"], json!([dismissed["proposals"][6]]));
    assert_eq!(filtered["findings"].as_array().unwrap().len(), 1);
    let no_match = f.compare(
        "display name is not a UID",
        Some(("display", "dashboard")),
        &allow,
    );
    assert_eq!(no_match["proposals"], json!([]));
    assert_eq!(no_match["findings"], filtered["findings"]);

    designs["designs"]["a-key"]["generation"] = json!(4);
    designs["designs"]["a-key"]["observed_at"] = Value::Null;
    f.json("designs.json", &designs);
    assert_eq!(
        all("association digest ignores publication metadata"),
        dismissed
    );
    fs::create_dir(f.env.cwd().join(".oah")).unwrap();
    fs::write(
        f.env.cwd().join(".oah/config.toml"),
        "[sources]\nlicense_allow = []\n",
    )
    .unwrap();
    let policy = f.compare(
        "current license policy reclassifies both snapshots",
        None,
        &[],
    );
    assert_eq!(
        policy["proposals"][1]["labels"],
        json!(["semver-minor", "prerelease"])
    );
    assert_eq!(policy["proposals"][1]["key"], key(1));
    fs::remove_file(f.env.cwd().join(".oah/config.toml")).unwrap();

    designs["designs"]["a-key"]["sources"]
        .as_array_mut()
        .unwrap()
        .insert(0, Value::Null);
    f.json("designs.json", &designs);
    let malformed = SourceReader::open(&f.env).unwrap().proposals(None).unwrap();
    assert_eq!(malformed.proposals.len(), proposals.len());
    assert_eq!(malformed.findings[0].kind, "state-corrupt");
    assert!(
        malformed.findings[0]
            .detail
            .contains("malformed source reference")
    );

    f.json("registry.json", &json!({"version": 9}));
    let invalid_registry = all("registry envelope is a read error");
    assert!(
        invalid_registry["error"]
            .as_str()
            .unwrap()
            .contains("registry.json")
    );
    f.json("dismissals.json", &json!({"version": 1, "dismissed": []}));
    let invalid_dismissals = all("malformed dismissal envelope precedes registry error");
    assert_eq!(invalid_dismissals["findings"][0]["kind"], "state-corrupt");
    assert!(
        invalid_dismissals["findings"][0]["detail"]
            .as_str()
            .unwrap()
            .starts_with("dismissals.json:")
    );
    f.write("designs.json", b"{\"version\":1,\"version\":1}");
    let invalid_designs = all("malformed association cache precedes dismissal finding");
    assert!(
        invalid_designs["findings"][0]["detail"]
            .as_str()
            .unwrap()
            .starts_with("designs.json:")
    );
}
