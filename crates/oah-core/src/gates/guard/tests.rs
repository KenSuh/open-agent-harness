use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Cursor;
use std::process::{Command, Stdio};

use super::*;
use crate::gates::binding::record;
use crate::gates::check::Check;
use crate::gates::ledger::definition_digest;
use crate::paths::{canonical_folder, locate_project};

const TASK: &str = "trial";
const MANUAL: &str = "- [x] G1: wording reviewed\n  EVIDENCE: review 42\n";
const UNMET: &str = "- [x] G1: missing evidence\n  EVIDENCE: pending\n";
const ABANDONED: &str = "- [ ] G2: owner review\nABANDON: G2 waiting for the owner\n";
const INVALID: &str = "- [ ] no gate id\n";
const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const SOURCE_TREE: &str = "0e531d129f81cfdb063115d017f23a641cbbd966";

struct Fixture {
    _temp: tempfile::TempDir,
    sandbox: PathBuf,
    env: Env,
    project: Project,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::Builder::new()
            .prefix("finish guard ")
            .tempdir()
            .unwrap();
        let sandbox = canonical_folder(temp.path()).unwrap();
        let root = sandbox.join("work tree");
        let home = sandbox.join("home");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&home).unwrap();
        let mut env = Env::new(&root).unwrap();
        for key in ["PATH", "SYSTEMROOT", "WINDIR", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        for key in ["HOME", "USERPROFILE", "OAH_HOME"] {
            env.set(key, &home);
        }
        env.set("OAH_UNLAZY_DIR", sandbox.join("absent unlazy"));
        env.set("OAH_STATE_DIR", sandbox.join("state"));
        env.set("GIT_CONFIG_NOSYSTEM", "1");
        env.set("GIT_CONFIG_GLOBAL", sandbox.join("absent git config"));
        env.set("GIT_AUTHOR_NAME", "Gate Fixture");
        env.set("GIT_AUTHOR_EMAIL", "fixture@example.test");
        env.set("GIT_COMMITTER_NAME", "Gate Fixture");
        env.set("GIT_COMMITTER_EMAIL", "fixture@example.test");
        git(&env, &["init", "-q"]);
        let project = locate_project(&env, &root).unwrap();
        Self {
            _temp: temp,
            sandbox,
            env,
            project,
        }
    }

    fn write(&self, path: impl AsRef<Path>, text: impl AsRef<[u8]>) {
        let path = self.project.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn ledger(&self) -> PathBuf {
        default_ledger(&self.project.root, TASK)
    }

    fn summary(&self) -> PathBuf {
        summary::path(&self.project.root, TASK)
    }

    fn evaluate(&self, declared: &[String], allow: bool) -> Result<GuardReport, ToolError> {
        let before = inventory(&self.sandbox);
        let result = evaluate(&self.env, &self.project, TASK, declared, allow);
        assert_unchanged(before, &self.sandbox);
        result
    }

    fn observe(&self, declared: &[String], allow: bool, verify: bool) -> Value {
        let before = inventory(&self.sandbox);
        let result = self.evaluate(declared, allow).and_then(|report| {
            let mut event = report.event();
            if let Some(text) = report.summary_text {
                if verify {
                    verify_summary(&self.project.root, TASK, &text)?;
                }
                let digest = regex::Regex::new(r"inputs=[a-f0-9]{64}\b").unwrap();
                event["summary"] = json!(digest.replace_all(&text, "inputs=<digest>"));
            }
            Ok(event)
        });
        assert_unchanged(before, &self.sandbox);
        result.unwrap_or_else(|error| json!({"error": error.code}))
    }

    fn bind(
        &self,
        declared: &[String],
        env_names: &[&str],
        unlazy: &super::super::tools::Unlazy,
    ) -> Value {
        let root = &self.project.root;
        let paths = resolve_ledgers(root, TASK, declared).unwrap();
        let excludes = paths
            .iter()
            .map(|path| ledger_key(root, path).unwrap())
            .collect();
        let manifest = inputs::collect(root, &self.env, &excludes, env_names, unlazy).unwrap();
        let mut document = json!({"version": 1, "ledgers": {}});
        for path in paths {
            let key = ledger_key(root, &path).unwrap();
            let ledger = parse_text(&fs::read_to_string(&path).unwrap());
            document["ledgers"][key] = Value::Object(
                ledger
                    .gates
                    .iter()
                    .filter(|gate| !ledger.abandoned.contains_key(&gate.id))
                    .map(|gate| {
                        let kind = if gate.runnable() { "run" } else { "attest" };
                        let digest = manifest.digest_for(gate.inputs.as_deref());
                        (gate.id.clone(), record(kind, gate, &digest))
                    })
                    .collect(),
            );
        }
        self.write_bindings(&document);
        document
    }

    fn write_bindings(&self, value: &Value) {
        self.write(
            state_dir(&self.project).join("gates/trial/bindings.json"),
            serde_json::to_vec(value).unwrap(),
        );
    }
}

