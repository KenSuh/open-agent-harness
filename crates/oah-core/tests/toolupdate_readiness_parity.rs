use oah_core::toolupdate::readiness;
use serde_json::json;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";

#[test]
#[ignore = "requires OAH_TOOLUPDATE_ORACLE_REPO and OAH_TOOLUPDATE_ORACLE_PYTHON"]
fn synthetic_readiness_matches_pinned_python() {
    let repo =
        std::env::var_os("OAH_TOOLUPDATE_ORACLE_REPO").expect("set OAH_TOOLUPDATE_ORACLE_REPO");
    let python =
        std::env::var_os("OAH_TOOLUPDATE_ORACLE_PYTHON").expect("set OAH_TOOLUPDATE_ORACLE_PYTHON");
    let scratch = tempfile::tempdir().unwrap();
    let archive = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["archive", "--format=tar", PIN, "src"])
        .output()
        .unwrap();
    assert!(
        archive.status.success(),
        "pinned source archive failed: {}",
        String::from_utf8_lossy(&archive.stderr)
    );
    tar::Archive::new(archive.stdout.as_slice())
        .unpack(scratch.path())
        .unwrap();
    let source = scratch.path().join("src");
    let base = scratch.path().join("cases");
    fs::create_dir(&base).unwrap();

    let clean = base.join("clean");
    fs::create_dir(&clean).unwrap();
    let active = base.join("active");
    lease(&active, "2999-01-01T00:00:00Z");
    let stale = base.join("stale");
    lease(&stale, "2000-01-01T00:00:00Z");
    let transaction = base.join("transaction");
    fs::create_dir(&transaction).unwrap();
    fs::write(transaction.join("transaction.json"), br#"{"version":1,"transaction_id":"pending-x","state":{},"event":{"transaction_id":"pending-x"}}"#).unwrap();
    let temporary = base.join("temporary");
    fs::create_dir_all(temporary.join("runs/task/.r20260101T010101Z-0123abcd.tmp")).unwrap();
    let running = run_case(&base, "running", br#"{"status":"running"}"#);
    let terminal = run_case(&base, "terminal", br#"{"status":"finished"}"#);
    let unreadable = run_case(&base, "unreadable", b"not json");
    #[cfg(unix)]
    let linked_result = {
        use std::os::unix::fs::symlink;
        let state = base.join("linked-result");
        let run = state.join("runs/task/r20260101T010101Z-0123abcd");
        fs::create_dir_all(&run).unwrap();
        fs::write(base.join("outside.json"), br#"{"status":"finished"}"#).unwrap();
        symlink(base.join("outside.json"), run.join("result.json")).unwrap();
        state
    };
    #[cfg(unix)]
    let linked_paths = {
        use std::os::unix::fs::symlink;
        let external = base.join("external");
        fs::create_dir_all(&external).unwrap();
        fs::write(external.join("intent.json"), b"{}").unwrap();

        let linked_runs = base.join("linked-runs");
        fs::create_dir(&linked_runs).unwrap();
        symlink(&external, linked_runs.join("runs")).unwrap();

        let linked_task = base.join("linked-task");
        fs::create_dir_all(linked_task.join("runs")).unwrap();
        symlink(&external, linked_task.join("runs/task")).unwrap();

        let linked_run = base.join("linked-run");
        fs::create_dir_all(linked_run.join("runs/task")).unwrap();
        symlink(
            &external,
            linked_run.join("runs/task/r20260101T010101Z-0123abcd"),
        )
        .unwrap();

        let linked_intent = base.join("linked-intent");
        fs::create_dir_all(linked_intent.join("runs/task")).unwrap();
        symlink(
            &external.join("intent.json"),
            linked_intent.join("runs/task/intent-binding.json"),
        )
        .unwrap();
        [linked_runs, linked_task, linked_run, linked_intent]
    };
    let invalid = base.join("invalid");
    fs::create_dir_all(invalid.join("runs/task/not-a-run")).unwrap();

    #[cfg(unix)]
    let cases = [
        clean,
        active,
        stale,
        transaction,
        temporary,
        running,
        terminal,
        unreadable,
        invalid,
        linked_result,
        linked_paths[0].clone(),
        linked_paths[1].clone(),
        linked_paths[2].clone(),
        linked_paths[3].clone(),
    ];
    #[cfg(not(unix))]
    let cases = [
        clean,
        active,
        stale,
        transaction,
        temporary,
        running,
        terminal,
        unreadable,
        invalid,
    ];
    let inputs: Vec<_> = cases.iter().map(|path| json!(path)).collect();
    let script = r#"
import ast, datetime, json, os, pathlib, sys
repo_src = pathlib.Path(sys.argv[1])
sys.path.insert(0, str(repo_src))
tree = ast.parse((repo_src / 'oah/toolupdate/run.py').read_text(encoding='utf-8'))
nodes = [n for n in tree.body if (isinstance(n, ast.FunctionDef) and n.name in {'readiness','_run_status'}) or (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == 'IN_FLIGHT' for t in n.targets))]
module = ast.Module(body=nodes, type_ignores=[])
import json as jsonmod, pathlib as pathlibmod
from oah.atomic import StateCorrupt, StorageError
from oah.journal import PendingTransaction
from oah.lease import Store
from oah.runs import RUN_ID_RE, TERMINAL, RunError, _contained_path, task_directory
ns = {'datetime':datetime,'json':jsonmod,'pathlib':pathlibmod,'os':os,'StateCorrupt':StateCorrupt,'StorageError':StorageError,'PendingTransaction':PendingTransaction,'Store':Store,'RUN_ID_RE':RUN_ID_RE,'TERMINAL':TERMINAL,'RunError':RunError,'_contained_path':_contained_path,'task_directory':task_directory}
exec(compile(module, '<pinned readiness>', 'exec'), ns)
print(json.dumps([ns['readiness'](pathlib.Path(p)) for p in json.load(sys.stdin)]))
"#;
    let mut child = Command::new(python)
        .args(["-I", "-S", "-X", "utf8", "-c", script])
        .arg(&source)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(serde_json::to_string(&inputs).unwrap().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "pinned oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let python_actual: Vec<Option<String>> = serde_json::from_slice(&output.stdout).unwrap();
    let rust_actual: Vec<_> = cases.iter().map(|path| readiness(path)).collect();
    let expected = [
        None,
        Some("task task-a holds a lease"),
        None,
        Some("the lease records cannot be read (OAH_STATE_PENDING)"),
        Some("a run of task task is being created"),
        Some("run r20260101T010101Z-0123abcd of task task is running"),
        None,
        Some("run r20260101T010101Z-0123abcd of task task is unreadable"),
        Some("task task holds an unrecognized run path"),
        #[cfg(unix)]
        Some("run r20260101T010101Z-0123abcd of task task is unreadable"),
        #[cfg(unix)]
        Some("the run records cannot be read (RunError)"),
        #[cfg(unix)]
        Some("the run records cannot be read (RunError)"),
        #[cfg(unix)]
        Some("the run records cannot be read (RunError)"),
        #[cfg(unix)]
        Some("the run records cannot be read (RunError)"),
    ]
    .map(|reason| reason.map(str::to_owned));
    assert_eq!(python_actual, expected);
    assert_eq!(rust_actual, expected);
}

fn lease(state: &Path, expires: &str) {
    fs::create_dir(state).unwrap();
    let text = format!(
        r#"{{"version":1,"leases":[{{"id":"x","task":"task-a","agent":"codex","note":"n","worktree":"/tmp","scope":["repo"],"created_at":"2026-01-01T00:00:00Z","expires_at":"{expires}"}}]}}"#
    );
    fs::write(state.join("leases.json"), text).unwrap();
}

fn run_case(base: &Path, name: &str, result: &[u8]) -> PathBuf {
    let state = base.join(name);
    let run = state.join("runs/task/r20260101T010101Z-0123abcd");
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("result.json"), result).unwrap();
    state
}
