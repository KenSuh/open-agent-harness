#![cfg(target_os = "linux")]

use std::process::Command;

#[test]
fn map_operations_refuse_and_preflight_reports_other_checks() {
    let dir = tempfile::tempdir().unwrap();
    let env_path = std::env::var_os("PATH").unwrap();
    let command = |program: &str| {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", &env_path)
            .env("HOME", dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(dir.path());
        command
    };
    assert!(
        command("git")
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        command("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(["commit", "-qm", "initial", "--allow-empty"])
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
    let opted_in = command(env!("CARGO_BIN_EXE_oah"))
        .env("OPEN_AGENT_HARNESS_PYTHON", dir.path().join("python3"))
        .args(["impact", "status"])
        .output()
        .unwrap();
    assert_eq!(opted_in.status.code(), Some(69));
    assert!(
        String::from_utf8(opted_in.stderr)
            .unwrap()
            .contains("OAH_SOURCE_PYTHON_INVALID")
    );

    for args in [
        &["impact", "status", "--json"][..],
        &["impact", "build"],
        &["impact", "refresh"],
        &["impact", "README.md", "--offline"],
        &["packet", "new", "test"],
    ] {
        let result = oah(args);
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert_eq!(result.status.code(), Some(69), "{args:?}: {stderr}");
        assert!(
            stderr.contains("OAH_IMPACT_PLATFORM_UNSUPPORTED"),
            "{stderr}"
        );
        assert!(result.stdout.is_empty(), "{args:?}");
    }
    assert!(!dir.path().join(".oah/tasks/test/PACKET.md").exists());
    assert!(!dir.path().join(".git/oah/impact").exists());

    let result = oah(&["preflight", "--offline", "--touch", "README.md"]);
    let stdout = String::from_utf8(result.stdout).unwrap();
    assert_eq!(result.status.code(), Some(2), "{stdout}");
    for expected in [
        "OAH_IMPACT_PLATFORM_UNSUPPORTED",
        "impact=unavailable(native platform unsupported)",
        "OAH_PREFLIGHT verdict=ABORT",
        "base:",
        "dirty:",
        "leases:",
    ] {
        assert!(stdout.contains(expected), "{stdout}");
    }
    assert!(!stdout.contains("map is current"), "{stdout}");
}
