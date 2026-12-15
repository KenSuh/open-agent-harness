#[path = "support/fake_agents.rs"]
mod fake;

use fake::{FakeProbe, STATUS_SENTINEL};
#[cfg(any(unix, windows))]
use oah_core::agents::doctor::ToolStatus;
use oah_core::agents::doctor::{Runtime, check_tool, check_tools, exit_code};
use oah_core::agents::{Os, Requirement, RunError, Status, catalog};
use oah_core::app::Doctor;
use oah_core::paths::{Env, canonical_folder};
use std::fs;
#[cfg(any(unix, windows))]
use std::path::Path;
use std::time::Duration;

#[test]
fn native_success_needs_neither_python_nor_uv_and_never_uses_desktop_search_folders() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut probe = FakeProbe::new(Os::Windows);
    for name in ["git", "claude", "codex"] {
        probe =
            probe
                .program(name, name)
                .run(&format!("{name} --version"), Some(0), "tool 24.0.0", "");
    }
    let probe = probe
        .run("claude auth status", Some(0), STATUS_SENTINEL, "")
        .run("codex login status", Some(0), "", STATUS_SENTINEL);
    let rows = check_tools(&probe, root, None, Runtime::Native, Duration::from_secs(1));
    assert_eq!(exit_code(&rows), 0);
    assert_eq!(rows.len(), 13);
    assert!(!rows.iter().any(|r| r.name == "python"));
    let uv = rows.iter().find(|r| r.name == "uv").unwrap();
    assert_eq!(uv.status, Status::Missing);
    assert_eq!(uv.requirement, Requirement::Recommended);
    assert!(!format!("{rows:?}").contains(STATUS_SENTINEL));
    assert!(!probe.asked().iter().any(|call| call.contains("python")));

    let absent = FakeProbe::new(Os::Windows).env("APPDATA", root.to_str().unwrap());
    let rows = check_tools(&absent, root, None, Runtime::Native, Duration::from_secs(1));
    assert_eq!(exit_code(&rows), 1);
    assert!(absent.asked().iter().all(|call| !call.contains(" in ")));
    assert!(absent.ran().is_empty());
}

#[test]
fn injected_launch_failure_and_child_exit_keep_distinct_doctor_rows() {
    let git = catalog()
        .into_iter()
        .find(|tool| tool.name == "git")
        .unwrap();
    let command = "git-fixture --version";
    let resolved = || FakeProbe::new(Os::Macos).program("git", "git-fixture");
    let cases = [
        (
            resolved().run_fails(command, RunError::Launch("fixture launch refused".into())),
            None,
            "version control; --version could not launch: fixture launch refused",
        ),
        (
            resolved().run(
                command,
                Some(7),
                "",
                "fixture diagnostic\nadditional detail",
            ),
            Some("fixture diagnostic"),
            "version control; --version exited with code 7",
        ),
    ];

    for (probe, version, note) in cases {
        let row = check_tool(&git, &probe, Duration::from_secs(1), false);
        assert_eq!(row.requirement, Requirement::Required);
        assert_eq!(row.status, Status::Error);
        assert_eq!(row.source.as_deref(), Some("git-fixture"));
        assert_eq!(row.version.as_deref(), version);
        assert_eq!(row.note, note);
        assert_eq!(exit_code(&[row]), 1);
        assert_eq!(probe.ran(), [command]);
    }
}

