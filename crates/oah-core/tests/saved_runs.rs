use oah_core::saved_runs::{TerminalStatus, WaitReport, WaitState, find_run};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

const RUN: &str = "r20260102T030405Z-0123abcd";
const BAD_ID: &str = "bad ' ID\n";
const TASK: &str = "synthetic-task";

fn folder(root: &Path, case: &str, task: &str) -> PathBuf {
    let folder = root.join(case).join("runs").join(task).join(RUN);
    fs::create_dir_all(&folder).unwrap();
    folder
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Directory,
    Link(PathBuf),
    File(Vec<u8>, SystemTime),
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Entry> {
    fn visit(path: &Path, tree: &mut BTreeMap<PathBuf, Entry>) {
        let metadata = path.symlink_metadata().unwrap();
        let entry = if metadata.is_symlink() {
            Entry::Link(fs::read_link(path).unwrap())
        } else if metadata.is_dir() {
            for child in fs::read_dir(path).unwrap() {
                visit(&child.unwrap().path(), tree);
            }
            Entry::Directory
        } else {
            Entry::File(fs::read(path).unwrap(), metadata.modified().unwrap())
        };
        tree.insert(path.into(), entry);
    }
    let mut tree = BTreeMap::new();
    visit(root, &mut tree);
    tree
}

struct Case {
    name: &'static str,
    run_id: &'static str,
    expired: bool,
    state: Option<WaitState>,
    exit: u8,
    json_only: bool,
}

impl Case {
    fn new(name: &'static str, exit: u8, state: Option<WaitState>) -> Self {
        Self {
            name,
            run_id: RUN,
            expired: false,
            state,
            exit,
            json_only: false,
        }
    }
}

fn fixtures(root: &Path) -> Vec<Case> {
    use TerminalStatus::*;
    use WaitState::*;

    let missing = folder(root, "missing-record", TASK);
    fs::write(missing.join("launch.json"), br#"{"status":"finished"}"#).unwrap();
    fs::create_dir(folder(root, "record-directory", TASK).join("result.json")).unwrap();
    fs::write(
        folder(root, "duplicate", "a").join("result.json"),
        b"malformed",
    )
    .unwrap();
    fs::write(folder(root, "duplicate", "z").join("result.json"), b"{}").unwrap();
    fs::create_dir_all(root.join("runs-file")).unwrap();
    fs::write(root.join("runs-file/runs"), b"file").unwrap();
    let valid = folder(root, "invalid-task-after-match", "first");
    fs::write(valid.join("result.json"), b"{}").unwrap();
    folder(root, "invalid-task-after-match", "z bad");
    let valid = folder(root, "files-ignored", TASK);
    fs::write(valid.join("result.json"), b"{}").unwrap();
    fs::write(
        valid
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("! loose file"),
        b"ignored",
    )
    .unwrap();

    let mut cases = vec![
        Case::new("empty", 1, None),
        Case::new("runs-file", 1, None),
        Case::new("duplicate", 1, None),
        Case {
            expired: true,
            ..Case::new("duplicate", 1, None)
        },
        Case {
            run_id: BAD_ID,
            expired: true,
            ..Case::new("empty", 1, None)
        },
        Case::new("invalid-task-after-match", 1, None),
        Case::new("missing-record", 1, None),
        Case {
            expired: true,
            ..Case::new("missing-record", 75, None)
        },
        Case::new("record-directory", 1, None),
        Case::new("files-ignored", 75, Some(ActiveProcess)),
    ];

    let mut add = |name, raw: &[u8], state, exit, json_only| {
        fs::write(folder(root, name, TASK).join("result.json"), raw).unwrap();
        cases.push(Case {
            json_only,
            ..Case::new(name, exit, state)
        });
    };
    add("finished", r#"{"stage":"initial","z":{"뒤":"🧪\u007F","a":[true,false,null,99999999999999999999,0.00001,-0,-0.0]},"run_id":"saved identity","engine":"codex","status":"fini\u0073hed","tier":"한글","error":[]}"#.as_bytes(), Some(Terminal(Finished)), 0, false);
    add("failed", r#"{"status":"failed","model_judge":{"z":"has ' quote","a":[null,true,1e16]},"error":{"message":"잘못됨\n다시","end":false}}"#.as_bytes(), Some(Terminal(Failed)), 1, false);
    add(
        "timed-out",
        br#"{"status":"timed_out","error":"timed out","launcher":{"name":"orca"}}"#,
        Some(Terminal(TimedOut)),
        1,
        false,
    );
    add(
        "refused",
        br#"{"status":"refused","error":false}"#,
        Some(Terminal(Refused)),
        1,
        false,
    );
    add(
        "lost",
        br#"{"status":"lost","error":0.0}"#,
        Some(Terminal(Lost)),
        1,
        false,
    );
    add("queued-orca", b"{\r\n\"status\":\"queued\",\"launcher\":{\"name\":\"orc\\u0061\",\"orca_version\":\"fixture\"},\"error\":\"quiet while active\"\r\n}", Some(ActiveOrca), 75, false);
    add(
        "running",
        br#"{"status":"running","launcher":{"name":"process"},"error":"quiet while active"}"#,
        Some(ActiveProcess),
        75,
        false,
    );
    add(
        "incomplete",
        br#"{"launcher":null,"status":{},"header_check":true}"#,
        Some(ActiveProcess),
        75,
        false,
    );
    add(
        "native-terminal",
        br#"{"status":"finished","launcher":{"name":"native"},"run_id":"saved identity"}"#,
        Some(NativeOffer),
        1,
        false,
    );
    add(
        "native-incomplete",
        br#"{"launcher":{"name":"native"}}"#,
        Some(NativeOffer),
        1,
        false,
    );
    add(
        "native-looking-scalar",
        br#"{"launcher":"native"}"#,
        Some(ActiveProcess),
        75,
        false,
    );
    add(
        "surrogates",
        br#"{"\ud800":"\udfff","pair":"\ud83e\uddea"}"#,
        Some(ActiveProcess),
        75,
        true,
    );
    for (name, raw) in [
        ("malformed", b"{broken".as_slice()),
        ("raw-control", b"{\"x\":\"raw\ncontrol\"}"),
        ("utf8", b"{\"x\":\"\xff\"}"),
        ("bom", b"\xef\xbb\xbf{}"),
        ("array", b"[1,2]"),
        ("null", b"null"),
        (
            "nested-duplicate",
            br#"{"launcher":{"name":"native"},"extra":[{"a":1,"\u0061":2}]}"#,
        ),
        ("nonfinite-constant", br#"{"n":NaN}"#),
        ("nonfinite-float", br#"{"n":1e999}"#),
        ("integer-limit", br#"{"n":-999999999999999999999}"#),
    ] {
        add(name, raw, None, 1, false);
    }
    for (name, arrays, state, exit) in [
        ("depth-at-limit", 30, Some(ActiveProcess), 75),
        ("depth-over-limit", 31, None, 1),
    ] {
        let raw = format!("{{\"n\":{}0{}}}", "[".repeat(arrays), "]".repeat(arrays));
        add(name, raw.as_bytes(), state, exit, false);
    }
    let large = format!(
        "{{\"status\":\"finished\",\"extra\":\"{}\"}}",
        "a".repeat((2 << 20) + 1)
    );
    add(
        "large-result",
        large.as_bytes(),
        Some(Terminal(Finished)),
        0,
        true,
    );
    cases.push(Case {
        expired: true,
        ..Case::new("finished", 75, None)
    });

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        fs::write(root.join("state-file"), b"file").unwrap();
        cases.push(Case::new("state-file", 69, None));
        let path = folder(root, "linked-result", TASK);
        fs::write(path.join("ordinary.json"), b"{}").unwrap();
        symlink("ordinary.json", path.join("result.json")).unwrap();
        cases.push(Case::new("linked-result", 1, None));
        let path = folder(root, "linked-candidate", TASK);
        fs::remove_dir(&path).unwrap();
        fs::create_dir(path.with_file_name("ordinary")).unwrap();
        symlink("ordinary", path).unwrap();
        cases.push(Case::new("linked-candidate", 1, None));
    }
    cases
}

fn oracle(sandbox: &Path, requests: &[Value]) -> Vec<Value> {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo = crate_dir.parent().unwrap().parent().unwrap();
    let mut child = Command::new(if cfg!(windows) { "python" } else { "python3" });
    child.env_clear();
    for name in ["PATH", "SystemRoot", "WINDIR", "PATHEXT"] {
        if let Some(value) = std::env::var_os(name) {
            child.env(name, value);
        }
    }
    let mut child = child
        .args(["-I", "-B"])
        .arg(crate_dir.join("tests/saved_runs_oracle.py"))
        .arg(repo)
        .current_dir(sandbox)
        .env("HOME", sandbox)
        .env("USERPROFILE", sandbox)
        .env("TMPDIR", sandbox)
        .env("TEMP", sandbox)
        .env("TMP", sandbox)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start pinned Python oracle");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(requests).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn saved_runs_match_pinned_v1_7_14() {
    let sandbox = tempfile::tempdir().unwrap();
    let state = sandbox.path().join("fixtures");
    let cases = fixtures(&state);
    let before = snapshot(&state);
    let mut scenarios = Vec::new();
    for case in &cases {
        for as_json in [false, true] {
            if as_json || !case.json_only {
                scenarios.push((case, as_json));
            }
        }
    }
    let requests = scenarios
        .iter()
        .map(|(case, as_json)| json!([case.name, case.run_id, case.expired, as_json]))
        .collect::<Vec<_>>();
    let expected = oracle(sandbox.path(), &requests);
    assert_eq!(
        snapshot(&state),
        before,
        "pinned reader changed the fixture tree"
    );
    let comparisons = scenarios.len();
    assert_eq!(comparisons, expected.len());
    for ((case, as_json), expect) in scenarios.into_iter().zip(expected) {
        let deadline = if case.expired {
            Instant::now()
        } else {
            Instant::now() + Duration::from_secs(30)
        };
        let actual = match find_run(&state.join(case.name), case.run_id).and_then(|run| {
            assert_eq!(run.id(), case.run_id);
            assert_eq!(run.task(), TASK);
            assert_eq!(run.path().file_name().unwrap(), RUN);
            run.read(Some(deadline))
        }) {
            Ok(record) => {
                assert_eq!(Some(record.state()), case.state, "{}", case.name);
                record.report(as_json)
            }
            Err(error) => {
                assert_eq!(case.state, None, "{}: {error}", case.name);
                error.report()
            }
        };
        let WaitReport {
            exit_code,
            stdout,
            stderr,
        } = actual;
        assert_eq!(exit_code, case.exit, "{}", case.name);
        assert_eq!(
            exit_code,
            expect["exit_code"].as_u64().unwrap() as u8,
            "{}",
            case.name
        );
        assert_eq!(
            stdout,
            expect["stdout"].as_str().unwrap(),
            "{} (JSON={as_json})",
            case.name
        );
        assert_eq!(
            stderr,
            expect["stderr"].as_str().unwrap(),
            "{} (JSON={as_json})",
            case.name
        );
    }
    assert_eq!(
        snapshot(&state),
        before,
        "Rust reader changed the fixture tree"
    );
    println!(
        "{} fixtures and {comparisons} exact report comparisons",
        cases.len()
    );
}
