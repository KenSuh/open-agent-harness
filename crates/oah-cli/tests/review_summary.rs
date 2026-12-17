use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use oah_core::fsx::Fingerprint;
use oah_core::intent::parse;
use serde_json::{Value, json};

const TASK: &str = "synthetic";
const AT: &str = "2026-01-02T03:04:05Z";
const SOURCE: &str = ".oah/tasks/synthetic/PACKET.md";
const GATES: &str = ".oah/tasks/synthetic/GATES.md";
const GATE_SUMMARY: &str = ".oah/tasks/synthetic/GATES.summary.md";
const PACKET: &str = "<!-- OAH_INTENT:BEGIN -->\n## Intent\nIntent-ID: synthetic\nRevision: 1\nStatus: accepted\n### Problem\nA fixture.\n### Desired outcome\nA result.\n### Success conditions\n- AC1: It works.\n### Constraints\nSynthetic only.\n### Non-goals\nNone.\n### Open questions\nNone.\n<!-- OAH_INTENT:END -->\n";

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", Fingerprint::of(bytes).to_hex())
}

fn isolated(program: impl AsRef<std::ffi::OsStr>, cwd: &Path) -> Command {
    let mut command = Command::new(program);
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(key);
        }
    }
    command
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", cwd.join("absent-global-git-config"))
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF");
    command
}

