use std::path::Path;
use std::process::{Command, Output};

fn oah(root: &Path, args: &[&str], configure_invalid_python: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oah"));
    command
        .current_dir(root)
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF")
        .env("OAH_STATE_DIR", root.join("unused state"))
        .args(args);
    if configure_invalid_python {
        command.env("OPEN_AGENT_HARNESS_PYTHON", root.join("missing-python"));
    }
    command.output().unwrap()
}

#[test]
fn native_help_and_usage() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let usage = format!("Usage: oah{} packet", std::env::consts::EXE_SUFFIX);
    let check_usage = format!("{usage} check");
    let help = oah(root, &["packet", "--help"], false);
    assert!(help.status.success());
    assert!(help.stderr.is_empty());
    assert!(String::from_utf8_lossy(&help.stdout).contains("check"));

    for flag in ["--help", "-h"] {
        let help = oah(root, &["packet", "check", flag], true);
        assert!(help.status.success());
        assert!(help.stderr.is_empty());
        let stdout = String::from_utf8(help.stdout).unwrap();
        for text in [check_usage.as_str(), "--file <PATH>", "--allow-draft"] {
            assert!(stdout.contains(text), "{stdout}");
        }
    }

    for (args, diagnostic) in [
        (&["packet"][..], usage.as_str()),
        (&["packet", "check"], "required arguments"),
        (&["packet", "check", "--allow-draft"], "required arguments"),
        (&["packet", "check", "--file"], "a value is required"),
        (
            &["packet", "check", "t", "--file", "packet.md"],
            "cannot be used with",
        ),
        (
            &["packet", "check", "t", "--unknown"],
            "unexpected argument",
        ),
    ] {
        let out = oah(root, args, false);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains(diagnostic), "{args:?}: {stderr}");
    }
    assert!(!root.join("unused state").exists());
}

#[test]
fn packet_actions_and_group_help_bypass_the_configured_source_cli() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let native = oah(root, &["packet", "check", "--file", "absent.md"], true);
    assert_eq!(native.status.code(), Some(1));
    assert!(native.stderr.is_empty());
    let stdout = String::from_utf8(native.stdout).unwrap();
    assert!(stdout.contains("error OAH_INTENT_SOURCE_MISSING:"));
    assert!(stdout.contains("OAH_PACKET_INVALID"));

    for args in [
        &["packet", "--help"][..],
        &["packet", "-h"],
        &["help", "packet"],
    ] {
        let native = oah(root, args, true);
        assert!(native.status.success(), "{args:?}");
        assert!(native.stderr.is_empty());
        let stdout = String::from_utf8(native.stdout).unwrap();
        for action in ["new", "check", "design"] {
            assert!(stdout.contains(action), "{stdout}");
        }
    }
    let native = oah(root, &["packet", "design", "--help"], true);
    assert!(native.status.success());
    assert!(native.stderr.is_empty());
    assert!(String::from_utf8_lossy(&native.stdout).contains("--design <PROJECT/DESIGN>"));
    for args in [
        &["packet", "new", "--help"][..],
        &["packet", "new", "-h"],
        &["packet", "new", "task", "--help"],
        &["help", "packet", "new"],
    ] {
        let native = oah(root, args, true);
        assert!(native.status.success(), "{args:?}");
        assert!(native.stderr.is_empty(), "{args:?}");
        let stdout = String::from_utf8(native.stdout).unwrap();
        assert!(stdout.contains("--design-revision N"), "{args:?}");
        assert!(
            stdout.ends_with(if cfg!(windows) { "\r\n" } else { "\n" }),
            "{args:?}"
        );
        if cfg!(windows) {
            assert!(
                stdout
                    .split_terminator('\n')
                    .all(|line| line.ends_with('\r')),
                "{args:?}"
            );
        }
    }
    let native = oah(root, &["packet", "new", "outside"], true);
    assert_eq!(native.status.code(), Some(69));
    assert!(native.stdout.is_empty());
    assert!(native.stderr.starts_with(b"OAH_NOT_A_REPO:"));
    assert!(!root.join("unused state").exists());
}