#[test]
fn ledger_and_invalid_inputs_are_read_only_through_the_system_entry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    #[cfg(windows)]
    let verbatim = root.canonicalize().unwrap();
    #[cfg(windows)]
    let root = {
        assert!(verbatim.to_string_lossy().starts_with(r"\\?\"));
        verbatim.as_path()
    };
    let home = dir.path().join("home");
    let env = Env::new(root).unwrap().with("PATH", root.join("empty"));
    let oah = root.join(".oah");
    let config = oah.join("config.toml");
    let ledger = oah.join("tasks").join("task").join("GATES.md");
    fs::create_dir_all(&ledger).unwrap();
    let row = |name| {
        Doctor::check_tools(
            &env,
            &home,
            Some(root),
            Runtime::Native,
            Duration::from_secs(1),
        )
        .into_iter()
        .find(|r| r.name == name)
        .unwrap()
    };
    fs::write(&config, b"[gates]\nenabled = true\n").unwrap();
    assert_eq!(row("node").requirement, Requirement::Required);
    fs::write(&config, b"[gates]\ninvalid = '\xff'\n").unwrap();
    assert_eq!(row("node").requirement, Requirement::Recommended);
    fs::remove_dir(&ledger).unwrap();
    fs::write(&ledger, "never run").unwrap();
    assert_eq!(row("node").requirement, Requirement::Required);
    assert_eq!(fs::read(&config).unwrap(), b"[gates]\ninvalid = '\xff'\n");
    assert_eq!(fs::read_to_string(&ledger).unwrap(), "never run");

    let project_unlazy = root.join(".claude").join("skills").join("unlazy");
    let home_unlazy = home.join(".agents").join("skills").join("unlazy");
    for (folder, manifest) in [
        (&project_unlazy, r#"{"version":"2.0.0"}"#),
        (&home_unlazy, r#"{"version":"1.0.0"}"#),
    ] {
        let scripts = folder.join("scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(scripts.join("gate-check.mjs"), "must never run").unwrap();
        fs::write(folder.join("package.json"), manifest).unwrap();
    }
    let row = row("unlazy");
    assert_eq!(row.status, Status::Ok);
    assert_eq!(row.version.as_deref(), Some("2.0.0"));
    assert_eq!(
        row.source.as_deref(),
        canonical_folder(&project_unlazy).unwrap().to_str()
    );
}

#[cfg(any(unix, windows))]
fn git_row(root: &Path) -> ToolStatus {
    let env = Env::new(root).unwrap().with("PATH", root);
    #[cfg(windows)]
    let env = env.with("PATHEXT", ".EXE");
    Doctor::check_tools(&env, root, None, Runtime::Native, Duration::from_secs(3))
        .into_iter()
        .find(|row| row.name == "git")
        .unwrap()
}

#[cfg(unix)]
#[test]
fn execute_only_binary_reports_its_version() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("version.c"),
        r#"
#include <stdio.h>
#include <string.h>
int main(int argc, char **argv) {
    if (argc != 2 || strcmp(argv[1], "--version") != 0) return 77;
    puts("git version 2.42.0");
    return 0;
}
"#,
    )
    .unwrap();
    let output = Command::new("cc")
        .current_dir(root)
        .args(["-g0", "version.c", "-o", "git"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let git = root.join("git");
    fs::set_permissions(&git, fs::Permissions::from_mode(0o111)).unwrap();
    if !rustix::process::geteuid().is_root() {
        assert_eq!(
            fs::File::open(&git).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied,
            "the execute-only fixture must deny a read for an unprivileged user"
        );
    }
    let row = git_row(root);
    assert_eq!(row.status, Status::Ok, "{}", row.note);
    assert_eq!(row.version.as_deref(), Some("git version 2.42.0"));
    assert_eq!(row.source.as_deref(), git.to_str());
}

#[cfg(unix)]
#[test]
fn unix_launch_failures_use_release_errno_and_executable() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    for (folder, script, diagnostic, quote) in [
        (
            "invalid-header",
            "exit 0\n",
            "[Errno 8] Exec format error",
            '\'',
        ),
        (
            "doctor's\tbin",
            "#!/oah-doctor-test-missing-interpreter\n",
            "[Errno 2] No such file or directory",
            '"',
        ),
    ] {
        let root = dir.path().join(folder);
        fs::create_dir(&root).unwrap();
        let git = root.join("git");
        fs::write(&git, script).unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
        let row = git_row(&root);
        assert_eq!(row.status, Status::Error, "{folder}");
        assert_eq!(row.version, None, "{folder}");
        assert_eq!(row.source.as_deref(), git.to_str(), "{folder}");
        let filename = git.to_string_lossy().replace('\t', "\\t");
        assert_eq!(
            row.note,
            format!(
                "version control; --version could not launch: {diagnostic}: {quote}{filename}{quote}"
            ),
            "{folder}"
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_launch_failure_uses_localized_winerror_without_a_filename() {
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git = root.join("git.exe");
    fs::write(&git, "invalid executable\n").unwrap();
    let error = Command::new(&git)
        .env_clear()
        .current_dir(root)
        .arg("--version")
        .output()
        .unwrap_err();
    let code = error.raw_os_error().unwrap();
    let os_message = error.to_string();
    let (description, _) = os_message.rsplit_once(" (os error ").unwrap();
    let row = git_row(root);
    assert_eq!(row.status, Status::Error);
    assert_eq!(row.version, None);
    assert_eq!(row.source.as_deref(), git.to_str());
    assert_eq!(
        row.note,
        format!(
            "version control; --version could not launch: [WinError {code}] {}",
            description.trim_end_matches(['.', ' ', '\r', '\n'])
        )
    );
}

#[cfg(unix)]
#[test]
fn the_real_adapter_bounds_failures_and_only_runs_versions_and_status_on_the_fixture_path() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let env = Env::new(root)
        .unwrap()
        .with("PATH", root)
        .with("HOME", root);
    let program = |name, body: &str| {
        let path = root.join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    program("node", "#!/bin/sh\n/bin/sleep 30 &\nwait\n");
    program(
        "claude",
        "#!/bin/sh\ncase \"$*\" in\n--version) echo '2.1.309 (Claude Code)' ;;\n'auth status') echo '{\"loggedIn\":false,\"account\":\"private-account\"}' ;;\n*) exit 77 ;;\nesac\n",
    );
    program(
        "codex",
        "#!/bin/sh\ncase \"$*\" in\n--version) echo 'codex-cli 0.163.0' ;;\n'login status') echo private-account >&2 ;;\n*) exit 77 ;;\nesac\n",
    );
    program(
        "rg",
        "#!/bin/sh\nprintf '\\033[32mripgrep 14.1.1\\033[0m\\n' >&2\nexit 2\n",
    );
    program("aside", "#!/bin/sh\necho 1.26.1010.1739\n");
    let rows = Doctor::check_tools(&env, root, None, Runtime::Native, Duration::from_secs(3));
    let row = |name| rows.iter().find(|r| r.name == name).unwrap();
    assert!(row("node").note.ends_with("timed out after 3s"));
    assert_eq!(
        row("claude").status,
        Status::NotSignedIn,
        "{:?}",
        row("claude")
    );
    assert_eq!(row("codex").status, Status::Ok);
    assert_eq!(row("rg").version.as_deref(), Some("ripgrep 14.1.1"));
    assert!(row("rg").note.ends_with("exited with code 2"));
    assert_eq!(row("aside").status, Status::Ok);
    assert!(!format!("{rows:?}").contains("private-account"));
    assert_eq!(fs::read_dir(root).unwrap().count(), 5);
}
