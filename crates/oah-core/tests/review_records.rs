use oah_core::Coded;
use oah_core::fsx::Fingerprint;
use oah_core::review_records::{Records, load};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

const TASK: &str = "synthetic-review";
const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER_BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const AFTER: &str = "cccccccccccccccccccccccccccccccccccccccc";
const AT: &str = "2026-01-02T03:04:05.012345Z";
const RUN: &str = "r20260102T030405Z-0123abcd";

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", Fingerprint::of(bytes).to_hex())
}

fn receipt(round: u32, series_round: u32, base: &str) -> Value {
    json!({"kind": "receipt", "task": TASK, "schema": 1, "round": round, "series_round": series_round,
        "base": base, "head": HEAD, "verdict": "request_changes", "outcome": "changes-requested",
        "findings": [{"finding_id": "F1", "class_id": "C1", "severity": "P2"}],
        "classes": [{"class_id": "C1", "rule": "합성 규칙", "mechanism": "fixture"}], "summary": "合成 🧪"})
}

fn start(id: &str, source: &Value) -> Value {
    json!({"kind": "attempt-start", "task": digest(TASK.as_bytes()), "schema": 1, "attempt_id": id,
        "source_receipt": source["name"], "source_receipt_digest": source["digest"], "finding_ids": ["F1"],
        "class_ids": ["C1"], "before_head": HEAD, "engine": "human", "manual": true, "started_at": AT})
}

fn outcome(id: &str, outcome: &str, after: Option<&str>) -> Value {
    json!({"kind": "attempt-outcome", "task": TASK, "schema": 1, "attempt_id": id, "outcome": outcome,
        "after_head": after, "evidence": "합성 완료", "finished_at": AT})
}

fn head(id: &str) -> Value {
    json!({"kind": "attempt-head", "task": TASK, "schema": 1, "attempt_id": id, "after_head": AFTER,
        "evidence": "합성 확인", "bound_at": AT, "run_id": RUN, "engine": "codex"})
}

fn log_start() -> Value {
    json!({"event": "start", "at": AT, "base": BASE, "head": HEAD, "round": 1, "series_round": 1,
        "attempt": 1, "run_id": RUN, "decision_for": null, "extra_attempt": false})
}

fn log_finish() -> Value {
    json!({"event": "finish", "task": TASK, "at": AT, "base": BASE, "round": 1, "series_round": 1,
        "counted": true, "code": "ok", "receipt": "R1.json", "outcome": "changes-requested"})
}

fn write_jsonl(path: &Path, lines: &[Value]) {
    let mut data = Vec::new();
    for line in lines {
        serde_json::to_writer(&mut data, line).unwrap();
        data.push(b'\n');
    }
    fs::write(path, data).unwrap();
}

struct Fixture {
    folder: PathBuf,
    lines: Vec<Value>,
}

impl Fixture {
    fn record(&mut self, name: &str, record: Value) -> Value {
        let bytes = format!("{}\n", serde_json::to_string_pretty(&record).unwrap());
        self.raw(name, &record["kind"], bytes.as_bytes())
    }

    fn raw(&mut self, name: &str, kind: &Value, bytes: &[u8]) -> Value {
        let path = self.folder.join(name);
        fs::write(path, bytes).unwrap();
        let line = json!({"kind": kind, "name": name, "digest": digest(bytes), "recorded_at": AT});
        self.lines.push(line.clone());
        line
    }

    fn index(&self) {
        write_jsonl(&self.folder.join("index.jsonl"), &self.lines);
    }

    fn log(&self, events: &[Value]) {
        write_jsonl(&self.folder.join("rounds.jsonl"), events);
    }
}

fn with_history(mut record: Value, lines: &[Value]) -> Value {
    let history: Vec<_> = lines
        .iter()
        .map(|item| json!({"kind": item["kind"], "name": item["name"], "digest": item["digest"]}))
        .collect();
    record["history_digest"] = json!(digest(&serde_json::to_vec(&history).unwrap()));
    record["history"] = json!(history);
    record
}

struct Case {
    name: &'static str,
    task: &'static str,
    entries: Vec<&'static str>,
    log_count: usize,
    problem: Option<&'static str>,
    stricter: bool,
}

