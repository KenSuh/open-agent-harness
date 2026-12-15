use super::*;

#[test]
fn refuses_excluded_size_before_open_or_decode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("packet.md");
    fs::write(&path, vec![b'a'; MAX_BYTES as usize - 1]).unwrap();
    assert_eq!(read_source(&path).unwrap().len() as u64, MAX_BYTES - 1);
    for size in [MAX_BYTES, MAX_BYTES + 1] {
        fs::write(&path, vec![0xff; size as usize]).unwrap();
        let error = read_source_with(&path, |_| panic!("excluded packet was opened")).unwrap_err();
        assert_eq!(error.code, INVALID);
        assert_eq!(
            error.message,
            format!(
                "{} is {size} bytes; a packet must be under {MAX_BYTES} bytes (1 MiB)",
                path.display()
            )
        );
    }
}

#[test]
fn preserves_utf8_and_newlines_after_one_leading_bom() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("packet.md");
    let text = "\u{feff}α\r\n🐈\r\u{feff}\n";
    fs::write(&path, format!("\u{feff}{text}")).unwrap();
    assert_eq!(read_source(&path).unwrap(), text);
    fs::write(&path, b"\xef\xbb\xbf\xed\xa0\x80").unwrap();
    let error = read_source(&path).unwrap_err();
    assert_eq!(error.code, INVALID);
    assert!(
        error
            .message
            .ends_with("is not UTF-8 text; save it as UTF-8")
    );
}

#[test]
fn distinguishes_an_absent_entry_from_a_disappearing_entry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("packet.md");
    assert_eq!(read_source(&path).unwrap_err().code, MISSING);
    fs::write(&path, b"packet").unwrap();
    assert_eq!(read_source(&path.join("child")).unwrap_err().code, MISSING);
    let error = read_source_with(&path, |path| {
        fs::remove_file(path).unwrap();
        open_regular_file(path)
    })
    .unwrap_err();
    assert_eq!(error.code, INVALID);
    assert!(
        error
            .message
            .ends_with("changed while it was read; run the command again")
    );
}

#[test]
fn refuses_size_or_mtime_changes_on_the_open_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("packet.md");
    for replacement in [b"same length".as_slice(), b"shorter"] {
        fs::write(&path, b"old content").unwrap();
        let error = read_source_with(&path, |path| {
            let opened = open_regular_file(path)?;
            fs::write(path, replacement).unwrap();
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(42))
                .unwrap();
            Ok(opened)
        })
        .unwrap_err();
        assert_eq!(error.code, INVALID);
        assert!(
            error
                .message
                .ends_with("changed while it was read; run the command again")
        );
    }
}

#[cfg(unix)]
#[test]
fn refuses_a_different_inode_with_the_same_size_and_mtime() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("packet.md");
    let replacement = dir.path().join("replacement.md");
    for after_open in [false, true] {
        fs::write(&path, b"old content").unwrap();
        fs::write(&replacement, b"new content").unwrap();
        File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_modified(fs::metadata(&path).unwrap().modified().unwrap())
            .unwrap();
        let error = read_source_with(&path, |path| {
            let opened = after_open.then(|| open_regular_file(path));
            fs::rename(&replacement, path).unwrap();
            opened.unwrap_or_else(|| open_regular_file(path))
        })
        .unwrap_err();
        assert_eq!(error.code, INVALID);
        assert!(
            error
                .message
                .ends_with("changed while it was read; run the command again")
        );
    }
}

#[cfg(unix)]
#[test]
fn refuses_a_symbolic_link_substituted_at_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("packet.md");
    let other = dir.path().join("other.md");
    fs::write(&path, b"packet").unwrap();
    fs::write(&other, b"target").unwrap();
    let error = read_source_with(&path, |path| {
        fs::remove_file(path).unwrap();
        std::os::unix::fs::symlink(&other, path).unwrap();
        open_regular_file(path)
    })
    .unwrap_err();
    assert_eq!(error.code, INVALID);
    assert!(error.message.ends_with("became a symbolic link"));
}

