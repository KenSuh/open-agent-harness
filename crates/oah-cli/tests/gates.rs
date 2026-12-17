use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn oah(root: &Path, args: &[&str], compat: bool) -> Output {
    oah_with_unlazy_dir(root, args, compat, &root.join("unused-unlazy"))
}

fn oah_with_unlazy_dir(root: &Path, args: &[&str], compat: bool, unlazy_dir: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oah"));
    command
        .current_dir(root)
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF")
        .env("OAH_UNLAZY_DIR", unlazy_dir)
        .env("OAH_STATE_DIR", root.join("unused state"))
        .args(args);
    if compat {
        command.env("OPEN_AGENT_HARNESS_PYTHON", root.join("missing-python"));
    }
    command.output().unwrap()
}

#[test]
fn native_creation_and_structural_commands_work_without_source_or_node() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    let made = oah(root, &["gates", "new", "task"], true);
    assert!(made.status.success(), "{made:?}");
    assert!(made.stdout.starts_with(b"OAH_GATES_CREATED "));
    let path = root.join(".oah/tasks/task/GATES.md");
    let template = fs::read_to_string(&path).unwrap();
    assert_eq!(
        template,
        include_str!("../../../src/oah/templates/gates/GATES.md")
            .replace("\r\n", "\n")
            .replace("{task}", "task")
    );
    let again = oah(root, &["gates", "new", "task"], false);
    assert_eq!(again.status.code(), Some(1));
    assert!(again.stderr.starts_with(b"OAH_GATES_EXISTS:"));
    assert_eq!(fs::read_to_string(path).unwrap(), template);

    let custom = root.join("a folder/Gates.md");
    fs::create_dir(custom.parent().unwrap()).unwrap();
    fs::write(&custom, "- [x] G1: reviewed\n  EVIDENCE: Issue 42\n").unwrap();
    let in_subdir = oah(
        custom.parent().unwrap(),
        &["gates", "status", "task", "--ledger", "Gates.md"],
        true,
    );
    assert!(in_subdir.status.success(), "{in_subdir:?}");
    let stdout = String::from_utf8(in_subdir.stdout).unwrap();
    assert!(stdout.contains("STRUCTURAL ONLY"));
    assert!(stdout.contains("  G1 met"));
    assert!(stdout.contains("OAH_GATES_STATUS verdict=met source=structural (structural only)"));

    let lint = oah(root, &["gates", "lint", "task", "--strict"], true);
    assert!(lint.status.success(), "{lint:?}");
    assert!(lint.stdout.starts_with(b"LINT OK (structural only: "));
    let pending = oah(root, &["gates", "status", "task"], false);
    assert_eq!(pending.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&pending.stdout).contains("verdict=unmet"));
    let check = oah(root, &["gates", "check", "task", "--approve"], true);
    assert_eq!(check.status.code(), Some(69));
    assert!(check.stderr.starts_with(b"OAH_UNLAZY_MISSING:"));

    fs::write(
        &custom,
        "- [ ] G1: wait\nABANDON: G1 ci-check: \"one hidden check\"\n",
    )
    .unwrap();
    let handoff = oah(
        root,
        &["gates", "status", "task", "--ledger", "a folder/Gates.md"],
        false,
    );
    assert_eq!(handoff.status.code(), Some(1));
    let text = String::from_utf8_lossy(&handoff.stdout);
    assert!(text.contains("OAH_GATE_DEFERRED G1 checks=1"));
    assert!(text.contains("verdict=handoff"));
    assert!(!text.contains("one hidden check"));

    fs::write(
        &custom,
        "- [ ] G1: wait\nABANDON: G1 ci-check: missing quotes\n",
    )
    .unwrap();
    let malformed = oah(
        root,
        &["gates", "lint", "task", "--ledger", "a folder/Gates.md"],
        false,
    );
    assert_eq!(malformed.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&malformed.stdout).contains("ERROR line 2: ABANDON G1 ci-check:")
    );
    assert!(!root.join("unused state").exists());
}

#[test]
fn missing_unlazy_check_prints_platform_native_install_path_and_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    fs::create_dir_all(root.join(".oah/tasks/task")).unwrap();
    fs::write(
        root.join(".oah/tasks/task/GATES.md"),
        "- [ ] G1: diagnostic fixture\n",
    )
    .unwrap();

    let check = oah_with_unlazy_dir(root, &["gates", "check", "task"], false, Path::new(""));

    assert_eq!(check.status.code(), Some(69));
    let stderr = String::from_utf8(check.stderr).unwrap();
    let expected_folder = root
        .join(".agents")
        .join("skills")
        .join("unlazy")
        .display()
        .to_string();
    assert_eq!(
        stderr,
        format!(
            "OAH_UNLAZY_MISSING: unlazy not found; install the pinned copy: git clone https://github.com/Leonxlnx/unlazy.git \"{expected_folder}\", then git -C \"{expected_folder}\" checkout --detach 16671491f6679ad9378f52604d3bc2415b4120c7. oah gates status still gives a structural report\n"
        )
    );
}

#[test]
fn diagnoses_invalid_task_missing_ledger_config_and_compat_route() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for args in [["gates", "--help"], ["help", "gates"]] {
        let help = oah(root, &args, true);
        assert!(help.status.success(), "{help:?}");
        assert!(String::from_utf8_lossy(&help.stdout).contains("never runs a CHECK"));
    }
    let outside = oah(root, &["gates", "new", "task"], false);
    assert_eq!(outside.status.code(), Some(69));
    assert!(outside.stderr.starts_with(b"OAH_NOT_A_REPO:"));
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    let invalid = oah(root, &["gates", "new", "../outside"], false);
    assert_eq!(invalid.status.code(), Some(1));
    assert!(invalid.stderr.starts_with(b"OAH_TASK_INVALID:"));
    let missing = oah(root, &["gates", "status", "task"], false);
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stderr.starts_with(b"OAH_GATES_MISSING:"));
    fs::create_dir(root.join(".oah")).unwrap();
    fs::write(root.join(".oah/config.toml"), "[gates]\nunknown = true\n").unwrap();
    let config = oah(root, &["gates", "status", "task"], false);
    assert_eq!(config.status.code(), Some(69));
    assert!(config.stderr.starts_with(b"OAH_CONFIG_UNKNOWN_KEY:"));
    let check = oah(root, &["gates", "check", "task"], true);
    assert_eq!(check.status.code(), Some(69));
    assert!(check.stderr.starts_with(b"OAH_CONFIG_UNKNOWN_KEY:"));
}