fn case(name: &'static str, entries: &[&'static str], problem: Option<&'static str>) -> Case {
    Case {
        name,
        task: TASK,
        entries: entries.to_vec(),
        log_count: 0,
        problem,
        stricter: false,
    }
}

fn fixtures(root: &Path) -> Vec<Case> {
    let mut cases = vec![
        case("missing-state", &[], None),
        Case {
            task: "../outside",
            ..case("invalid-task", &[], None)
        },
    ];
    let mut add = |case: Case, build: &dyn Fn(&mut Fixture)| {
        let folder = root.join(case.name).join("reviews").join(TASK);
        fs::create_dir_all(&folder).unwrap();
        build(&mut Fixture {
            folder,
            lines: Vec::new(),
        });
        cases.push(case);
    };
    add(case("empty-folder", &[], None), &|_| {});
    add(case("empty-index", &[], None), &|f| f.index());
    add(
        Case {
            log_count: 2,
            ..case("valid-utf8-crlf", &["R1.json"], None)
        },
        &|f| {
            let bytes = serde_json::to_string_pretty(&with_history(receipt(1, 1, BASE), &[]))
                .unwrap()
                .replace('\n', "\r\n")
                + "\r\n";
            f.raw("R1.json", &json!("receipt"), bytes.as_bytes());
            f.lines[0]["round"] = json!(1);
            f.index();
            f.log(&[log_start(), log_finish()]);
        },
    );
    add(
        Case {
            log_count: 3,
            ..case(
                "multiple-series-and-attempts",
                &[
                    "R1.json",
                    "A1-start.json",
                    "A1-outcome.json",
                    "R2.json",
                    "A1-head.json",
                    "A2-start.json",
                    "A2-outcome.json",
                    "R3.json",
                ],
                None,
            )
        },
        &|f| {
            let first = f.record("R1.json", with_history(receipt(1, 1, BASE), &[]));
            f.record("A1-start.json", start("A1", &first));
            f.record("A1-outcome.json", outcome("A1", "applied", None));
            let second = f.record("R2.json", with_history(receipt(2, 1, OTHER_BASE), &[]));
            f.record("A1-head.json", head("A1"));
            f.record("A2-start.json", start("A2", &second));
            f.record("A2-outcome.json", outcome("A2", "no-change", None));
            let history = [0, 1, 2, 4].map(|index| f.lines[index].clone());
            f.record("R3.json", with_history(receipt(3, 2, BASE), &history));
            f.index();
            f.log(&[
            json!({"event": "limit", "task": TASK, "max_rounds": 6}),
            json!({"event": "reservation", "task": TASK, "stage": "review", "run_id": RUN, "max_rounds": null}),
            json!({"event": "dispatch", "task": TASK, "stage": "correction", "run_id": RUN, "max_rounds": 6}),
        ]);
        },
    );
    for name in [
        "R01.json",
        "R0.json",
        "R1000000000.json",
        "A1-append.json",
        "../R1.json",
    ] {
        let label = match name {
            "R01.json" => "leading-zero",
            "R0.json" => "zero-id",
            "R1000000000.json" => "overlong-id",
            "A1-append.json" => "bad-kind-suffix",
            _ => "invalid-record-path",
        };
        add(case(label, &[], Some("not a review record name")), &|f| {
            f.lines
                .push(json!({"kind": "receipt", "name": name, "digest": digest(b"")}));
            f.index();
        });
    }
    for (label, key, bad) in [
        ("wrong-task", "task", json!("other-task")),
        ("wrong-schema", "schema", json!(true)),
        ("wrong-round", "round", json!(1.0)),
        ("short-sha", "head", json!("bbbb")),
        (
            "bad-findings",
            "findings",
            json!([{"finding_id": "F", "class_id": "C", "severity": "P7"}]),
        ),
        ("bad-verdict", "verdict", json!("maybe")),
        ("bad-series-round", "series_round", json!(0)),
    ] {
        add(case(label, &[], Some("not a valid receipt record")), &|f| {
            let mut record = receipt(1, 1, BASE);
            record[key] = bad.clone();
            f.record("R1.json", record);
            f.index();
        });
    }
    add(
        case("duplicate", &["R1.json"], Some("more than once")),
        &|f| {
            let first = f.record("R1.json", receipt(1, 1, BASE));
            f.lines.push(first);
            f.index();
        },
    );
    add(case("missing-record", &[], Some("file is missing")), &|f| {
        f.record("R1.json", receipt(1, 1, BASE));
        fs::remove_file(f.folder.join("R1.json")).unwrap();
        f.index();
    });
    add(
        case("gap", &["R1.json", "R3.json"], Some("in order")),
        &|f| {
            f.record("R1.json", receipt(1, 1, BASE));
            f.record("R3.json", receipt(3, 2, BASE));
            f.index();
        },
    );
    add(
        case("reordered-index", &["R2.json", "R1.json"], Some("in order")),
        &|f| {
            f.record("R2.json", receipt(2, 2, BASE));
            f.record("R1.json", receipt(1, 1, BASE));
            f.index();
        },
    );
    add(case("unindexed-record", &[], Some("not listed")), &|f| {
        f.record("R1.json", receipt(1, 1, BASE));
    });
    add(
        case("changed-record-digest", &[], Some("no longer matches")),
        &|f| {
            f.record("R1.json", receipt(1, 1, BASE));
            f.index();
            fs::write(f.folder.join("R1.json"), b"{}\n").unwrap();
        },
    );
    add(
        case("bad-index-digest", &[], Some("not a review record line")),
        &|f| {
            f.record("R1.json", receipt(1, 1, BASE));
            f.lines[0]["digest"] = json!("sha256:bogus");
            f.index();
        },
    );
    add(
        case("changed-index-summary", &[], Some("disagrees")),
        &|f| {
            f.record("R1.json", receipt(1, 1, BASE));
            f.lines[0]["outcome"] = json!("converged");
            f.index();
        },
    );
    for (label, bytes) in [
        ("torn-record", b"{\"task\":".as_slice()),
        ("invalid-utf8", b"\xff\n"),
    ] {
        add(case(label, &[], Some("not UTF-8 JSON")), &|f| {
            f.raw("R1.json", &json!("receipt"), bytes);
            f.index();
        });
    }
    for (label, bytes) in [
        ("torn-index", b"{".as_slice()),
        ("malformed-index", b"[]\n"),
    ] {
        add(case(label, &[], Some("cannot be read")), &|f| {
            f.record("R1.json", receipt(1, 1, BASE));
            let mut index = format!("{}\n", f.lines[0]).into_bytes();
            index.extend(bytes);
            fs::write(f.folder.join("index.jsonl"), index).unwrap();
        });
    }
    add(
        case(
            "incomplete-attempt",
            &["R1.json", "A1-start.json"],
            Some("unfinished"),
        ),
        &|f| {
            let first = f.record("R1.json", receipt(1, 1, BASE));
            f.record("A1-start.json", start("A1", &first));
            f.index();
        },
    );
    for (label, problem) in [
        ("wrong-source-digest", "source receipt"),
        ("wrong-finding", "finding_ids"),
        ("wrong-class", "class_ids"),
        ("unbound-attempt", "no bound commit"),
        ("unchanged-applied", "new commit"),
        ("head-before-outcome", "before its outcome"),
    ] {
        let entries: &[_] = if label == "head-before-outcome" {
            &[
                "R1.json",
                "A1-start.json",
                "A1-head.json",
                "A1-outcome.json",
            ]
        } else {
            &["R1.json", "A1-start.json", "A1-outcome.json"]
        };
        add(case(label, entries, Some(problem)), &|f| {
            let first = f.record("R1.json", receipt(1, 1, BASE));
            let mut begin = start("A1", &first);
            match label {
                "wrong-source-digest" => {
                    begin["source_receipt_digest"] = json!(digest(b"wrong source"))
                }
                "wrong-class" => begin["class_ids"] = json!(["C2"]),
                "wrong-finding" => begin["finding_ids"] = json!(["F2"]),
                _ => {}
            }
            f.record("A1-start.json", begin);
            if label == "head-before-outcome" {
                f.record("A1-head.json", head("A1"));
            }
            let after = match label {
                "unbound-attempt" | "head-before-outcome" => None,
                "unchanged-applied" => Some(HEAD),
                _ => Some(AFTER),
            };
            f.record("A1-outcome.json", outcome("A1", "applied", after));
            f.index();
        });
    }
    add(
        Case {
            stricter: true,
            ..case(
                "source-after-attempt",
                &["A1-start.json", "A1-outcome.json", "R1.json"],
                Some("earlier indexed receipt"),
            )
        },
        &|f| {
            let first = f.record("R1.json", receipt(1, 1, BASE));
            f.record("A1-start.json", start("A1", &first));
            f.record("A1-outcome.json", outcome("A1", "applied", Some(AFTER)));
            f.lines.rotate_left(1);
            f.index();
        },
    );
    for (label, problem) in [
        ("changed-saved-history", "ordered same-base index prefix"),
        ("malformed-saved-history", "well formed"),
        ("changed-history-digest", "saved history digest"),
    ] {
        add(
            Case {
                stricter: true,
                ..case(label, &["R1.json", "R2.json"], Some(problem))
            },
            &|f| {
                let first = f.record("R1.json", receipt(1, 1, BASE));
                let mut second = with_history(receipt(2, 2, BASE), &[first]);
                match label {
                    "malformed-saved-history" => second["history"] = json!({}),
                    "changed-saved-history" => {
                        second["history"][0]["name"] = json!("R9.json");
                        second["history_digest"] =
                            json!(digest(&serde_json::to_vec(&second["history"]).unwrap()));
                    }
                    _ => second["history_digest"] = json!(digest(b"[]")),
                }
                f.record("R2.json", second);
                f.index();
            },
        );
    }
    for label in [
        "empty-round-log",
        "torn-round-log",
        "malformed-round-log",
        "foreign-round-log",
    ] {
        add(
            case(label, &["R1.json"], Some("OAH_REVIEW_STATE_INVALID")),
            &|f| {
                f.record("R1.json", receipt(1, 1, BASE));
                f.index();
                match label {
                    "empty-round-log" => f.log(&[]),
                    "torn-round-log" => {
                        fs::write(f.folder.join("rounds.jsonl"), log_start().to_string()).unwrap()
                    }
                    "malformed-round-log" => {
                        let mut event = log_finish();
                        event.as_object_mut().unwrap().remove("receipt");
                        f.log(&[log_start(), event]);
                    }
                    _ => f.log(&[json!({"event": "limit", "task": "other-task", "max_rounds": 3})]),
                }
            },
        );
    }
    for (label, problem, count) in [
        ("counted-receipt-missing", "missing or invalid receipt", 0),
        (
            "counted-receipt-mismatch",
            "disagrees with R1.json on head",
            1,
        ),
    ] {
        let entries: &[_] = if count == 0 { &[] } else { &["R1.json"] };
        add(
            Case {
                log_count: 1,
                stricter: true,
                ..case(label, entries, Some(problem))
            },
            &|f| {
                if count == 1 {
                    f.record("R1.json", receipt(1, 1, BASE));
                    f.index();
                }
                let mut event = log_finish();
                event["head"] = json!(AFTER);
                f.log(&[event]);
            },
        );
    }
    cases
}