#[cfg(windows)]
#[test]
fn windows_metadata_and_data_open_have_distinct_diagnostics() {
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("packet.md");
    fs::write(&path, b"packet").unwrap();
    let sharing = || io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION as i32);
    let shown = path.display();
    let quoted = python_repr(&path.to_string_lossy());
    let handle_detail = read_description(&sharing(), &path, ReadStage::Handle);
    assert!(handle_detail.starts_with("[WinError 32] "));
    assert!(!handle_detail.contains(&quoted));
    let inspect =
        read_source_with(&path, |_| Err(RegularOpenError::Inspect(sharing()))).unwrap_err();
    assert_eq!(inspect.code, UNREADABLE);
    assert_eq!(
        inspect.message,
        format!("cannot read {shown}: {handle_detail}: {quoted}")
    );
    let open = read_source_with(&path, |_| Err(RegularOpenError::Open(sharing()))).unwrap_err();
    assert_eq!(open.code, UNREADABLE);
    assert_eq!(
        open.message,
        format!("cannot read {shown}: [Errno 13] Permission denied: {quoted}")
    );
    let denied = read_source_with(&path, |_| {
        Err(RegularOpenError::Open(io::Error::from_raw_os_error(
            ERROR_ACCESS_DENIED as i32,
        )))
    })
    .unwrap_err();
    assert!(
        denied
            .message
            .starts_with(&format!("cannot read {shown}: [WinError 5] "))
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires Git and pinned CPython 3.14.4 as python.exe on PATH"]
fn windows_exclusive_share_matches_pinned_reader() {
    use crate::intent::{Binding, explain_binding, parse};
    use crate::packet_check::check_file;
    use serde_json::{Value, json};
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::Command;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

    const PACKET: &str = concat!(
        "<!-- OAH_INTENT:BEGIN -->\n## Intent\nIntent-ID: share\nRevision: 1\nStatus: accepted\n",
        "### Problem\nA peer can lock a packet.\n### Desired outcome\nReport the refusal.\n",
        "### Success conditions\n- AC1: Match the open diagnostic.\n",
        "### Constraints\n### Non-goals\n### Open questions\n<!-- OAH_INTENT:END -->\n",
        "## Scope\n- src\n## Plan\n## Acceptance\n## Return\n"
    );
    let sandbox = tempfile::tempdir().unwrap();
    let path = sandbox.path().join("reader's packet.md");
    fs::write(&path, PACKET).unwrap();
    let parsed = parse(PACKET).unwrap();
    let acs = parsed.acs().map(str::to_owned).collect::<Vec<_>>();
    let status = || {
        explain_binding(
            Some(Binding {
                source: "reader's packet.md",
                id: &parsed.id,
                revision_decimal: "1",
                digest: &parsed.digest,
                acs: &acs,
            }),
            sandbox.path(),
        )
        .unwrap()
    };
    let public_read = || {
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/intent_replay/source_oracle.py");
        let output = Command::new("python.exe")
            .args(["-I", "-S", "-B"])
            .arg(script)
            .arg(sandbox.path())
            .arg("--read")
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).expect("Intent source oracle JSON")
    };

    let peer = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    assert!(matches!(inspect(&path).unwrap(), Entry::Regular(_)));
    let Err(RegularOpenError::Open(error)) = open_regular_file(&path) else {
        panic!("the peer must refuse the data open after successful metadata inspection");
    };
    assert_eq!(error.raw_os_error(), Some(ERROR_SHARING_VIOLATION as i32));
    let public = public_read();
    let native = read_source(&path).unwrap_err();
    let packet = check_file(&path, Some("share"), true);
    let binding = status();
    drop(peer);

    assert_eq!(read_source(&path).unwrap(), PACKET);
    assert_eq!(public_read(), json!({"text": PACKET}));
    assert_eq!(fs::read(&path).unwrap(), PACKET.as_bytes());
    assert!(check_file(&path, Some("share"), true).problems.is_empty());
    assert_eq!(status().0, "current");
    println!("open raw=32; unlocked Rust and Python succeeded; file bytes unchanged");
    println!("locked Python {public}; locked Rust {}", native);

    assert_eq!(native.code, UNREADABLE);
    assert_eq!(public["code"], UNREADABLE);
    assert_eq!(public["errno"], 13);
    assert_eq!(public["winerror"], Value::Null);
    assert_eq!(native.to_string(), public["message"].as_str().unwrap());
    assert!(packet.intent.is_none());
    assert_eq!(binding, ("stale", native.to_string()));
    assert_eq!(packet.problems, [native]);
    println!("locked Intent and packet diagnostics equal; binding stale; unlocked binding current");
}

