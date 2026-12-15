use serde_json::Value;
use std::process::{Command, Output};

fn report(output: &Output, exit: i32) -> Value {
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn relative_candidate_reports_a_native_refusal_even_with_source_compatibility_enabled() {
    let fixture = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oah"))
        .current_dir(fixture.path())
        .env("OPEN_AGENT_HARNESS_PYTHON", "unused")
        .args(["doctor", "--scratch-path=relative", "--json"])
        .output()
        .unwrap();
    let report = report(&output, 1);
    assert_eq!(report["status"], "unsafe");
    assert_eq!(report["error"], "OAH_SCRATCH_UNSAFE");
    for field in ["base", "checked_path", "failed_path"] {
        assert_eq!(report[field], "relative");
    }
    assert!(!fixture.path().join("relative").exists());
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn scratch_only_checks_the_existing_user_cache_default_without_creating_it() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().canonicalize().unwrap();
        let expected = home.join(if cfg!(target_os = "macos") {
            "Library/Caches/oah/scratch"
        } else {
            ".cache/oah/scratch"
        });
        let mut doctor = Command::new(env!("CARGO_BIN_EXE_oah"));
        doctor
            .env_clear()
            .env("HOME", &home)
            .env("OAH_SCRATCH_DIR", home.join("ignored"))
            .args(["doctor", "--scratch-only", "--json"]);

        let missing = report(&doctor.output().unwrap(), 1);
        assert_eq!(missing["status"], "missing");
        assert_eq!(missing["base"], expected.display().to_string());
        assert!(missing["failed_path"].is_null());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);

        fs::create_dir_all(&expected).unwrap();
        fs::set_permissions(&expected, fs::Permissions::from_mode(0o700)).unwrap();
        let ready = report(&doctor.output().unwrap(), 0);
        assert_eq!(ready["status"], "ready");
        assert_eq!(ready["checked_path"], expected.display().to_string());
        assert_eq!(fs::read_dir(&expected).unwrap().count(), 0);
    }

    #[test]
    fn scratch_path_reports_a_refused_ancestor_before_a_missing_leaf() {
        let fixture = tempfile::tempdir().unwrap();
        let ancestor = fixture.path().canonicalize().unwrap().join("shared");
        fs::create_dir(&ancestor).unwrap();
        fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o777)).unwrap();
        let candidate = ancestor.join("missing");
        let output = Command::new(env!("CARGO_BIN_EXE_oah"))
            .env_remove("OPEN_AGENT_HARNESS_PYTHON")
            .args(["doctor", "--json", "--scratch-path"])
            .arg(&candidate)
            .output()
            .unwrap();
        let report = report(&output, 1);
        assert_eq!(report["status"], "unsafe");
        assert_eq!(report["base"], candidate.display().to_string());
        assert_eq!(report["failed_path"], ancestor.display().to_string());
        assert_eq!(
            fs::metadata(&ancestor).unwrap().permissions().mode() & 0o777,
            0o777
        );
        assert!(!candidate.exists());
    }

    #[test]
    fn scratch_path_refuses_a_parent_component_even_after_a_missing_directory() {
        let fixture = tempfile::tempdir().unwrap();
        let missing = fixture.path().canonicalize().unwrap().join("missing");
        let candidate = missing.join("..");
        let output = Command::new(env!("CARGO_BIN_EXE_oah"))
            .env_remove("OPEN_AGENT_HARNESS_PYTHON")
            .args(["doctor", "--json", "--scratch-path"])
            .arg(&candidate)
            .output()
            .unwrap();
        let report = report(&output, 1);
        assert_eq!(report["status"], "unsafe");
        assert_eq!(report["failed_path"], candidate.display().to_string());
        assert!(!missing.exists());
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::fs;

    fn doctor(
        cwd: &std::path::Path,
        local: Option<&std::ffi::OsStr>,
        override_path: Option<&std::path::Path>,
    ) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_oah"));
        command
            .env_clear()
            .env("PATH", cwd.join("empty-bin"))
            .env("USERPROFILE", cwd.join("home"))
            .current_dir(cwd);
        if let Some(local) = local {
            command.env("LOCALAPPDATA", local);
        }
        if let Some(path) = override_path {
            command.env("OAH_SCRATCH_DIR", path);
        }
        command.args(["doctor", "--json"]);
        command.output().unwrap()
    }

    #[test]
    fn ordinary_report_returns_empty_for_missing_local_app_data_without_creating_it() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture
            .path()
            .join("new-home")
            .join("AppData")
            .join("Local");
        let expected = local.join("oah").join("scratch");
        let output = doctor(fixture.path(), Some(local.as_os_str()), None);
        let report = report(&output, 1);
        assert_eq!(report["scratch"]["base"], expected.display().to_string());
        assert_eq!(report["scratch"]["exists"], false);
        assert_eq!(report["scratch"]["count"], 0);
        assert_eq!(report["scratch"]["bytes"], 0);
        assert_eq!(report["scratch"]["unreadable"], 0);
        assert!(report["scratch"]["error"].is_null());
        assert!(report["scratch"]["reason"].is_null());
        assert_eq!(report["tools"].as_array().unwrap().len(), 13);
        assert!(output.stderr.is_empty());
        assert!(!output.stdout.is_empty());
        assert!(output.stdout.starts_with(b"{"));
        assert!(!local.exists());
    }

    #[test]
    fn ordinary_report_counts_existing_files_and_unset_local_app_data_is_unavailable() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture.path().join("Local");
        let scratch = local.join("oah").join("scratch");
        fs::create_dir_all(&scratch).unwrap();
        fs::write(scratch.join("leftover"), b"data").unwrap();
        let output = doctor(fixture.path(), Some(local.as_os_str()), None);
        let existing = report(&output, 1);
        assert_eq!(existing["scratch"]["base"], scratch.display().to_string());
        assert_eq!(existing["scratch"]["exists"], true);
        assert_eq!(existing["scratch"]["count"], 1);
        assert_eq!(existing["scratch"]["bytes"], 4);

        let unset = report(&doctor(fixture.path(), None, None), 1);
        assert_eq!(unset["scratch"]["base"], "%LOCALAPPDATA%\\oah\\scratch");
        assert_eq!(unset["scratch"]["error"], "OAH_SCRATCH_UNSAFE");
        assert_eq!(
            unset["scratch"]["reason"],
            "LOCALAPPDATA is not set to an absolute folder"
        );
        assert_eq!(unset["scratch"]["unreadable"], 1);
    }

    #[test]
    fn ordinary_report_keeps_explicit_override_refusal() {
        let relative = std::path::Path::new("relative");
        let fixture = tempfile::tempdir().unwrap();
        let output = doctor(fixture.path(), None, Some(relative));
        let report = report(&output, 1);
        assert_eq!(report["scratch"]["error"], "OAH_SCRATCH_UNSAFE");
        assert_eq!(report["scratch"]["unreadable"], 1);
    }

    #[test]
    fn ordinary_report_preserves_absolute_explicit_override() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture.path().join("Local");
        let selected = fixture.path().join("selected");
        fs::create_dir_all(&selected).unwrap();
        fs::write(selected.join("leftover"), b"x").unwrap();
        let output = doctor(fixture.path(), Some(local.as_os_str()), Some(&selected));
        let report = report(&output, 1);
        assert_eq!(report["scratch"]["base"], selected.display().to_string());
        assert_eq!(report["scratch"]["exists"], true);
        assert_eq!(report["scratch"]["count"], 1);
        assert_eq!(report["scratch"]["bytes"], 1);
    }

    #[test]
    fn ordinary_report_returns_placeholder_for_empty_local_app_data() {
        let fixture = tempfile::tempdir().unwrap();
        let output = doctor(fixture.path(), Some(std::ffi::OsStr::new("")), None);
        let report = report(&output, 1);
        assert_eq!(report["scratch"]["base"], "%LOCALAPPDATA%\\oah\\scratch");
        assert_eq!(report["scratch"]["error"], "OAH_SCRATCH_UNSAFE");
        assert_eq!(
            report["scratch"]["reason"],
            "LOCALAPPDATA is not set to an absolute folder"
        );
        assert_eq!(report["scratch"]["unreadable"], 1);
    }

    #[test]
    fn ordinary_report_refuses_relative_local_app_data() {
        let fixture = tempfile::tempdir().unwrap();
        let output = doctor(fixture.path(), Some(std::ffi::OsStr::new("relative")), None);
        let report = report(&output, 1);
        assert_eq!(report["scratch"]["base"], "%LOCALAPPDATA%\\oah\\scratch");
        assert_eq!(report["scratch"]["error"], "OAH_SCRATCH_UNSAFE");
        assert_eq!(
            report["scratch"]["reason"],
            "LOCALAPPDATA is not set to an absolute folder"
        );
        assert_eq!(report["scratch"]["unreadable"], 1);
    }
}
