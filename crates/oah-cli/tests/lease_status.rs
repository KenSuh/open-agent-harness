use std::fs;
use std::path::PathBuf;
use std::process::Command;

use oah_core::lease_document::{
    empty_lease_status_text, lease_status_call, lease_status_state_dir, with_lease_status_entries,
};
use oah_core::paths::Env;
use serde::Deserialize;

const NOW: &str = "2026-01-01T12:00:00.123456Z";

#[test]
fn native_status_bypasses_source_compatibility() {
    let repo = tempfile::tempdir().unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success()
    );
    let state = repo.path().join("missing state");
    let invalid_python = repo.path().join(if cfg!(windows) {
        "python.exe"
    } else {
        "python3"
    });
    let oah = |args: &[&str], configured: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_oah"));
        command
            .current_dir(repo.path())
            .env_remove("_OAH_PYTHON_HANDOFF")
            .env_remove("OPEN_AGENT_HARNESS_PYTHON")
            .env("OAH_STATE_DIR", &state)
            .args(args);
        if configured {
            command.env("OPEN_AGENT_HARNESS_PYTHON", &invalid_python);
        }
        command.output().unwrap()
    };
    let help = oah(&["--help"], false);
    assert!(help.status.success());
    assert!(help.stderr.is_empty());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(
        help.lines()
            .any(|line| line.trim_start().starts_with("status "))
    );
    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    let usage = format!("Usage: oah{} status", std::env::consts::EXE_SUFFIX);
    for configured in [false, true] {
        let text = oah(&["status"], configured);
        assert!(text.status.success());
        assert_eq!(text.stdout, empty_lease_status_text().as_bytes());
        assert!(text.stderr.is_empty());
        let json = oah(&["status", "--json"], configured);
        assert!(json.status.success());
        assert_eq!(
            json.stdout,
            format!("{{{newline}  \"leases\": []{newline}}}{newline}").as_bytes()
        );
        assert!(json.stderr.is_empty());
        for flag in ["--j", "--js", "--jso"] {
            let out = oah(&["status", flag], configured);
            assert!(out.status.success(), "{flag}: {:?}", out.stderr);
            assert_eq!(out.stdout, json.stdout, "{flag}");
            assert!(out.stderr.is_empty(), "{flag}");
        }

        for args in [
            ["status", "--help"],
            ["status", "--h"],
            ["status", "--he"],
            ["help", "status"],
        ] {
            let out = oah(&args, configured);
            assert!(out.status.success());
            assert!(out.stderr.is_empty());
            let help = String::from_utf8(out.stdout).unwrap();
            assert!(help.contains(&usage));
            assert!(help.contains("--json"));
            assert!(help.ends_with(newline));
        }
        let out = oah(&["status", "--unknown"], configured);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        let diagnostic = String::from_utf8(out.stderr).unwrap();
        assert!(diagnostic.contains("--unknown"));
        assert!(diagnostic.ends_with(newline));

        let out = oah(&["status", "--"], configured);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert_eq!(
            out.stderr,
            format!(
                "usage: oah [-h] [--version] <command> ...{newline}\
                 oah: error: unrecognized arguments: --{newline}"
            )
            .as_bytes()
        );
    }
    let refused = oah(&["--version"], true);
    assert_eq!(refused.status.code(), Some(69));
    assert!(refused.stdout.is_empty());
    assert!(refused.stderr.starts_with(b"OAH_SOURCE_PYTHON_INVALID:"));
    assert!(!state.exists());

    fs::create_dir(&state).unwrap();
    fs::write(
        state.join("leases.json"),
        br#"{"version":1,"leases":[{"id":"e","task":"t","agent":"codex","worktree":"/repo",
             "scope":["src"],"note":"","created_at":"2000-01-01T00:00:00Z",
             "expires_at":"2001-01-01T00:00:01.123456\uDFFFZ"}]}"#,
    )
    .unwrap();
    for args in [&["status"][..], &["status", "--j"][..]] {
        let out = oah(args, true);
        assert_eq!(out.status.code(), Some(69));
        assert!(out.stdout.is_empty());
        assert_eq!(
            out.stderr,
            format!("OAH_STATE_UNSUPPORTED: lease status cannot represent this state{newline}")
                .as_bytes()
        );
    }
}

#[test]
fn empty_text_uses_platform_line_ending() {
    let expected = if cfg!(windows) {
        "no leases\r\n"
    } else {
        "no leases\n"
    };
    assert_eq!(empty_lease_status_text(), expected);
}

