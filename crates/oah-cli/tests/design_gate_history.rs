use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use oah_core::fsx::Fingerprint;

const PAGE: &[u8] = b"{\r\n \"version\": 1, \"ledgers\": {},\r\n \"design_history\": [{\"id\":\"G1\",\"kind\":\"run\"}]\r\n}\r\n ";
const DIGEST: &str = "34c82c77ededcea257318e8dc53341f9e039d849ab8ff48a01702e4fc714d32c";

struct Fixture {
    home: tempfile::TempDir,
    repo: PathBuf,
    state: PathBuf,
    live: PathBuf,
    page: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("fixture repo");
        let state = home.path().join("fixture state");
        fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        let folder = state.join("gates/sample");
        let live = folder.join("bindings.json");
        let page = folder.join("design-history").join(format!("{DIGEST}.json"));
        Self {
            home,
            repo,
            state,
            live,
            page,
        }
    }

    fn write_page(&self) {
        assert_eq!(Fingerprint::of(PAGE).to_hex(), DIGEST);
        fs::create_dir_all(self.page.parent().unwrap()).unwrap();
        fs::write(&self.page, PAGE).unwrap();
    }

    fn run(&self, suffix: &[&str], worker: bool) -> Output {
        Command::new(env!("CARGO_BIN_EXE_oah"))
            .args(["design", "task", "sample"])
            .args(suffix)
            .current_dir(&self.repo)
            .env("HOME", self.home.path())
            .env("USERPROFILE", self.home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.path().join("empty-config"))
            .env("OAH_WORKER", if worker { "1" } else { "0" })
            .env("OAH_STATE_DIR", &self.state)
            .env(
                "OPEN_AGENT_HARNESS_PYTHON",
                self.home.path().join("missing-python"),
            )
            .env_remove("_OAH_PYTHON_HANDOFF")
            .output()
            .unwrap()
    }

    fn restore(&self, expected: &str, worker: bool) -> Output {
        self.run(
            &[
                "--restore-gate-history",
                DIGEST,
                "--expect-current",
                expected,
            ],
            worker,
        )
    }
}

fn refused(output: Output, message: &str) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(message),
        "{output:?}"
    );
}

#[test]
fn gate_history_reads_without_python_or_state_writes() {
    let fixture = Fixture::new();
    let empty = fixture.run(&["--gate-history", "--json", "--check"], true);
    assert!(empty.status.success(), "{empty:?}");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&empty.stdout).unwrap(),
        serde_json::json!({"page": "live", "history": [], "archive_head": null})
    );
    assert!(!fixture.state.exists());

    fixture.write_page();
    let output = fixture.run(&["--gate-history", "--page", DIGEST, "--json"], false);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::json!({"page": DIGEST, "history": [{"id": "G1", "kind": "run"}], "archive_head": null, "ledgers": {}})
    );
    assert_eq!(fs::read(&fixture.page).unwrap(), PAGE);
    assert!(!fixture.live.exists());
    assert!(!fixture.state.join(".lock").exists());
}

#[test]
fn restore_preserves_exact_archive_bytes_and_refusals_create_no_state() {
    let fixture = Fixture::new();
    fixture.write_page();
    refused(fixture.restore("absent", true), "OAH_DESIGN_WORKER_REFUSED");
    refused(
        fixture.restore(DIGEST, false),
        "the live gate file is absent",
    );
    assert!(!fixture.state.join(".lock").exists());
    assert!(!fixture.live.exists());

    let output = fixture.restore("absent", false);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(&fixture.live).unwrap(), PAGE);
    let damaged = b"incomplete JSON\r\n";
    fs::write(&fixture.live, damaged).unwrap();
    refused(fixture.restore(DIGEST, false), "nothing was changed");
    assert_eq!(fs::read(&fixture.live).unwrap(), damaged);
    let output = fixture.restore(&Fingerprint::of(damaged).to_hex(), false);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(&fixture.live).unwrap(), PAGE);
    assert_eq!(fs::read(&fixture.page).unwrap(), PAGE);
    assert_eq!(
        fs::read_dir(fixture.live.parent().unwrap())
            .unwrap()
            .count(),
        2
    );
}

#[test]
fn native_history_bounds_live_reads_and_restore_comparisons() {
    let fixture = Fixture::new();
    fixture.write_page();
    let bounded = [b"{}".as_slice(), &vec![b' '; 1024 * 1024 - 2]].concat();
    fs::write(&fixture.live, &bounded).unwrap();
    assert!(fixture.run(&["--gate-history"], false).status.success());
    let oversized = [bounded, vec![b' ']].concat();
    fs::write(&fixture.live, &oversized).unwrap();
    refused(
        fixture.run(&["--gate-history"], false),
        "OAH_GATES_CURRENT_TOO_LARGE",
    );
    refused(
        fixture.restore(&Fingerprint::of(&oversized).to_hex(), false),
        "OAH_GATES_CURRENT_TOO_LARGE",
    );
    assert_eq!(fs::read(&fixture.live).unwrap(), oversized);
    assert!(!fixture.state.join(".lock").exists());
}

#[test]
fn native_history_refuses_nonregular_state_paths_and_nonstandard_json() {
    let fixture = Fixture::new();
    fixture.write_page();
    fs::create_dir(&fixture.live).unwrap();
    refused(fixture.run(&["--gate-history"], false), "OAH_STATE_IO");
    refused(fixture.restore("absent", false), "OAH_STATE_IO");
    fs::remove_dir(&fixture.live).unwrap();

    let nonstandard = b"{\"ignored\":NaN}";
    let digest = Fingerprint::of(nonstandard).to_hex();
    fs::write(
        fixture.page.with_file_name(format!("{digest}.json")),
        nonstandard,
    )
    .unwrap();
    refused(
        fixture.run(&["--gate-history", "--page", &digest], false),
        "JSONDecodeError",
    );
    refused(
        fixture.run(
            &[
                "--restore-gate-history",
                &digest,
                "--expect-current",
                "absent",
            ],
            false,
        ),
        "JSONDecodeError",
    );
    assert!(!fixture.state.join(".lock").exists());
    assert!(!fixture.live.exists());
}

#[cfg(unix)]
#[test]
fn native_history_refuses_redirected_archive_and_live_paths() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    fixture.write_page();
    let outside = fixture.home.path().join("outside.json");
    fs::write(&outside, PAGE).unwrap();

    fs::remove_file(&fixture.page).unwrap();
    symlink(&outside, &fixture.page).unwrap();
    refused(
        fixture.run(&["--gate-history", "--page", DIGEST], false),
        "OAH_STATE_IO",
    );
    refused(fixture.restore("absent", false), "OAH_STATE_IO");
    fs::remove_file(&fixture.page).unwrap();
    fixture.write_page();

    symlink(&outside, &fixture.live).unwrap();
    refused(fixture.run(&["--gate-history"], false), "OAH_STATE_IO");
    refused(fixture.restore(DIGEST, false), "OAH_STATE_IO");
    assert!(fs::symlink_metadata(&fixture.live).unwrap().is_symlink());
    assert_eq!(fs::read(&outside).unwrap(), PAGE);
    assert!(!fixture.state.join(".lock").exists());
}