fn snapshot(folder: &Path) -> BTreeMap<PathBuf, (std::time::SystemTime, Option<Vec<u8>>)> {
    let mut result = BTreeMap::new();
    let mut pending = vec![folder.to_owned()];
    while let Some(path) = pending.pop() {
        let meta = path.metadata().unwrap();
        let contents = if meta.is_dir() {
            pending.extend(
                fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
            None
        } else {
            Some(fs::read(&path).unwrap())
        };
        result.insert(path, (meta.modified().unwrap(), contents));
    }
    result
}

fn write(path: &Path, data: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn jsonl(path: &Path, entries: &[Value]) {
    let mut bytes = Vec::new();
    for entry in entries {
        serde_json::to_writer(&mut bytes, entry).unwrap();
        bytes.push(b'\n');
    }
    write(path, bytes);
}

struct Fixture {
    _folder: tempfile::TempDir,
    root: PathBuf,
    state: PathBuf,
    base: String,
    head: String,
    binding: Value,
    design: Value,
    index: Vec<Value>,
    log: Vec<Value>,
}

impl Fixture {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let root = oah_core::paths::canonical_folder(folder.path())
            .unwrap()
            .join("project space");
        fs::create_dir(&root).unwrap();
        let state = root.parent().unwrap().join("task state");
        let packet = parse(PACKET).unwrap();
        let binding = json!({"source": SOURCE, "id": TASK, "revision": 1, "digest": packet.digest, "acs": ["AC1"]});
        let result = Self {
            _folder: folder,
            root,
            state,
            base: String::new(),
            head: String::new(),
            binding,
            design: Value::Null,
            index: vec![],
            log: vec![],
        };
        result.git(&["init", "--quiet", "--template=", "--initial-branch=main"]);
        result
    }

    fn git(&self, args: &[&str]) -> String {
        let out = isolated("git", &self.root)
            .args([
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.eol=lf",
                "-c",
                "user.name=Synthetic",
                "-c",
                "user.email=synthetic@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, label: &str) -> String {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--allow-empty", "-m", label]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn commits(&mut self) {
        write(&self.root.join(SOURCE), PACKET);
        self.base = self.commit("fixture base");
        write(&self.root.join("nested/Agents.md"), "test rule\n");
        let sha = "a".repeat(64);
        write(
            &self.root.join(GATE_SUMMARY),
            format!(
                "# oah gates summary v1\r\nverified: unlazy\r\nG1 met binding=none title={sha} check=none expect=none evidence={sha} inputs=none\r\n"
            ),
        );
        self.head = self.commit("fixture head");
    }

    fn lease(&self, binding: &Value) {
        let lease = json!({"id": "synthetic-lease", "task": TASK, "worktree": self.root, "agent": "codex",
            "scope": ["src"], "note": "synthetic only", "created_at": AT, "expires_at": "2099-01-01T01:00:00Z",
            "intent": binding, "gates": []});
        write(
            &self.state.join("leases.json"),
            serde_json::to_vec(&json!({"version": 1, "leases": [lease]})).unwrap(),
        );
    }

    fn closed_lease(&self) {
        jsonl(
            &self.state.join("events.jsonl"),
            &[
                json!({"event": "lease_started", "task": TASK, "at": AT, "lease_id": "synthetic-lease",
                "intent": self.binding, "worktree": self.root, "gates": []}),
                json!({"event": "lease_finished", "task": TASK, "at": AT, "lease_id": "synthetic-lease"}),
            ],
        );
    }

    fn review(&self, file: &str) -> PathBuf {
        self.state.join("reviews").join(TASK).join(file)
    }

    fn bind_design(&mut self) {
        let at = "2026-01-02T03:04:05+00:00";
        let uid = "0123456789abcdef0123456789abcdef";
        let project = ".oah/designs/demo";
        let write_json = |path: &str, value: Value| {
            write(
                &self.root.join(project).join(path),
                serde_json::to_vec(&value).unwrap(),
            );
        };
        let hash = |value: &Value| digest(&serde_json::to_vec(value).unwrap());
        let parts = json!({"design": digest(b"fixture design\n")});
        let design_digest = hash(
            &json!({"design": "page", "uid": uid, "project": "demo", "title": "Page", "parts": parts}),
        );
        let revision = json!({"at": at, "design": "page", "digest": design_digest, "event": "r",
            "kind": "oah-design-revision", "origin": "new", "parent": null, "parts": parts, "project": "demo",
            "reason": "Synthetic", "revision": 1, "title": "Page", "uid": uid, "version": 1});
        let acceptance = json!({"at": at, "design": "page", "digest": design_digest, "event": "a",
            "kind": "oah-design-acceptance", "manifest": hash(&revision), "previous": null, "project": "demo",
            "reason": "Synthetic", "revision": 1, "sequence": 1, "uid": uid, "version": 1});
        write_json(
            "project.json",
            json!({"authority": "refs/heads/main", "created_at": at, "event": "p",
            "former_titles": [], "id": "demo", "kind": "oah-design-project", "title": "Demo",
            "title_revision": 1, "uid": uid, "version": 1}),
        );
        write_json(
            "page/design.json",
            json!({
                "accepted": {"digest": design_digest, "record": hash(&acceptance), "revision": 1, "sequence": 1},
            "created_at": at, "current": {"digest": design_digest, "manifest": hash(&revision), "revision": 1},
                "id": "page", "kind": "oah-design", "project": "demo", "uid": uid, "version": 1
            }),
        );
        write_json("page/acceptances/a1.json", acceptance);
        write_json("page/revisions/r1/revision.json", revision);
        write(
            &self.root.join(project).join("page/revisions/r1/design.md"),
            b"fixture design\n",
        );
        self.head = self.commit("add synthetic design records");
        let common = self.root.join(".git").to_str().unwrap().replace('\\', "/");
        let identity = json!({"repo_common_identity": digest(common.as_bytes()), "task_id": TASK, "task_instance_id": uid});
        let basis = hash(
            &json!({"version": 2, "task_identity": identity, "project_uid": uid, "design_id": "page",
            "intent": self.binding, "scope": ["src"], "gates": []}),
        );
        let binding = json!({"project": "demo", "design": "page", "uid": uid, "revision": 1, "digest": design_digest});
        let path = self.state.join("leases.json");
        let mut lease: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        lease["leases"][0]["design"] = json!({"version": 2, "task_identity": identity, "basis": basis, "binding": binding,
            "draft_ack": null, "carried": []});
        write(&path, serde_json::to_vec(&lease).unwrap());
        self.design = json!({"evidence_key": hash(&json!({
            "version": 2, "task_identity": identity, "task_basis_digest": basis, "design_binding": binding,
        }))});
    }

    fn receipt(&mut self, outcome: &str) {
        let number = self.index.len() + 1;
        let run = format!("r20260102T030405Z-{number:08x}");
        let (severity, verdict, code) = if outcome == "changes-requested" {
            ("P1", "request_changes", "OAH_REVIEW_CHANGES_REQUESTED")
        } else {
            ("P2", "approve", "OAH_REVIEW_CONVERGED")
        };
        let id = format!("R{number}-F1");
        let history: Vec<_> = self
            .index
            .iter()
            .map(|row| {
                json!({
                    "kind": row["kind"], "name": row["name"], "digest": row["digest"],
                })
            })
            .collect();
        let receipt = json!({
            "schema": 1, "kind": "receipt", "task": TASK, "round": number, "series_round": number,
            "base": self.base, "head": self.head, "verdict": verdict, "outcome": outcome,
            "intent": self.binding, "intent_digest": self.binding["digest"], "independent": false,
            "reviewer": {"engine": "codex", "cli_path": "/synthetic/private/path", "cli_version": "fixture | v1",
                "cli_sha256": "a".repeat(64), "effort_verified": true, "run_id": run},
            "findings": [{"finding_id": id, "class_id": "C1", "severity": severity, "axis": "tests",
                "title": "`@synthetic`\n[link](https://fixture.invalid) | 뒤", "location": "src/`case`.rs:2"}],
            "classes": [{"class_id": "C1", "mechanism": "fixture", "rule": "fixture"}],
            "follow_ups": if severity == "P2" { vec![id] } else { Vec::new() },
            "history": history, "history_digest": digest(&serde_json::to_vec(&history).unwrap()),
            "design": self.design,
        });
        let bytes = serde_json::to_vec(&receipt).unwrap();
        let name = format!("R{number}.json");
        write(&self.review(&name), &bytes);
        self.index.push(json!({"kind": "receipt", "name": name, "digest": digest(&bytes), "recorded_at": AT,
            "round": number, "series_round": number, "base": self.base, "head": self.head, "verdict": verdict,
            "outcome": outcome}));
        self.log.push(json!({"event": "start", "task": TASK, "at": AT, "round": number, "series_round": number,
            "base": self.base, "head": self.head, "run_id": run, "attempt": 1, "decision": null}));
        self.log.push(json!({"event": "finish", "task": TASK, "at": AT, "round": number, "series_round": number,
            "base": self.base, "run_id": run, "attempt": 1, "code": code, "counted": true, "receipt": name,
            "outcome": outcome}));
        self.save();
    }

    fn next_round(&mut self, spent: bool) {
        for attempt in 1..=if spent { 2 } else { 1 } {
            let run = format!("r20260102T030407Z-{attempt:08x}");
            self.log.push(json!({"event": "start", "task": TASK, "at": AT, "round": 2, "series_round": 2,
                "base": self.base, "head": self.head, "run_id": run, "attempt": attempt, "max_rounds": 1}));
            if spent {
                self.log.push(json!({"event": "finish", "task": TASK, "at": AT, "round": 2, "series_round": 2,
                    "base": self.base, "run_id": run, "attempt": attempt, "counted": false, "code": "OAH_REVIEW_NEEDS_DECISION"}));
            }
        }
        self.save();
    }

    fn save(&self) {
        jsonl(&self.review("index.jsonl"), &self.index);
        jsonl(&self.review("rounds.jsonl"), &self.log);
    }

    fn oah(&self, args: &[&str], python_override: bool) -> (i32, String, String) {
        let mut command = isolated(env!("CARGO_BIN_EXE_oah"), &self.root);
        command.env("OAH_STATE_DIR", &self.state).args(args);
        if python_override {
            command.env("OPEN_AGENT_HARNESS_PYTHON", self.root.join("absent-python"));
        }
        let output = command.output().unwrap();
        (
            output.status.code().unwrap(),
            normalize(output.stdout),
            normalize(output.stderr),
        )
    }
}

fn normalize(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap().replace("\r\n", "\n")
}

const CASES: &[&str] = &[
    "unborn",
    "empty",
    "invalid-task",
    "current",
    "closed",
    "moved",
    "unbound",
    "rebound",
    "later-round",
    "changes",
    "pending-budget",
    "multiple",
    "broken-index",
    "broken-log",
    "committed-ledger",
    "invalid-gate",
    "no-publication",
    "crossed-finish",
    "uncommitted-intent",
    "broken-history",
    "design-current",
    "design-stale",
];

fn fixture(name: &str) -> Fixture {
    let mut f = Fixture::new();
    if name == "unborn" {
        return f;
    }
    f.commits();
    if matches!(name, "empty" | "invalid-task") {
        return f;
    }
    if name == "closed" {
        f.closed_lease();
    } else if name != "unbound" {
        f.lease(&f.binding);
    }
    if matches!(name, "design-current" | "design-stale") {
        f.bind_design();
    }
    f.receipt(
        if matches!(
            name,
            "changes" | "pending-budget" | "multiple" | "committed-ledger"
        ) {
            "changes-requested"
        } else {
            "converged"
        },
    );
    match name {
        "moved" => {
            f.commit("move HEAD");
        }
        "rebound" => {
            let mut next = f.binding.clone();
            next["revision"] = json!(2);
            f.lease(&next);
        }
        "later-round" => f.next_round(false),
        "pending-budget" => f.next_round(true),
        "multiple" => f.receipt("converged"),
        "broken-log" => write(&f.review("rounds.jsonl"), b"{"),
        "broken-index" => {
            f.index
                .push(json!({"kind": "receipt", "name": "R2.json", "digest": digest(b"missing")}));
            f.save();
        }
        "committed-ledger" => {
            write(
                &f.root.join(".oah/config.toml"),
                "[gates]\ncommit_ledgers = true\n",
            );
            write(
                &f.root.join(GATES),
                "# Gates\n\n- [ ] G1: synthetic gate\n  EVIDENCE: pending\n",
            );
            f.commit("add a structural gate ledger");
        }
        "invalid-gate" => {
            write(&f.root.join(GATE_SUMMARY), "# an invalid gate summary\n");
            f.commit("replace gate summary grammar");
        }
        "no-publication" => fs::remove_file(f.review("rounds.jsonl")).unwrap(),
        "crossed-finish" => {
            f.log[1]["head"] = json!(f.base);
            f.save();
        }
        "uncommitted-intent" => write(
            &f.root.join(SOURCE),
            PACKET.replace("A fixture.", "Changed locally."),
        ),
        "broken-history" => {
            let mut receipt: Value =
                serde_json::from_slice(&fs::read(f.review("R1.json")).unwrap()).unwrap();
            receipt["history_digest"] = json!(digest(b"bad"));
            let bytes = serde_json::to_vec(&receipt).unwrap();
            f.index[0]["digest"] = json!(digest(&bytes));
            write(&f.review("R1.json"), bytes);
            f.save();
        }
        "design-stale" => write(
            &f.root.join(".oah/designs/demo/page/revisions/r1/design.md"),
            b"modified synthetic part\n",
        ),
        _ => {}
    }
    f
}

fn args(name: &str, as_json: bool) -> Vec<&str> {
    let mut result = vec![
        "review",
        "summary",
        "--task",
        if name == "invalid-task" {
            "../invalid"
        } else {
            TASK
        },
    ];
    if as_json {
        result.push("--json");
    }
    result
}

type Output = (i32, String, String);

fn check(name: &str, f: &Fixture) -> (Output, Output) {
    let before = snapshot(f.root.parent().unwrap());
    let json_out = f.oah(&args(name, true), false);
    let text = f.oah(&args(name, false), false);
    assert_eq!(
        snapshot(f.root.parent().unwrap()),
        before,
        "{name}: summary wrote files"
    );
    let value: Value =
        serde_json::from_str(&json_out.1).unwrap_or_else(|_| panic!("{name}: {json_out:?}"));
    if matches!(name, "unborn" | "empty" | "invalid-task" | "broken-log") {
        assert_eq!((json_out.0, text.0), (1, 1), "{name}: {value}");
        let code = match name {
            "invalid-task" => "OAH_TASK_INVALID",
            "broken-log" => "OAH_REVIEW_STATE_INVALID",
            _ => "OAH_REVIEW_SUMMARY_EMPTY",
        };
        assert_eq!(value["code"], code, "{name}: {value}");
        assert_eq!(json_out.2, text.2);
        assert!(text.1.is_empty());
    } else {
        assert_eq!((json_out.0, text.0), (0, 0), "{name}: {json_out:?}");
        assert_eq!(value["markdown"], text.1, "{name}");
        assert_eq!(
            value["status"]["converged"],
            matches!(name, "current" | "closed" | "multiple" | "design-current"),
            "{name}: {} lease status: {:?}",
            value["status"],
            f.oah(&["status", "--json"], false)
        );
        assert_eq!(
            value.get("handoff").is_none(),
            value["status"]["converged"] == true,
            "{name}"
        );
        assert!(!json_out.1.contains("/synthetic/private/path"), "{name}");
        assert!(text.1.contains(r"fixture \| v1"), "{name}");
        match name {
            "current" => {
                assert_eq!(
                    value["gates"]["gates"],
                    json!([{"id": "G1", "status": "met"}])
                );
                assert_eq!(value["critical_paths"], json!(["nested/Agents.md"]));
                assert_eq!(value["follow_ups"][0]["severity"], "P2");
                assert!(
                    text.1
                        .contains("`` `@synthetic` [link](https://fixture.invalid) | 뒤 ``")
                );
            }
            "changes" => assert_eq!(
                value["handoff"]["resume"]["command"],
                "oah fix --task synthetic"
            ),
            "pending-budget" => assert_eq!(
                value["handoff"]["resume"]["command"],
                format!(
                    "oah review --task {TASK} --base {} --extra-round --extra-attempt --decision \"<what you decided>\"",
                    f.base
                )
            ),
            "multiple" => assert_eq!(value["rounds"].as_array().unwrap().len(), 2),
            "committed-ledger" => {
                assert_eq!(value["gates"]["state"], "ledgers");
                assert_eq!(
                    value["handoff"]["gates"]["ledgers"][0]["gates"][0]["id"],
                    "G1"
                );
            }
            "invalid-gate" => assert_eq!(value["gates"]["state"], "invalid"),
            _ => {}
        }
    }
    (json_out, text)
}

#[test]
fn summarizes_synthetic_receipts_without_writes() {
    for &name in CASES {
        let f = fixture(name);
        check(name, &f);
    }
}

#[test]
fn routes_only_summary_and_help_natively() {
    let f = Fixture::new();
    let before = snapshot(f.root.parent().unwrap());
    for override_python in [false, true] {
        for args in [
            &["review", "--help"][..],
            &["review", "summary", "--help"],
            &["help", "review"],
            &["help", "review", "summary"],
        ] {
            let (exit, stdout, stderr) = f.oah(args, override_python);
            assert_eq!(exit, 0, "{args:?}: {stderr}");
            assert!(
                stdout.contains("summary") && stdout.contains("--task"),
                "{stdout}"
            );
        }
        assert_eq!(f.oah(&["review", "summary"], override_python).0, 2);
        assert_eq!(f.oah(&args("unborn", true), override_python).0, 1);
    }
    let (exit, _, stderr) = f.oah(&["review", "--task", TASK], true);
    assert_eq!(exit, 69);
    assert!(stderr.starts_with("OAH_SOURCE_PYTHON_INVALID:"));
    assert_eq!(snapshot(f.root.parent().unwrap()), before);
}

#[test]
#[ignore = "requires the pinned release Git object and local CPython 3.12+"]
fn matches_pinned_release_review_summary() {
    let fixtures: Vec<_> = CASES.iter().map(|name| fixture(name)).collect();
    let before: Vec<_> = fixtures
        .iter()
        .map(|f| snapshot(f.root.parent().unwrap()))
        .collect();
    let cwd = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/review_summary_oracle.py");
    let python = std::env::var_os("OAH_REVIEW_SUMMARY_ORACLE_PYTHON")
        .expect("set the pinned replay Python executable");
    let mut oracle = isolated(python, &cwd)
        .args(["-I", "-B"])
        .arg(script)
        .arg(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let cases: Vec<_> = CASES
        .iter()
        .zip(&fixtures)
        .flat_map(|(name, f)| [true, false].map(|mode| json!([f.root, f.state, args(name, mode)])))
        .collect();
    oracle
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&cases).unwrap())
        .unwrap();
    let result = oracle.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let released: Vec<Output> = serde_json::from_slice(&result.stdout).unwrap();
    let mut exact = 0;
    let mut stricter = 0;
    let mut diagnostic = 0;
    let (pairs, _) = released.as_chunks::<2>();
    for ((&name, f), pair) in CASES.iter().zip(&fixtures).zip(pairs) {
        let (output, native_text) = check(name, f);
        let native: Value = serde_json::from_str(&output.1).unwrap();
        let baseline: Value =
            serde_json::from_str(&pair[0].1).unwrap_or_else(|_| panic!("{name}: {pair:?}"));
        assert_eq!((output.0, &output.2), (pair[0].0, &pair[0].2), "{name}");
        assert_eq!(
            (native_text.0, &native_text.2),
            (pair[1].0, &pair[1].2),
            "{name}"
        );
        if matches!(
            name,
            "no-publication" | "crossed-finish" | "uncommitted-intent" | "broken-history"
        ) {
            assert_eq!(baseline["status"]["converged"], true, "{name}: {baseline}");
            assert_eq!(native["status"]["converged"], false, "{name}: {native}");
            assert!(native.get("handoff").is_some(), "{name}");
            for field in [
                "task",
                "head",
                "intent",
                "rounds",
                "follow_ups",
                "critical_paths",
                "gates",
            ] {
                assert_eq!(native[field], baseline[field], "{name}: {field}");
            }
            println!("stricter {name}: {}", native["status"]["reason"]);
            stricter += 1;
        } else if name == "design-stale" {
            assert_eq!(baseline["status"]["converged"], false, "{baseline}");
            let baseline_reason = baseline["status"]["reason"].as_str().unwrap();
            let native_reason = native["status"]["reason"].as_str().unwrap();
            assert!(baseline_reason.contains("the task's design is invalid"));
            assert!(native_reason.contains("the task's design could not be verified as current"));
            let mut documented = baseline.clone();
            documented["status"]["reason"] = json!(native_reason);
            documented["markdown"] = json!(pair[1].1.replace(baseline_reason, native_reason));
            assert_eq!(native, documented, "{name}");
            assert_eq!(native_text.1, documented["markdown"], "{name}");
            println!(
                "design-stale status: native={} / released={}",
                native["status"]["reason"], baseline["status"]["reason"]
            );
            diagnostic += 1;
        } else {
            assert_eq!(native, baseline, "{name}");
            assert_eq!(native_text.1, pair[1].1, "{name}");
            exact += 1;
        }
    }
    assert_eq!(released.len(), cases.len());
    for (f, before) in fixtures.iter().zip(before) {
        assert_eq!(
            snapshot(f.root.parent().unwrap()),
            before,
            "oracle or native wrote fixture files"
        );
    }
    println!(
        "{exact} exact JSON/text projections, {stricter} stricter convergence refusals, and {diagnostic} diagnostic differences"
    );
}
