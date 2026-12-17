#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::symlink;
use std::process::Command;

#[test]
fn native_impact_packet_and_preflight_run_without_python_relay_on_linux() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = root.join("repo");
    let home = root.join("home");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(repo.join("README.md"), b"# Linux Native Impact\n").unwrap();
    fs::write(repo.join("ref.txt"), b"see README.md\n").unwrap();

    let env_path = std::env::var_os("PATH").unwrap();
    let command = |program: &str| {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", &env_path)
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(&repo);
        command
    };
    assert!(
        command("git")
            .args(["init", "-q", "-b", "main"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        command("git")
            .args(["add", "."])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        command("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(["commit", "-qm", "initial"])
            .status()
            .unwrap()
            .success()
    );

    let oah = |args: &[&str]| {
        command(env!("CARGO_BIN_EXE_oah"))
            .args(args)
            .output()
            .unwrap()
    };

    let direct_calls = oah(&["impact", "--call-sites", "example"]);
    assert!(
        String::from_utf8(direct_calls.stderr)
            .unwrap()
            .contains("OAH_IMPACT_CALL_USAGE")
    );

    // Native impact runs directly even when OPEN_AGENT_HARNESS_PYTHON is set to an invalid path.
    let status_before = command(env!("CARGO_BIN_EXE_oah"))
        .env("OPEN_AGENT_HARNESS_PYTHON", root.join("python3"))
        .args(["impact", "status", "--json"])
        .output()
        .unwrap();
    let status_stdout = String::from_utf8(status_before.stdout).unwrap();
    let status_stderr = String::from_utf8(status_before.stderr).unwrap();
    assert!(
        status_before.status.success(),
        "status failed: stdout={status_stdout} stderr={status_stderr}"
    );
    assert!(
        status_stdout.contains("\"state\": \"missing\""),
        "{status_stdout}"
    );
    assert!(!status_stderr.contains("OAH_IMPACT_PLATFORM_UNSUPPORTED"));
    assert!(!status_stderr.contains("OAH_SOURCE_PYTHON_INVALID"));

    let built = oah(&["impact", "build"]);
    let built_stdout = String::from_utf8(built.stdout).unwrap();
    let built_stderr = String::from_utf8(built.stderr).unwrap();
    assert!(
        built.status.success(),
        "build failed: stdout={built_stdout} stderr={built_stderr}"
    );
    assert!(built_stdout.contains("OAH_IMPACT_BUILT"), "{built_stdout}");

    let refreshed = oah(&["impact", "refresh"]);
    let refreshed_stdout = String::from_utf8(refreshed.stdout).unwrap();
    assert!(refreshed.status.success(), "{refreshed_stdout}");
    assert!(
        refreshed_stdout.contains("OAH_IMPACT_FRESH"),
        "{refreshed_stdout}"
    );

    let queried = oah(&["impact", "README.md", "--offline"]);
    let queried_stdout = String::from_utf8(queried.stdout).unwrap();
    let queried_stderr = String::from_utf8(queried.stderr).unwrap();
    assert!(
        queried.status.success(),
        "query failed: stdout={queried_stdout} stderr={queried_stderr}"
    );
    assert!(queried_stdout.contains("ref.txt"), "{queried_stdout}");

    let packet = oah(&["packet", "new", "test", "--no-rerank"]);
    let packet_stdout = String::from_utf8(packet.stdout).unwrap();
    let packet_stderr = String::from_utf8(packet.stderr).unwrap();
    assert!(
        packet.status.success(),
        "packet new failed: stdout={packet_stdout} stderr={packet_stderr}"
    );
    assert!(repo.join(".oah/tasks/test/PACKET.md").is_file());
    assert!(repo.join(".git/oah/impact/maps").is_dir());

    let preflight = oah(&["preflight", "--offline", "--touch", "README.md"]);
    let preflight_stdout = String::from_utf8(preflight.stdout).unwrap();
    assert_eq!(preflight.status.code(), Some(0), "{preflight_stdout}");
    for expected in [
        "impact=used",
        "OAH_PREFLIGHT verdict=",
        "base:",
        "dirty:",
        "leases:",
    ] {
        assert!(preflight_stdout.contains(expected), "{preflight_stdout}");
    }
    assert!(!preflight_stdout.contains("OAH_IMPACT_PLATFORM_UNSUPPORTED"));

    // Symlink escape guard: a symlinked state override directory pointing outside is refused cleanly.
    let outside = root.join("outside-state");
    fs::create_dir(&outside).unwrap();
    let evil_state = root.join("evil-state");
    fs::create_dir(&evil_state).unwrap();
    symlink(&outside, evil_state.join("impact")).unwrap();
    let refused = command(env!("CARGO_BIN_EXE_oah"))
        .env("OAH_STATE_DIR", &evil_state)
        .args(["impact", "build"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(69));
    let refused_stderr = String::from_utf8(refused.stderr).unwrap();
    assert!(
        refused_stderr.contains("OAH_PROJECT_TOOLS_UNSAFE_STORE"),
        "{refused_stderr}"
    );
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}
