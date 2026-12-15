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
