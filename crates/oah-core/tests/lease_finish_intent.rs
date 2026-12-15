use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use oah_core::Coded;
use oah_core::intent;
use oah_core::lease_document::{check_finish_intent, project_lease_status, read_lease_document};
use oah_core::paths::canonical_folder;
use serde_json::{Value, json};

const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const SOURCE_TREE: &str = "0e531d129f81cfdb063115d017f23a641cbbd966";
const PACKET: &str = "<!-- OAH_INTENT:BEGIN -->
## Intent
Intent-ID: finish
Revision: 1
Status: accepted
### Problem
Check the return.
### Desired outcome
Record only the statuses.
### Success conditions
- AC7: first
- AC2: second
- AC10: third
### Constraints
### Non-goals
### Open questions
<!-- OAH_INTENT:END -->
";
const ACS: &str = "AC10: deferred — PRIVATE\nAC2: unmet -- PRIVATE\nAC7: met — PRIVATE";
const READ_ERROR: &str = "OAH_INTENT_RETURN_INVALID";
const SOURCE_ERROR: &str = "OAH_INTENT_NOT_CURRENT";

#[derive(Clone, Copy, Default)]
enum Change {
    #[default]
    None,
    Rewrite,
    Replace,
    Remove,
    ReplaceSame,
}

impl Change {
    fn plan(self, packet: &Path) -> (Value, Option<String>) {
        let changed = || PACKET.replace("Revision: 1", "Revision: 2");
        let (action, content) = match self {
            Self::None => ("none", Some(PACKET.into())),
            Self::Rewrite => ("rewrite", Some(changed())),
            Self::Replace => ("replace", Some(changed())),
            Self::Remove => ("remove", None),
            Self::ReplaceSame => ("replace", Some(PACKET.into())),
        };
        (
            json!({"action": action, "packet": packet, "content": content}),
            content,
        )
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    packet: PathBuf,
    returned: PathBuf,
    record: Value,
    line: String,
    total: usize,
    python: Option<std::ffi::OsString>,
}

impl Fixture {
    fn new(compare: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical_folder(temp.path()).unwrap();
        let recorded = root.join("recorded checkout");
        let caller = root.join("caller checkout");
        fs::create_dir(&recorded).unwrap();
        fs::create_dir(&caller).unwrap();
        let parsed = intent::parse(PACKET).unwrap();
        let lease = json!({
            "id": "fixture", "task": "finish", "agent": "tester", "scope": ["repo"], "note": "",
            "worktree": recorded, "created_at": "2025-01-01T00:00:00Z",
            "expires_at": "2025-01-02T00:00:00Z",
            "intent": {
                "source": "packet.md", "id": parsed.id, "revision": 1, "digest": parsed.digest,
                "acs": parsed.acs().collect::<Vec<_>>(),
            },
        });
        fs::write(caller.join("packet.md"), "caller shadow packet").unwrap();
        let fixture = Self {
            _temp: temp,
            root,
            packet: recorded.join("packet.md"),
            returned: caller.join("worker's return.md"),
            record: lease,
            line: parsed.line(),
            total: 0,
            python: compare.then(|| {
                std::env::var_os("OAH_FINISH_INTENT_PYTHON").unwrap_or_else(|| "python3.14".into())
            }),
        };
        if compare {
            let git = |args: &[&str]| {
                let output = Command::new("git")
                    .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
                    .args(args)
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{output:?}");
                output.stdout
            };
            let tree = git(&["rev-parse", &format!("{PIN}:src/oah")]);
            assert_eq!(std::str::from_utf8(&tree).unwrap().trim(), SOURCE_TREE);
            let archive = git(&["archive", "--format=tar", PIN, "src/oah"]);
            fixture.reference("extract", &archive);
        }
        fixture
    }

