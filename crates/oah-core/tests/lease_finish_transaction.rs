use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use oah_core::Coded;
use oah_core::gates::guard::{GuardReport, Outcome};
use oah_core::intent;
use oah_core::lease_document::{
    CheckedLeaseFinish, FinishDesignReport, FinishWikiReport, LeaseFinish, LeaseWriteError,
    finish_lease, project_lease_status, read_lease_document,
};
use oah_core::paths::{Env, canonical_folder};
use serde_json::{Value, json};

const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const SOURCE_TREE: &str = "0e531d129f81cfdb063115d017f23a641cbbd966";
const PACKET: &str = "<!-- OAH_INTENT:BEGIN -->
## Intent
Intent-ID: finish
Revision: 1
Status: accepted
### Problem
Check the finish transaction.
### Desired outcome
Close the lease and record the finished event.
### Success conditions
- AC1: Preserve other leases
### Constraints
### Non-goals
### Open questions
<!-- OAH_INTENT:END -->
";
const HISTORY: &str = "{\"event\":\"note\",\"task\":\"keep\",\"message\":\"unchanged\"}\n";
const REFUSAL: &str = "the locked Design check rejected the fixture";

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    state: PathBuf,
    env: Env,
    python: Option<OsString>,
}

impl Fixture {
    fn new(python: Option<OsString>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical_folder(temp.path()).unwrap();
        let repo = root.join("synthetic checkout");
        let state = root.join("state");
        let home = root.join("home");
        for folder in [&repo, &state, &home] {
            fs::create_dir(folder).unwrap();
        }
        let mut env = Env::new(&repo).unwrap();
        for name in ["PATH", "SYSTEMROOT", "WINDIR", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(name) {
                env.set(name, value);
            }
        }
        env.set("HOME", &home);
        env.set("USERPROFILE", &home);
        env.set("GIT_CONFIG_NOSYSTEM", "1");
        env.set("GIT_CONFIG_GLOBAL", home.join("absent-git-config"));
        env.set("OAH_STATE_DIR", &state);
        let fixture = Self {
            _temp: temp,
            root,
            repo,
            state,
            env,
            python,
        };
        fixture.git(&fixture.repo, &["init", "-q", "--template="]);
        if fixture.python.is_some() {
            let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let tree = fixture.git(&source, &["rev-parse", &format!("{PIN}:src/oah")]);
            assert_eq!(std::str::from_utf8(&tree).unwrap().trim(), SOURCE_TREE);
            let archive = fixture.git(&source, &["archive", "--format=tar", PIN, "src/oah"]);
            fixture.oracle("extract", &archive, false);
        }
        fixture
    }