#[test]
fn stored_text_translates_newlines_and_keeps_escaped_surrogates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leases.json");
    let raw = br#"{"version":1,"leases":[{"id":"entry","task":"t","agent":"codex",
        "scope":["p\udc80","q\nchild\r\nother\rtail"],"note":"\udc81","worktree":"/a space/\ud800",
        "created_at":"2000-01-01T00:00:00Z","expires_at":"2001-01-01T00:00:00Z",
        "gates":null,"intent":null,"design":null,"unknown":"keep on disk"}]}"#;
    fs::write(&path, raw).unwrap();
    with_lease_status_entries(
        dir.path(),
        || NOW,
        |_, entries| {
            let [entry] = entries else {
                panic!("expected one lease")
            };
            assert_eq!(entry.worktree().as_ref(), b"/a space/\xed\xa0\x80");
            let (scope, eol) = if cfg!(windows) {
                ("p\\udc80,q\r\nchild\r\r\nother\rtail", "\r\n")
            } else {
                ("p\\udc80,q\nchild\r\nother\rtail", "\n")
            };
            assert_eq!(
                entry.text("unbound", "invalid"),
                format!(
                    "STALE   task=t agent=codex scope={scope} expires=2001-01-01T00:00:00Z  \
                     intent=unbound  design=invalid  worktree=/a space/\\ud800{eol}"
                )
            );
            let json = serde_json::to_string(
                &entry.json(("unbound", "no intent"), ("invalid", "invalid value")),
            )
            .unwrap();
            assert!(json.contains(r#""scope":["p\udc80","q\nchild\r\nother\rtail"]"#));
            assert!(json.contains(r#""worktree":"/a space/\ud800""#));
            assert!(json.contains(r#""note":"\udc81""#));
            assert!(json.contains(r#""branch":null,"head_at_start":null"#));
            assert!(json.contains(r#""gates":[]"#));
            for hidden in ["intent", "design", "unknown"] {
                assert!(!json.contains(&format!("\"{hidden}\":")), "{json}");
            }
        },
    )
    .unwrap();
    assert_eq!(fs::read(path).unwrap(), raw);
}

#[derive(Deserialize)]
struct Baseline {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    cwd: PathBuf,
    home: PathBuf,
    state: Option<PathBuf>,
    #[serde(rename = "override")]
    state_override: Option<String>,
    no_git: bool,
    designs: Vec<(String, String)>,
    text: Captured,
    json: Captured,
}

#[derive(Deserialize)]
struct Captured {
    code: u8,
    stdout: String,
    stderr: String,
}

#[test]
#[ignore = "invoke using lease_status_oracle.py --probe against the pinned release"]
fn compare_pinned_status_projection() {
    let path = std::env::var_os("OAH_STATUS_CASES").expect("run the pinned Python CLI oracle");
    let baseline: Baseline = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let mut calls = 0;
    for case in baseline.cases {
        let name = &case.name;
        let mut context = Env::new(case.cwd)
            .unwrap()
            .with("HOME", &case.home)
            .with("USERPROFILE", &case.home);
        for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                context.set(key, value);
            }
        }
        if case.no_git {
            context.set("PATH", &case.home);
        }
        context.set("GIT_CONFIG_NOSYSTEM", "1");
        context.set(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "nul" } else { "/dev/null" },
        );
        if let Some(value) = case.state_override {
            context.set("OAH_STATE_DIR", value);
        }
        match lease_status_state_dir(&context) {
            Ok(state) => assert_eq!(state, case.state, "{name}"),
            Err(error) => assert!(case.state.is_none(), "{name}: {error}"),
        }
        assert_eq!(case.text.code, case.json.code, "{name}");
        for (as_json, expected) in [(false, &case.text), (true, &case.json)] {
            let mut remaining = case.designs.iter();
            let result = lease_status_call(
                &context,
                || NOW,
                as_json,
                |_, _, _, _| remaining.next().expect("unexpected extra lease").clone(),
            )
            .unwrap_or_else(|| panic!("{name}: unsupported fixture"));
            assert_eq!(result.code, expected.code, "{name} json={as_json} exit");
            let mut stdout = Vec::new();
            result.write_stdout(&mut stdout).unwrap();
            assert_eq!(
                stdout,
                expected.stdout.as_bytes(),
                "{name} json={as_json} stdout"
            );
            assert_eq!(
                result.stderr.as_bytes(),
                expected.stderr.as_bytes(),
                "{name} json={as_json} stderr"
            );
            assert!(remaining.next().is_none(), "{name}: missing lease");
            calls += 1;
        }
        println!("{name}: both modes matched, exit {}", case.json.code);
    }
    println!("{calls} native calls matched exit and exact stdout and stderr bytes");
}
