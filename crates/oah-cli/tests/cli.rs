// oah 실행 파일을 직접 돌려 버전 출력과 사용법 오류를 확인하는 시험.
// M1-S2 (DECISIONS F-5): with clap, `--help` prints help and exits 0, and a usage error prints clap's usage
// block (several lines) instead of the one placeholder line.
use std::ffi::OsStr;
use std::process::Command;

fn oah(args: &[impl AsRef<OsStr>]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_oah"))
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF")
        .args(args)
        .output()
        .expect("run oah")
}

#[test]
fn version_flag_prints_the_version() {
    let out = oah(&["--version"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        concat!("oah ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn anything_else_prints_usage_and_exits_2() {
    for args in [
        &[][..],
        &["--version", "x"],
        &["--version", "doctor"],
        &["doctor", "--jsn"],
    ] {
        let out = oah(args);
        assert_eq!(out.status.code(), Some(2), "args {args:?}");
        assert!(out.stdout.is_empty());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("Usage: oah"), "args {args:?}: {err}");
    }
}

#[test]
fn help_prints_the_commands_and_exits_0() {
    let out = oah(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(
        help.contains("Usage: oah") && help.contains("doctor"),
        "{help}"
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn native_call_help_is_discoverable_without_python_or_state() {
    let fixture = tempfile::tempdir().unwrap();
    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_oah"));
        command
            .env_clear()
            .env("PATH", fixture.path())
            .env("HOME", fixture.path().join("home"))
            .env("OAH_STATE_DIR", fixture.path().join("state"))
            .current_dir(fixture.path());
        command
    };
    let offer = [
        "usage: oah call codex --stage review --launcher native --tier",
        "--task",
        "--message",
        "--packet",
        "--no-rerank",
        "--json",
        "oah call settle --help",
        "OPEN_AGENT_HARNESS_PYTHON",
    ];
    let settle = [
        "usage: oah call settle --run",
        "--offer-digest",
        "--host-child-id",
        "--outcome",
        "succeeded|failed",
        "--result-file",
        "--canary",
        "--json",
        "OPEN_AGENT_HARNESS_PYTHON",
    ];
    for (args, terms) in [
        (&["call", "--help"][..], &offer[..]),
        (&["help", "call"], &offer),
        (&["call", "settle", "--help"], &settle),
        (&["help", "call", "settle"], &settle),
        (&["--help"], &["call ", "native Codex review offer"]),
    ] {
        let out = command().args(args).output().expect("run oah help");
        assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
        assert!(out.stderr.is_empty(), "{args:?}: {out:?}");
        let help = String::from_utf8(out.stdout).unwrap();
        for term in terms {
            assert!(help.contains(term), "{args:?}: missing {term:?}\n{help}");
        }
    }
    let args = ["call", "--help", "--unknown"];
    let out = command().args(args).output().expect("run oah call");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let out = command()
        .env("OPEN_AGENT_HARNESS_PYTHON", fixture.path().join("python3"))
        .args(["call", "--help"])
        .output()
        .expect("run oah compatibility help");
    assert_eq!(out.status.code(), Some(69), "{out:?}");
    assert!(out.stderr.starts_with(b"OAH_SOURCE_PYTHON_INVALID:"));
    assert_eq!(fixture.path().read_dir().unwrap().count(), 0);
}

#[cfg(any(unix, windows))]
#[test]
fn non_unicode_argument_prints_usage_and_exits_2() {
    #[cfg(unix)]
    let argument = {
        use std::os::unix::ffi::OsStrExt;
        OsStr::from_bytes(b"\xff").to_owned()
    };
    #[cfg(windows)]
    let argument = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800])
    };

    let out = oah(&[argument]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Usage: oah"));
}