type Snapshot = BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)>;

fn snapshot(root: &Path) -> Snapshot {
    fn walk(root: &Path, dir: &Path, entries: &mut Snapshot) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let metadata = path.symlink_metadata().unwrap();
            let data = if metadata.is_dir() {
                walk(root, &path, entries);
                None
            } else {
                Some(fs::read(&path).unwrap())
            };
            entries.insert(
                path.strip_prefix(root).unwrap().into(),
                (metadata.modified().unwrap(), data),
            );
        }
    }
    let mut entries = BTreeMap::new();
    walk(root, root, &mut entries);
    entries
}

fn projection(records: &Records) -> Value {
    json!({"task": records.task(), "entries": records.entries(),
        "receipts": records.receipts().map(|entry| &entry.name).collect::<Vec<_>>(),
        "round_log": records.round_log(), "has_problems": !records.problems().is_empty(),
        "history_digest": records.history_digest(BASE)})
}

fn observe(root: &Path, case: &Case) -> Value {
    let result = load(&root.join(case.name), case.task);
    if case.task != TASK {
        let code = result.unwrap_err().code();
        assert_eq!(code, "OAH_TASK_INVALID");
        return json!({"code": code});
    }
    let result = result.unwrap();
    assert_eq!(
        result
            .entries()
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        case.entries,
        "{}",
        case.name
    );
    assert_eq!(result.round_log().len(), case.log_count, "{}", case.name);
    match case.problem {
        None => {
            assert!(
                result.problems().is_empty(),
                "{}: {:?}",
                case.name,
                result.problems()
            );
            assert!(result.history_digest(BASE).is_some(), "{}", case.name);
            assert_eq!(result.history_digest("invalid-base"), None);
            if result.entries().is_empty() {
                assert_eq!(result.history_digest(BASE), Some(digest(b"[]")));
            }
        }
        Some(expected) => {
            assert!(
                result
                    .problems()
                    .iter()
                    .any(|problem| problem.contains(expected)),
                "{}: {:?}",
                case.name,
                result.problems()
            );
            assert_eq!(result.history_digest(BASE), None, "{}", case.name);
            assert_eq!(result.history_digest(OTHER_BASE), None, "{}", case.name);
        }
    }
    projection(&result)
}