    fn reference(&self, mode: &str, input: &[u8]) -> Value {
        let mut child = Command::new(self.python.as_ref().unwrap())
            .current_dir(self.returned.parent().unwrap())
            .env("HOME", &self.root)
            .env("USERPROFILE", &self.root)
            .env_remove("OAH_WORKER")
            .args([
                "-B",
                "-I",
                "-S",
                "-X",
                "utf8",
                "-c",
                include_str!("lease_finish_intent_oracle.py"),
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

    fn observe(
        &mut self,
        label: &str,
        record: &Value,
        return_file: Option<&str>,
        stdin: &[u8],
        source: Option<&str>,
        change: Change,
    ) -> Value {
        self.total += 1;
        let setup = || {
            if let Some(source) = source {
                fs::write(&self.packet, source).unwrap();
            } else if self.packet.exists() {
                fs::remove_file(&self.packet).unwrap();
            }
        };
        let lease = serde_json::to_vec(&json!({"version": 1, "leases": [record]})).unwrap();
        let document = read_lease_document(Some(&lease)).unwrap();
        let entries = project_lease_status(&document, b"2025-01-01T12:00:00Z").unwrap();
        setup();
        let (change_plan, changed_content) = change.plan(&self.packet);
        let (action, mut reads) = (change_plan["action"].as_str().unwrap(), 0);
        let before_return = fs::read(&self.returned).ok();
        let audit = |reads| {
            let expected = if reads == 0 || action == "none" {
                source
            } else {
                changed_content.as_deref()
            };
            assert_eq!(
                fs::read_to_string(&self.packet).ok().as_deref(),
                expected,
                "{label}"
            );
            assert_eq!(fs::read(&self.returned).ok(), before_return, "{label}");
            assert_eq!(
                fs::read_to_string(self.returned.with_file_name("packet.md")).unwrap(),
                "caller shadow packet",
                "{label}"
            );
            assert_eq!(
                fs::read_dir(self.packet.parent().unwrap()).unwrap().count(),
                usize::from(expected.is_some())
            );
            assert_eq!(
                fs::read_dir(self.returned.parent().unwrap())
                    .unwrap()
                    .count(),
                1 + usize::from(before_return.is_some())
            );
        };
        let result = check_finish_intent(&entries[0], return_file, || {
            reads += 1;
            match action {
                "rewrite" => fs::write(&self.packet, changed_content.as_ref().unwrap())?,
                "replace" => {
                    let replacement = self.packet.with_extension("replacement");
                    fs::write(&replacement, changed_content.as_ref().unwrap())?;
                    fs::rename(replacement, &self.packet)?;
                }
                "remove" => fs::remove_file(&self.packet)?,
                _ => {}
            }
            Ok(stdin.to_vec())
        });
        audit(reads);
        let observed = match result {
            Ok(report) => {
                json!({"report": serde_json::to_string(&report).unwrap(), "reads": reads})
            }
            Err(error) => json!({"code": error.code(), "message": error.message(), "reads": reads}),
        };
        if self.python.is_some() {
            setup();
            let mut request = serde_json::to_vec(&json!({
                "lease": record, "return_file": return_file, "change": change_plan,
            }))
            .unwrap();
            request.push(b'\n');
            request.extend_from_slice(stdin);
            let expected = self.reference("observe", &request);
            assert_eq!(observed, expected, "{label}");
            audit(expected["reads"].as_u64().unwrap());
        }
        observed
    }
}

fn assert_refused(result: Value, code: &str, reads: usize, ordered_fragments: &[&str]) {
    assert_eq!(result["code"], code, "{result}");
    assert_eq!(result["reads"], reads, "{result}");
    let message = result["message"].as_str().unwrap();
    let mut rest = message;
    for fragment in ordered_fragments {
        rest = rest
            .split_once(fragment)
            .unwrap_or_else(|| panic!("{fragment:?} absent or out of order in {message:?}"))
            .1;
    }
}

fn cases(compare: bool) {
    let mut fixture = Fixture::new(compare);
    let record = fixture.record.clone();
    let line = fixture.line.clone();
    let valid = format!("{ACS}\n{line}\n");
    let report =
        format!(r#"{{"line":"{line}","acs":{{"AC7":"met","AC2":"unmet","AC10":"deferred"}}}}"#);
    let source = Some(PACKET);

    for binding in [json!(null), record["intent"].clone()] {
        let mut lease = record.clone();
        if binding.is_null() {
            lease["intent"] = binding;
        } else {
            lease.as_object_mut().unwrap().remove("intent");
        }
        assert_eq!(
            fixture.observe(
                "unbound ignores stdin",
                &lease,
                Some("-"),
                b"\xff",
                None,
                Change::Remove
            ),
            json!({"report": "null", "reads": 0})
        );
    }
    assert_refused(
        fixture.observe("missing flag", &record, None, b"", source, Change::None),
        READ_ERROR,
        0,
        &[
            &line,
            "pass your return with --return FILE (or --return - for stdin)",
        ],
    );
    let draft = PACKET.replace("Status: accepted", "Status: draft");
    assert_refused(
        fixture.observe(
            "stale before missing flag",
            &record,
            None,
            b"",
            Some(&draft),
            Change::None,
        ),
        SOURCE_ERROR,
        0,
        &[
            "the bound intent is stale: packet.md: status is not accepted; digest differs",
            "oah start --task finish --agent tester --packet packet.md",
        ],
    );
    assert_refused(
        fixture.observe(
            "missing before stdin",
            &record,
            Some("-"),
            b"\xff",
            None,
            Change::Rewrite,
        ),
        SOURCE_ERROR,
        0,
        &["the bound intent is missing: the bound source packet.md does not exist"],
    );
    for (label, change, detail) in [
        (
            "rewrite during read",
            Change::Rewrite,
            "revision is 2, bound 1; digest differs",
        ),
        (
            "replace during read",
            Change::Replace,
            "revision is 2, bound 1; digest differs",
        ),
        (
            "remove during read",
            Change::Remove,
            "the bound source packet.md does not exist",
        ),
    ] {
        assert_refused(
            fixture.observe(
                label,
                &record,
                Some("-"),
                b"malformed return",
                source,
                change,
            ),
            SOURCE_ERROR,
            1,
            &[detail],
        );
    }

    for (label, input, expected) in [
        (
            "missing INTENT",
            ACS.into(),
            vec!["the INTENT line is missing"],
        ),
        (
            "duplicate INTENT",
            format!("{valid}{line}"),
            vec!["there is more than one INTENT line"],
        ),
        (
            "wrong digest",
            format!("{ACS}\nINTENT finish@r1 sha256:{}", "a".repeat(64)),
            vec!["does not match the bound intent"],
        ),
        (
            "wrong revision",
            valid.replace("@r1", "@r2"),
            vec!["INTENT finish@r2", "does not match the bound intent"],
        ),
        (
            "huge revision",
            valid.replace("@r1", &format!("@r{}", "9".repeat(4301))),
            vec!["INTENT revision is too large", "the INTENT line is missing"],
        ),
        (
            "nonmatching whitespace",
            valid.replace("finish@r1", "fin\x1cish@r1"),
            vec![
                "malformed INTENT line",
                "fin\\x1cish@r1",
                "the INTENT line is missing",
            ],
        ),
        (
            "compound errors",
            format!(
                "AC2\x1c: met — a\rINTENT?\r\nAC02: met — a\nAC7: met — a\nAC7: unmet — b\nAC99: met — c\nAC98: met — d\nAC99: unmet — e\nAC10: met — \x1ff\nAC100: met —"
            ),
            vec![
                "line 2: malformed INTENT line",
                "the INTENT line is missing",
                "line 1: malformed AC line",
                "line 3: malformed AC line",
                "line 9: malformed AC line",
                "line 10: malformed AC line",
                "there is more than one AC7 line",
                "the AC2 line is missing",
                "the AC10 line is missing",
                "AC99 is not a success condition",
                "AC98 is not a success condition",
            ],
        ),
    ] {
        assert_refused(
            fixture.observe(
                label,
                &record,
                Some("-"),
                input.as_bytes(),
                source,
                Change::None,
            ),
            READ_ERROR,
            1,
            &expected,
        );
    }

    let mixed = format!(
        "\u{feff}\u{a0}AC10: deferred — PRIVATE\r\n\tAC2: unmet -- PRIVATE\rAC7: met — PRIVATE\n  {line}\t\n"
    );
    for (label, input, change) in [
        ("stdin", valid.as_str(), Change::None),
        (
            "stdin BOM and newline normalization",
            mixed.as_str(),
            Change::None,
        ),
        (
            "same binding on replacement",
            valid.as_str(),
            Change::ReplaceSame,
        ),
    ] {
        assert_eq!(
            fixture.observe(label, &record, Some("-"), input.as_bytes(), source, change),
            json!({"report": report, "reads": 1})
        );
    }
    for (input, expected) in [
        (&b"\xff"[..], "byte 0xff in position 0: invalid start byte"),
        (
            b"\xef\xbb\xbfA\xe2\x82!",
            "bytes in position 1-2: invalid continuation byte",
        ),
        (b"\xef\xbb", "bytes in position 0-1: unexpected end of data"),
        (
            b"\xed\xa0\x80",
            "byte 0xed in position 0: invalid continuation byte",
        ),
        (b"\xe2", "byte 0xe2 in position 0: unexpected end of data"),
    ] {
        assert_refused(
            fixture.observe(
                "decode before source recheck",
                &record,
                Some("-"),
                input,
                source,
                Change::Rewrite,
            ),
            READ_ERROR,
            1,
            &[
                "cannot read the return -: 'utf-8' codec can't decode",
                expected,
            ],
        );
    }
    let file = fixture.returned.to_str().unwrap().to_owned();
    assert_refused(
        fixture.observe(
            "missing return file",
            &record,
            Some(&file),
            b"",
            source,
            Change::None,
        ),
        READ_ERROR,
        0,
        &["[Errno 2] No such file or directory:"],
    );
    let directory = fixture
        .returned
        .parent()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let directory_error = if cfg!(windows) {
        "[Errno 13] Permission denied:"
    } else {
        "[Errno 21] Is a directory:"
    };
    assert_refused(
        fixture.observe(
            "directory return file",
            &record,
            Some(&directory),
            b"",
            source,
            Change::None,
        ),
        READ_ERROR,
        0,
        &[directory_error],
    );
    fs::write(&file, b"\xff").unwrap();
    assert_refused(
        fixture.observe(
            "invalid return file bytes",
            &record,
            Some(&file),
            b"",
            source,
            Change::None,
        ),
        READ_ERROR,
        0,
        &["byte 0xff in position 0: invalid start byte"],
    );
    fs::write(&file, mixed.as_bytes()).unwrap();
    assert_eq!(
        fixture.observe(
            "file and recorded worktree",
            &record,
            Some(&file),
            b"\xff",
            source,
            Change::None
        ),
        json!({"report": report, "reads": 0})
    );
    println!(
        "finish intent cases={} pinned_v1_7_14={compare}",
        fixture.total
    );
}

#[test]
fn portable_finish_intent() {
    cases(false);
}

#[test]
#[ignore = "requires pinned Git objects and the CPython 3.14 diagnostic profile"]
fn compare_pinned_finish_intent() {
    cases(true);
}
