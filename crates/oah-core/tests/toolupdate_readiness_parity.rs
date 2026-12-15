use oah_core::toolupdate::readiness;
use serde_json::json;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";

#[test]
#[ignore = "requires OAH_TOOLUPDATE_ORACLE pointing to a checkout containing the pinned source"]
fn synthetic_readiness_matches_pinned_python() {
    let repo = std::env::var_os("OAH_TOOLUPDATE_ORACLE").expect("set OAH_TOOLUPDATE_ORACLE");
    let base = std::env::temp_dir().join(format!("oah-toolupdate-parity-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let mut cases = Vec::new();
    let clean = base.join("clean");
    fs::create_dir_all(&clean).unwrap();
    cases.push(clean);
    let active = base.join("active");
    let lease = active.join("leases.json");
    fs::create_dir_all(&active).unwrap();
    fs::write(&lease, br#"{"version":1,"leases":[{"id":"x","task":"task-a","agent":"codex","note":"n","worktree":"/tmp","scope":["repo"],"created_at":"2026-01-01T00:00:00Z","expires_at":"2999-01-01T00:00:00Z"}]}"#).unwrap();
    cases.push(active);
    let stale = base.join("stale");
    fs::create_dir_all(&stale).unwrap();
    fs::write(stale.join("leases.json"), br#"{"version":1,"leases":[{"id":"x","task":"task-a","agent":"codex","note":"n","worktree":"/tmp","scope":["repo"],"created_at":"2026-01-01T00:00:00Z","expires_at":"2000-01-01T00:00:00Z"}]}"#).unwrap();
    cases.push(stale);
    let transaction = base.join("transaction");
    fs::create_dir_all(&transaction).unwrap();
    fs::write(transaction.join("transaction.json"), br#"{}"#).unwrap();
    cases.push(transaction);
    let pending = base.join("pending");
    fs::create_dir_all(&pending).unwrap();
    fs::create_dir_all(pending.join("runs/task/.r20260101T010101Z-0123abcd.tmp")).unwrap();
    cases.push(pending);
    let terminal = base.join("terminal");
    let run = terminal.join("runs/task/r20260101T010101Z-0123abcd");
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("result.json"), br#"{"status":"finished"}"#).unwrap();
    cases.push(terminal);
    let unreadable = base.join("unreadable");
    let run = unreadable.join("runs/task/r20260101T010101Z-0123abcd");
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("result.json"), b"not json").unwrap();
    cases.push(unreadable);
    let inputs: Vec<_> = cases.iter().map(|path| json!(path)).collect();
    let script = r#"
import ast, json, pathlib, subprocess, sys
repo, pin = sys.argv[1:]
source = subprocess.check_output(['git','-C',repo,'show',pin+':src/oah/toolupdate/run.py'], text=True)
tree = ast.parse(source)
nodes = [n for n in tree.body if (isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name in {'readiness','_run_status'}) or (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == 'IN_FLIGHT' for t in n.targets))]
module = ast.Module(body=nodes, type_ignores=[])
import datetime, json as jsonmod, pathlib as pathlibmod, re, os
from oah.atomic import StateCorrupt, StorageError
from oah.journal import PendingTransaction
from oah.lease import Store
from oah.runs import RUN_ID_RE, TERMINAL, RunError, _contained_path, task_directory
ns = {'datetime':datetime,'json':jsonmod,'pathlib':pathlibmod,'os':os,'StateCorrupt':StateCorrupt,'StorageError':StorageError,'PendingTransaction':PendingTransaction,'Store':Store,'RUN_ID_RE':RUN_ID_RE,'TERMINAL':TERMINAL,'RunError':RunError,'_contained_path':_contained_path,'task_directory':task_directory}
exec(compile(module, '<pinned readiness>', 'exec'), ns)
print(json.dumps([ns['readiness'](pathlib.Path(p)) for p in json.load(sys.stdin)]))
"#;
    let mut child = Command::new("python3")
        .args(["-c", script])
        .arg(&repo)
        .arg(PIN)
        .env("PYTHONPATH", PathBuf::from(&repo).join("src"))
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
    let expected: Vec<Option<String>> = serde_json::from_slice(&output.stdout).unwrap();
    let actual: Vec<_> = cases.iter().map(|path| readiness(path)).collect();
    assert_eq!(actual, expected);
    fs::remove_dir_all(base).unwrap();
}