#[test]
fn reads_synthetic_records_without_mutation() {
    let root = tempfile::tempdir().unwrap();
    let cases = fixtures(root.path());
    let before = snapshot(root.path());
    for case in &cases {
        observe(root.path(), case);
    }
    assert_eq!(snapshot(root.path()), before);
}

#[test]
#[ignore = "requires the locally available pinned Git object and CPython 3.12+"]
fn matches_pinned_release_fixture_projection() {
    let root = tempfile::tempdir().unwrap();
    let cases = fixtures(root.path());
    let before = snapshot(root.path());
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/review_records_oracle.py");
    let python = std::env::var_os("OAH_REVIEW_RECORDS_ORACLE_PYTHON")
        .expect("set the pinned replay Python executable");
    let mut child = Command::new(python)
        .args(["-I", "-B"])
        .arg(script)
        .arg(repo)
        .current_dir(root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"base": BASE, "cases": cases.iter().map(|case| (case.name, case.task)).collect::<Vec<_>>()});
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&request).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reference: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        snapshot(root.path()),
        before,
        "the reference mutated the fixtures"
    );
    let mut differences = 0;
    for case in &cases {
        let native = observe(root.path(), case);
        let mut expected = reference[case.name].clone();
        if case.stricter {
            assert_eq!(expected["has_problems"], false, "{}", case.name);
            assert!(expected["history_digest"].is_string(), "{}", case.name);
            expected["has_problems"] = json!(true);
            expected["history_digest"] = Value::Null;
            differences += 1;
        }
        assert_eq!(native, expected, "{}", case.name);
    }
    assert_eq!(
        snapshot(root.path()),
        before,
        "the Rust reader mutated the fixtures"
    );
    println!(
        "{} exact projections and {differences} stricter history refusals",
        cases.len() - differences
    );
}