#[test]
#[ignore = "requires Git and the pinned CPython 3.14 profile"]
fn matches_the_pinned_reader_and_public_status() {
    use crate::fsx::Fingerprint;
    use crate::lease_document::with_lease_status_entries;
    use serde_json::{Value, json};
    use std::process::Command;

    let sandbox = tempfile::tempdir().unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/intent_replay/source_oracle.py");
    let python = if cfg!(windows) {
        "python.exe"
    } else {
        "python3.14"
    };
    let run = |inventory| {
        let mut command = Command::new(python);
        command
            .args(["-I", "-S", "-B"])
            .arg(&script)
            .arg(sandbox.path());
        if inventory {
            command.arg("--inventory");
        }
        let output = command.output().unwrap_or_else(|error| {
            panic!("run the Intent source oracle with {python} on PATH: {error}")
        });
        assert!(
            output.status.success(),
            "oracle exited with {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).expect("Intent source oracle JSON")
    };
    let baseline = run(false);
    let reads = baseline["reads"].as_array().unwrap();
    for row in reads {
        let path = Path::new(row["path"].as_str().unwrap());
        let actual = match read_source(path) {
            Ok(text) => {
                json!({"bytes": text.len(), "sha256": Fingerprint::of(text.as_bytes()).to_hex()})
            }
            Err(error) => json!({"code": error.code, "message": error.to_string()}),
        };
        assert_eq!(actual, row["result"], "reader case {}", row["name"]);
        println!("read {} {actual}", row["name"]);
    }

    let state = Path::new(baseline["state"].as_str().unwrap());
    let records: Value = serde_json::from_str(baseline["status_json"].as_str().unwrap()).unwrap();
    let records = records["leases"].as_array().unwrap();
    let rendered = with_lease_status_entries(
        state,
        || "2026-12-15T00:00:00Z",
        |_, entries| {
            assert_eq!(entries.len(), records.len());
            let mut rendered = String::new();
            for (entry, public) in entries.iter().zip(records) {
                assert_eq!(
                    std::str::from_utf8(&entry.record.task).unwrap(),
                    public["task"]
                );
                let (intent, reason) = entry.intent_judgment().expect("supported fixture");
                assert_eq!(
                    json!([intent, reason]),
                    json!([public["intent_state"], public["intent_reason"]]),
                    "lease {}",
                    public["task"]
                );
                println!("lease {} {intent} {reason:?}", public["task"]);
                rendered.push_str(&entry.text(intent, public["design_state"].as_str().unwrap()));
            }
            rendered
        },
    )
    .unwrap();
    assert_eq!(run(true), baseline["inventory"]);
    assert_eq!(rendered, baseline["status_text"].as_str().unwrap());
    println!(
        "intent_source {} {} reads={}/{} judgments={}/{} status_text=equal inventory=unchanged ({})",
        baseline["release"],
        baseline["source_tree"],
        reads.len(),
        reads.len(),
        records.len(),
        records.len(),
        baseline["profile"],
    );
}