fn command(env: &Env, program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_clear().envs(env.vars()).current_dir(env.cwd());
    command
}

fn checked(command: &mut Command) -> Vec<u8> {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {output:?}");
    output.stdout
}

fn git(env: &Env, args: &[&str]) {
    checked(command(env, "git").args(args));
}

fn inventory(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn visit(root: &Path, files: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for entry in fs::read_dir(root).unwrap().map(Result::unwrap) {
            let path = entry.path();
            let file_type = entry.file_type().unwrap();
            assert!(file_type.is_dir() || file_type.is_file(), "{path:?}");
            files.insert(
                path.clone(),
                file_type.is_file().then(|| fs::read(&path).unwrap()),
            );
            if file_type.is_dir() {
                visit(&path, files);
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, &mut files);
    files
}

fn assert_unchanged(before: BTreeMap<PathBuf, Option<Vec<u8>>>, root: &Path) {
    let after = inventory(root);
    let changed = before
        .keys()
        .chain(after.keys())
        .find(|path| before.get(*path) != after.get(*path));
    assert!(changed.is_none(), "fixture changed: {changed:?}");
}

struct Oracle {
    python: OsString,
    source: PathBuf,
    state: PathBuf,
}

impl Oracle {
    fn new(fixture: &Fixture, python: OsString) -> Self {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut source_git = command(&fixture.env, "git");
        source_git
            .current_dir(repo)
            .args(["-c", "core.autocrlf=false", "-c", "core.eol=lf"]);
        let tree = format!("{PIN}:src/oah");
        assert_eq!(
            String::from_utf8(checked(source_git.args(["rev-parse", &tree])))
                .unwrap()
                .trim(),
            SOURCE_TREE
        );
        let archive = checked(
            command(&fixture.env, "git")
                .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
                .args([
                    "-c",
                    "core.autocrlf=false",
                    "-c",
                    "core.eol=lf",
                    "archive",
                    PIN,
                    "src/oah",
                ]),
        );
        let source = fixture.sandbox.join("pinned python");
        fs::create_dir(&source).unwrap();
        let mut extract = command(&fixture.env, &python)
            .args(["-B", "-c", "import sys,tarfile; tarfile.open(fileobj=sys.stdin.buffer,mode='r|').extractall(sys.argv[1],filter='data')"])
            .arg(&source).stdin(Stdio::piped()).spawn().unwrap();
        std::io::copy(
            &mut Cursor::new(archive),
            &mut extract.stdin.take().unwrap(),
        )
        .unwrap();
        assert!(extract.wait().unwrap().success());
        let state = fixture.sandbox.join("source state");
        fs::create_dir(&state).unwrap();
        Self {
            python,
            source,
            state,
        }
    }

    fn observe(&self, fixture: &Fixture, action: &str, declared: &[String], allow: bool) -> Value {
        let before = inventory(&fixture.sandbox);
        let output = checked(
            command(&fixture.env, &self.python)
                .env("PYTHONPATH", self.source.join("src"))
                .env("OAH_STATE_DIR", &self.state)
                .args(["-B", "-c", include_str!("oracle.py")])
                .arg(&self.state)
                .arg(action)
                .arg(json!([declared, allow]).to_string()),
        );
        if action != "bind" {
            assert_unchanged(before, &fixture.sandbox);
        }
        serde_json::from_slice(&output).unwrap()
    }
}

#[test]
fn structural_and_discovery_follow_finish_order() {
    let mut f = Fixture::new();
    f.env.set("OAH_NODE", "not JSON");
    f.write(
        f.sandbox.join("unpinned/scripts/gate-check.mjs"),
        "throw new Error('test');",
    );
    f.env.set("OAH_UNLAZY_DIR", f.sandbox.join("unpinned"));
    assert_eq!(
        f.evaluate(&[], false).unwrap().event(),
        json!({"outcome": "none", "verified": false, "handoff": [], "ledgers": 0})
    );
    f.write(".oah/config.toml", "[gates]\ncommit_ledgers = \"yes\"\n");
    let declared = ["absent.md".to_string(), "also absent.md".to_string()];
    assert_eq!(
        f.evaluate(&declared, true).unwrap_err().code,
        "OAH_CONFIG_INVALID"
    );
    f.write(".oah/config.toml", "[gates]\n");
    let missing = f.evaluate(&declared, true).unwrap_err();
    assert_eq!(missing.code, "OAH_GATES_MISSING");
    assert!(missing.to_string().contains("absent.md, also absent.md"));
    f.write(f.ledger(), MANUAL);
    assert_eq!(
        f.evaluate(&[], true).unwrap_err().code,
        "OAH_UNLAZY_UNPINNED"
    );
    f.env.set("OAH_UNLAZY_DIR", f.sandbox.join("absent unlazy"));
    assert_eq!(
        f.evaluate(&[], false).unwrap_err().code,
        "OAH_GATES_UNVERIFIED"
    );
    assert_eq!(f.evaluate(&[], true).unwrap().outcome, Outcome::Structural);
    let declared = ["z.md".into(), "a.md".into()];
    f.write(f.ledger(), INVALID);
    f.write("z.md", ABANDONED);
    f.write("a.md", MANUAL);
    let report = f.evaluate(&declared, true).unwrap();
    assert_eq!(report.handoff, ["z.md:G2"]);
    assert_eq!(report.ledger_count, 2);
    assert!(report.summary_text.is_none());
    f.write("a.md", UNMET);
    let unmet = f.evaluate(&declared, true).unwrap_err();
    assert_eq!(unmet.code, "OAH_GATES_UNMET");
    assert!(unmet.to_string().contains("a.md:G1"));
    f.write("z.md", INVALID);
    assert_eq!(
        f.evaluate(&declared, true).unwrap_err().code,
        "OAH_GATES_INVALID"
    );
    assert_eq!(
        f.evaluate(&["../a.md".into()], true).unwrap_err().code,
        "OAH_GATES_PATH_INVALID"
    );
}

#[test]
fn summary_requires_current_utf8_and_accepts_crlf() {
    let f = Fixture::new();
    let verify = || {
        let before = inventory(&f.sandbox);
        let result = verify_summary(&f.project.root, TASK, "first\nsecond\n");
        assert_unchanged(before, &f.sandbox);
        result
    };
    assert_eq!(verify().unwrap_err().code, "OAH_GATES_SUMMARY_MISSING");
    for text in [&b"bad\n"[..], &b"\xff"[..]] {
        f.write(f.summary(), text);
        assert_eq!(verify().unwrap_err().code, "OAH_GATES_SUMMARY_STALE");
    }
    f.write(f.summary(), "first\r\nsecond\r\n");
    verify().unwrap();
    #[cfg(unix)]
    {
        let copy = f.sandbox.join("summary copy");
        fs::rename(f.summary(), &copy).unwrap();
        std::os::unix::fs::symlink(copy, f.summary()).unwrap();
        assert_eq!(
            verify_summary(&f.project.root, TASK, "first\nsecond\n")
                .unwrap_err()
                .code,
            "OAH_GATES_SUMMARY_STALE"
        );
    }
}

#[test]
fn pinned_finish_oracle_and_native_bindings() {
    let (Some(python), Some(unlazy)) = (
        std::env::var_os("OAH_FINISH_GUARD_PYTHON"),
        std::env::var_os("OAH_FINISH_GUARD_UNLAZY"),
    ) else {
        eprintln!(
            "set OAH_FINISH_GUARD_PYTHON and OAH_FINISH_GUARD_UNLAZY to replay the pinned oracle"
        );
        return;
    };
    let mut f = Fixture::new();
    let oracle = Oracle::new(&f, python);
    let compare = |f: &Fixture, name, declared: &[String], allow, action, expected: &str| {
        let from_source = oracle.observe(f, action, declared, allow);
        let from_native = f.observe(declared, allow, action == "verify");
        let result = from_native.get("error").unwrap_or(&from_native["outcome"]);
        assert_eq!(result, expected, "{name}: {from_native}");
        assert_eq!(from_source, from_native, "{name}");
        assert!(!f.project.root.join("executed-check").exists());
        println!("finish guard oracle: {name}");
    };
    compare(&f, "no ledger", &[], false, "verify", "none");
    f.write(f.ledger(), MANUAL);
    compare(
        &f,
        "structural needs opt-in",
        &[],
        false,
        "verify",
        "OAH_GATES_UNVERIFIED",
    );
    compare(&f, "structural opt-in", &[], true, "verify", "structural");
    f.write(f.ledger(), UNMET);
    compare(
        &f,
        "structural unmet",
        &[],
        true,
        "verify",
        "OAH_GATES_UNMET",
    );
    f.env.set("OAH_UNLAZY_DIR", unlazy);
    let GateTools::Available(unlazy) = GateTools::find(&f.project.root, &f.env).unwrap() else {
        panic!("pinned unlazy and Node are required for the oracle");
    };
    compare(&f, "verified unmet", &[], true, "verify", "OAH_GATES_UNMET");
    f.write(f.ledger(), INVALID);
    compare(&f, "invalid", &[], false, "verify", "OAH_GATES_INVALID");
    f.write(f.ledger(), MANUAL);
    compare(
        &f,
        "missing binding",
        &[],
        true,
        "verify",
        "OAH_GATES_STALE",
    );
    assert!(
        f.evaluate(&[], true)
            .unwrap_err()
            .to_string()
            .contains("G1 (missing)")
    );
    let spec = "[gates]\ninput_env = [\"FINISH_TEST_INPUT\"]\n";
    f.write(".oah/config.toml", spec);
    f.env.set("FINISH_TEST_INPUT", "first");
    let command = "node -e \"require('node:fs').writeFileSync('executed-check','yes')\"";
    let digest = definition_digest(Some(command), Some("yes"), None).unwrap();
    f.write(f.ledger(), format!(
        "- [x] G1: sentinel\n  CHECK: {command}\n  EXPECT: yes\n  EVIDENCE: automatic-evidence=v1; definition-sha256={digest}; exit=0; EXPECT=matched; output-sha256={}; output-bytes=3; shell=sh\n",
        "a".repeat(64)
    ));
    let env_names = ["FINISH_TEST_INPUT"];
    let native_bindings = f.bind(&[], &env_names, &unlazy);
    oracle.observe(&f, "bind", &[], false);
    compare(&f, "verified met", &[], false, "evaluate", "met");
    compare(
        &f,
        "missing summary",
        &[],
        false,
        "verify",
        "OAH_GATES_SUMMARY_MISSING",
    );
    let native_summary = f.evaluate(&[], false).unwrap().summary_text.unwrap();
    let source_summary = oracle.observe(&f, "evaluate", &[], false)["summary"]
        .as_str()
        .unwrap()
        .to_owned();
    f.write(f.summary(), "stale\n");
    git(&f.env, &["add", ".oah/tasks/trial/GATES.summary.md"]);
    git(&f.env, &["commit", "-qm", "record fixture summary"]);
    compare(
        &f,
        "stale committed summary",
        &[],
        false,
        "verify",
        "OAH_GATES_SUMMARY_STALE",
    );
    Check {
        env: &f.env,
        project: &f.project,
        task: TASK,
        unlazy: &unlazy,
        env_names: &env_names,
    }
    .write_summary()
    .unwrap();
    assert_eq!(fs::read_to_string(f.summary()).unwrap(), native_summary);
    git(&f.env, &["add", ".oah/tasks/trial/GATES.summary.md"]);
    git(
        &f.env,
        &["commit", "-qm", "update recorded fixture summary"],
    );
    let source_binding = oracle.state.join("gates/trial/bindings.json");
    let source: Value = serde_json::from_slice(&fs::read(source_binding).unwrap()).unwrap();
    let key = ".oah/tasks/trial/GATES.md";
    let source_digest = source["ledgers"][key]["G1"]["inputs"].as_str().unwrap();
    f.write_bindings(&source);
    assert_eq!(f.evaluate(&[], false).unwrap_err().code, "OAH_GATES_STALE");
    f.write_bindings(&native_bindings);
    let native_crlf = native_summary.replace('\n', "\r\n");
    f.write(f.summary(), native_crlf);
    verify_summary(&f.project.root, TASK, &native_summary).unwrap();
    f.write(
        f.summary(),
        source_summary
            .replace("<digest>", source_digest)
            .replace('\n', "\r\n"),
    );
    assert_eq!(oracle.observe(&f, "verify", &[], false)["outcome"], "met");
    f.env.set("FINISH_TEST_INPUT", "second");
    compare(
        &f,
        "configured environment makes evidence stale",
        &[],
        true,
        "verify",
        "OAH_GATES_STALE",
    );
    assert!(
        f.evaluate(&[], true)
            .unwrap_err()
            .to_string()
            .contains("G1 (stale)")
    );
    f.env.set("FINISH_TEST_INPUT", "first");

    let declared = ["z.md".into(), "a.md".into()];
    compare(
        &f,
        "missing declarations with default present",
        &declared,
        false,
        "verify",
        "OAH_GATES_MISSING",
    );
    f.write("z.md", ABANDONED);
    f.write("a.md", MANUAL);
    f.bind(&declared, &env_names, &unlazy);
    oracle.observe(&f, "bind", &declared, false);
    compare(
        &f,
        "ordered multi-ledger handoff",
        &declared,
        false,
        "evaluate",
        "handoff",
    );
    let report = f.evaluate(&declared, false).unwrap();
    assert_eq!(report.handoff, ["z.md:G2"]);
    assert_eq!(report.ledger_count, 2);
    let text = report.summary_text.unwrap();
    assert!(text.find("G2 abandoned").unwrap() < text.find("G1 met").unwrap());
    f.write("a.md", UNMET);
    compare(
        &f,
        "multi-ledger unmet beats handoff",
        &declared,
        true,
        "evaluate",
        "OAH_GATES_UNMET",
    );
    f.write("a.md", MANUAL);
    f.write(".oah/config.toml", format!("{spec}commit_ledgers = true\n"));
    let bindings = f.bind(&declared, &env_names, &unlazy);
    oracle.observe(&f, "bind", &declared, false);
    compare(
        &f,
        "commit-ledgers skips summary",
        &declared,
        false,
        "verify",
        "handoff",
    );
    let mut foreign = bindings;
    foreign["ledgers"]["a.md"]["G1"]["design"] = json!("sha256:foreign-design-evidence");
    f.write_bindings(&foreign);
    assert_eq!(
        f.evaluate(&declared, true).unwrap_err().code,
        "OAH_GATES_STALE"
    );
    foreign["ledgers"]["a.md"]["G1"]
        .as_object_mut()
        .unwrap()
        .remove("design");
    f.write_bindings(&foreign);
    f.write(
        state_dir(&f.project).join("leases.json"),
        json!({"version": 1, "leases": [{
            "task": TASK, "agent": "codex", "id": "fixture", "generation": 1,
            "worktree": f.project.root, "branch": "main", "scope": ["repo"], "gates": declared,
            "note": "", "created_at": "2026-01-01T00:00:00Z", "expires_at": "2999-01-01T00:00:00Z",
            "design": [{"invalid": "the open lease has malformed Design authority"}]
        }]})
        .to_string(),
    );
    assert_eq!(
        f.evaluate(&declared, true).unwrap_err().code,
        "OAH_GATES_STALE"
    );
    assert!(!f.project.root.join("executed-check").exists());
}