#[cfg(any(unix, windows))]
#[test]
fn refuses_linked_task_folders() {
    let state = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let reviews = state.path().join("reviews");
    fs::create_dir(&reviews).unwrap();
    let task = reviews.join(TASK);
    #[cfg(unix)]
    std::os::unix::fs::symlink(elsewhere.path(), &task).unwrap();
    #[cfg(windows)]
    junction::create(elsewhere.path(), &task).unwrap();
    assert_eq!(
        load(state.path(), TASK).unwrap_err().code(),
        "OAH_RUN_PATH_UNSAFE"
    );
}

#[cfg(unix)]
#[test]
fn refuses_linked_record_even_when_target_bytes_match() {
    let state = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let folder = state.path().join("reviews").join(TASK);
    fs::create_dir_all(&folder).unwrap();
    let mut fixture = Fixture {
        folder,
        lines: Vec::new(),
    };
    fixture.record("R1.json", receipt(1, 1, BASE));
    fixture.index();
    let record_path = fixture.folder.join("R1.json");
    let outside = elsewhere.path().join("R1.json");
    fs::rename(&record_path, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &record_path).unwrap();
    let records = load(state.path(), TASK).unwrap();
    assert!(records.entries().is_empty());
    assert!(records.problems()[0].contains("R1.json cannot be read"));
    assert_eq!(records.history_digest(BASE), None);
}