    fn command(&self, program: &OsStr, cwd: &Path) -> Command {
        let mut command = Command::new(program);
        command.current_dir(cwd).env_clear().envs(self.env.vars());
        command
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> Vec<u8> {
        let output = self
            .command(OsStr::new("git"), cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        output.stdout
    }

    fn oracle(&self, mode: &str, input: &[u8], worker: bool) -> Value {
        let mut command = self.command(self.python.as_ref().unwrap(), &self.root);
        if worker {
            command.env("OAH_WORKER", "1");
        }
        let mut child = command
            .args([
                "-B",
                "-I",
                "-S",
                "-X",
                "utf8",
                "-c",
                include_str!("lease_finish_transaction_oracle.py"),
                mode,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn reset(&self, before: &str, pending: Option<&str>) {
        fs::write(self.state.join("leases.json"), before).unwrap();
        fs::write(self.state.join("events.jsonl"), HISTORY).unwrap();
        assert!(!self.state.join("transaction.json").exists());
        if let Some(journal) = pending {
            fs::write(self.state.join("transaction.json"), journal).unwrap();
        }
    }

    fn effects(&self, kept: &str, expected_events: usize) -> Value {
        let leases = fs::read_to_string(self.state.join("leases.json")).unwrap();
        assert!(
            leases.contains(kept),
            "the other record lost its original bytes"
        );
        let history = fs::read_to_string(self.state.join("events.jsonl")).unwrap();
        let rest = history
            .strip_prefix(HISTORY)
            .expect("history was rewritten");
        let events: Vec<Value> = rest
            .lines()
            .map(|line| {
                let mut event: Value = serde_json::from_str(line).unwrap();
                let fields = event.as_object_mut().unwrap();
                assert!(
                    fields
                        .remove("ts")
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .ends_with('Z')
                );
                let tx = fields.remove("transaction_id").unwrap();
                let tx = tx.as_str().unwrap();
                assert_eq!(tx.len(), 32);
                assert!(tx.bytes().all(|byte| byte.is_ascii_hexdigit()));
                event
            })
            .collect();
        assert_eq!(events.len(), expected_events);
        assert!(!self.state.join("transaction.json").exists());
        let document: Value = serde_json::from_str(&leases).unwrap();
        assert_eq!(document["version"], 1);
        json!({"leases": document["leases"], "events": events})
    }

    fn run(&self, case: &str, code: Option<&str>, checks: usize) {
        let bound = matches!(case, "bound" | "missing-design-report" | "intent-moved");
        let design = matches!(case, "bound" | "missing-design-report");
        let parsed = intent::parse(PACKET).unwrap();
        fs::write(self.repo.join("packet.md"), PACKET).unwrap();
        let mut target = json!({
            "id": "lease-one", "task": "finish", "agent": "holder", "worktree": self.repo,
            "scope": ["src"], "note": "", "generation": 1, "gates": ["reports/GATES.md"],
            "created_at": "2025-01-01T00:00:00Z", "expires_at": "2025-01-02T00:00:00Z",
        });
        if case == "ordinary" {
            target.as_object_mut().unwrap().remove("generation");
        }
        if bound {
            target["intent"] = json!({"source": "packet.md", "id": parsed.id, "revision": 1,
                "digest": parsed.digest, "acs": parsed.acs().collect::<Vec<_>>()});
        }
        if design {
            let digest = format!("sha256:{}", "1".repeat(64));
            let uid = "2".repeat(32);
            target["design"] = json!({
                "version": 2, "task_identity": {"repo_common_identity": digest, "task_id": "finish", "task_instance_id": uid},
                "basis": digest, "binding": {"project": "demo", "design": "page", "uid": uid, "revision": 1, "digest": digest},
                "carried": [], "draft_ack": null,
            });
        }
        let mut other = target.clone();
        let other_fields = other.as_object_mut().unwrap();
        other_fields.remove("design");
        other_fields.remove("intent");
        other["task"] = json!("keep");
        other["id"] = json!("other-lease");
        other["unknown"] = json!({"marker": "별도 레코드"});
        let kept = serde_json::to_string_pretty(&other).unwrap();
        let state = |target: Option<&Value>| {
            let target = target.map_or_else(String::new, |row| format!("{row}, "));
            format!(
                "{{\"version\": 1, \"leases\": [{target}{kept}], \"extension\": {{\"kept\": true}}}}\n"
            )
        };
        let inspected = state(Some(&target));
        let doc = read_lease_document(Some(inspected.as_bytes())).unwrap();
        let entries = project_lease_status(&doc, b"2026-01-01T00:00:00Z").unwrap();
        let checked = CheckedLeaseFinish::check(&entries[0], bound.then_some("-"), || {
            Ok(format!("{}\nAC1: met — synthetic record\n", parsed.line()).into_bytes())
        })
        .unwrap();
        let mut current = target.clone();
        match case {
            "generation" => current["generation"] = json!(2),
            "id" => current["id"] = json!("replacement"),
            "same-generation-change" => current["note"] = json!("edited"),
            "intent-moved" => fs::write(
                self.repo.join("packet.md"),
                PACKET.replace("Revision: 1", "Revision: 2"),
            )
            .unwrap(),
            _ => {}
        }
        let before = state((case != "missing").then_some(&current));
        let pending = (case == "recovery").then(|| {
            let id = "1234567890abcdef1234567890abcdef";
            format!("{{\"version\":1,\"transaction_id\":\"{id}\",\"event\":{{\"transaction_id\":\"{id}\",\"ts\":\"2026-01-01T00:00:00Z\",\"event\":\"lease_finished\",\"task\":\"finish\"}},\"state\":{}}}\n", state(None).trim_end())
        });
        self.reset(&before, pending.as_deref());
        let agent = if case == "wrong-agent" {
            "other"
        } else {
            "holder"
        };
        let mut changed = vec!["src/changed.rs".into()];
        let outside = matches!(case, "outside" | "allowed" | "design-refusal");
        if outside {
            changed.extend((0..22).map(|index| format!("other/{index}")));
        }
        let gates = GuardReport {
            outcome: Outcome::Handoff,
            verified: true,
            handoff: vec!["G3".into()],
            summary_text: None,
            reason: String::new(),
            ledger_count: 1,
        };
        let exemptions = [("wiki/log.md".into(), "a".repeat(64))];
        let problems = ["wiki verifier unavailable".into()];
        let wiki = match case {
            "bound" => Some(FinishWikiReport::Verified {
                exempt: &exemptions,
            }),
            "allowed" => Some(FinishWikiReport::Override {
                problems: &problems,
            }),
            _ => None,
        };
        let gate_report = (case != "ordinary").then_some(&gates);
        let design_report = || FinishDesignReport {
            version: 1,
            state: "current",
            fingerprint: format!("sha256:{}", "3".repeat(64)),
            evidence_key: format!("sha256:{}", "4".repeat(64)),
            outputs: None,
        };
        let worker = case == "worker";
        let env = if worker {
            self.env.clone().with("OAH_WORKER", "1")
        } else {
            self.env.clone()
        };
        let mut observed_checks = 0;
        let result = finish_lease(
            &env,
            LeaseFinish {
                checked: &checked,
                agent,
                summary: "finished • fixture",
                changed: &changed,
                allow_out_of_scope: case == "allowed",
                gate_report,
                wiki_report: wiki,
            },
            |doc, locked| {
                observed_checks += 1;
                assert_eq!(locked.record.task.as_ref(), b"finish");
                assert!(
                    doc.records
                        .iter()
                        .any(|record| std::ptr::eq(locked.record, record))
                );
                if self.python.is_some() {
                    assert_eq!(self.oracle("probe-lock", b"", false), json!(true));
                }
                if case == "design-refusal" {
                    Err(FinishError::Design)
                } else {
                    Ok((case == "bound").then(design_report))
                }
            },
        );
        assert_eq!(observed_checks, checks, "{case}");
        let expected_events = usize::from(code.is_none() || case == "recovery");
        let observation = |result| match result {
            Ok(finished) => {
                let oah_core::lease_document::FinishedLease {
                    task,
                    agent,
                    lease_id,
                    out_of_scope,
                } = finished;
                assert_eq!(code, None, "{case}");
                assert_eq!(
                    out_of_scope,
                    if outside {
                        changed[1..].to_vec()
                    } else {
                        vec![]
                    }
                );
                json!({"task": task, "agent": agent, "lease_id": lease_id, "out_of_scope": out_of_scope})
            }
            Err(error) => {
                let (actual, message) = match error {
                    FinishError::Core(error) => (error.code(), error.message()),
                    FinishError::Design => ("OAH_DESIGN_CHANGED", REFUSAL.into()),
                };
                assert_eq!(Some(actual), code, "{case}: {message}");
                json!({"code": actual, "message": message})
            }
        };
        let native = observation(result);
        let effects = self.effects(&kept, expected_events);
        let stored = fs::read_to_string(self.state.join("leases.json")).unwrap();
        let stored_json: Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(stored_json["extension"], json!({"kept": true}));
        if code.is_some() && pending.is_none() {
            assert_eq!(stored, before, "{case}");
        }
        if case == "bound" {
            let event = &effects["events"][0];
            assert_eq!(event["design"], target["design"]);
            assert_eq!(event["bound_intent"], target["intent"]);
            assert_eq!(event["declared_gates"], target["gates"]);
            assert_eq!(event["design_report"], json!(design_report()));
            assert_eq!(
                event["intent"],
                json!({"line": parsed.line(), "acs": {"AC1": "met"}})
            );
        }

        if self.python.is_some()
            && !matches!(case, "same-generation-change" | "missing-design-report")
        {
            self.reset(&before, pending.as_deref());
            let input = json!({
                "task": "finish", "agent": agent, "lease_id": target["id"], "summary": "finished • fixture",
                "changed": changed, "allow_out_of_scope": case == "allowed", "gate_report": gate_report.map(GuardReport::event),
                "wiki_report": match case {
                    "bound" => json!({"task": "finish", "exempt": exemptions}),
                    "allowed" => json!({"task": "finish", "override": true, "problems": problems}),
                    _ => Value::Null,
                },
                "checked_generation": target["generation"].as_u64().unwrap_or(0), "checked_binding": target["intent"],
                "intent_report": checked.intent_report(), "design_report": (case == "bound").then(design_report),
                "design_refusal": (case == "design-refusal").then_some(REFUSAL),
            });
            let released = self.oracle("finish", &serde_json::to_vec(&input).unwrap(), worker);
            assert_eq!(released["checks"], checks, "{case}");
            assert_eq!(native, released["result"], "{case}");
            assert_eq!(effects, self.effects(&kept, expected_events), "{case}");
        }
        eprintln!("finish transaction: {case} passed");
    }
}

#[derive(Debug)]
enum FinishError {
    Core(LeaseWriteError),
    Design,
}

impl From<LeaseWriteError> for FinishError {
    fn from(error: LeaseWriteError) -> Self {
        Self::Core(error)
    }
}

fn scenarios(python: Option<OsString>) {
    let fixture = Fixture::new(python);
    for (case, code, checks) in [
        ("ordinary", None, 1),
        ("bound", None, 1),
        ("allowed", None, 1),
        ("generation", Some("OAH_LEASE_CHANGED"), 0),
        ("id", Some("OAH_LEASE_CHANGED"), 0),
        ("missing", Some("OAH_LEASE_CHANGED"), 0),
        ("same-generation-change", Some("OAH_LEASE_CHANGED"), 0),
        ("wrong-agent", Some("OAH_LEASE_NOT_YOURS"), 0),
        ("outside", Some("OAH_SCOPE_EXCEEDED"), 1),
        ("design-refusal", Some("OAH_DESIGN_CHANGED"), 1),
        ("missing-design-report", Some("OAH_DESIGN_CHANGED"), 1),
        ("intent-moved", Some("OAH_INTENT_NOT_CURRENT"), 0),
        ("worker", Some("OAH_WORKER_LEASE_REFUSED"), 0),
        ("recovery", Some("OAH_LEASE_CHANGED"), 0),
    ] {
        fixture.run(case, code, checks);
    }
}

#[test]
fn native_finish_publication() {
    scenarios(None);
}

#[test]
#[ignore = "requires the local v1.7.14 Git object and CPython 3.14"]
fn pinned_finish_transaction_replay() {
    let python = std::env::var_os("OAH_LEASE_FINISH_ORACLE_PYTHON").expect(
        "set OAH_LEASE_FINISH_ORACLE_PYTHON to the CPython 3.14 executable on this platform",
    );
    scenarios(Some(python));
}
