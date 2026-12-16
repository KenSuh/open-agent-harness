#![cfg(unix)]

use oah_core::paths::Env;
use oah_core::toolupdate::start_after_finish;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

#[test]
fn finish_launcher_gates_and_spawns_a_detached_native_cli_with_the_selected_state() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let home = root.join("home");
    let state = root.join("legacy state");
    let bin = root.join("bin");
    let executable = bin.join("fake-oah");
    let trace = root.join("child");
    let env = Env::new(&root)
        .unwrap()
        .with("HOME", &home)
        .with("PATH", &bin)
        .with("TRACE", &trace);
    fs::create_dir(&bin).unwrap();
    fs::create_dir(&home).unwrap();
    fs::create_dir(root.join(".oah")).unwrap();
    let settings = root.join(".oah/config.toml");
    let mut lines = Vec::new();

    fs::write(&settings, "[updates]\nafter_finish = false\n").unwrap();
    assert!(!start_after_finish(
        &executable,
        &root,
        &state,
        &home,
        &env,
        |line| lines.push(line.to_owned())
    ));
    fs::write(&settings, "[updates]\nafter_finish = true\n").unwrap();
    let worker = env.clone().with("OAH_WORKER", "1");
    assert!(!start_after_finish(
        &executable,
        &root,
        &state,
        &home,
        &worker,
        |line| lines.push(line.to_owned())
    ));
    let run = state.join("runs/task/r20260101T010101Z-0123abcd");
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("result.json"), r#"{"status":"running"}"#).unwrap();
    assert!(!start_after_finish(
        &executable,
        &root,
        &state,
        &home,
        &env,
        |line| lines.push(line.to_owned())
    ));
    assert!(lines.is_empty());
    fs::write(run.join("result.json"), r#"{"status":"finished"}"#).unwrap();
    assert!(!start_after_finish(
        &executable,
        &root,
        &state,
        &home,
        &env,
        |line| lines.push(line.to_owned())
    ));
    assert_eq!(
        lines.pop().unwrap(),
        "OAH_UPDATE_SKIPPED: the background update pass could not start (FileNotFoundError); run oah update to update now",
    );
    assert!(!home.join(".oah").exists());

    fs::write(
        &executable,
        r#"#!/bin/sh
printf '%s\n' "$PWD" "$OAH_STATE_DIR" "$@" > "$TRACE"
printf 'done\n' >> "$TRACE"
"#,
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(start_after_finish(
        &executable,
        &root,
        std::path::Path::new("legacy state"),
        &home,
        &env,
        |line| lines.push(line.to_owned()),
    ));
    assert_eq!(
        lines,
        ["OAH_UPDATE_STARTED: checking for tool updates in the background; see oah update status"]
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let contents = fs::read_to_string(&trace).unwrap_or_default();
        if contents.ends_with("done\n") {
            assert_eq!(
                contents,
                format!(
                    "{}\n{}\nupdate\n--after-finish\n--repo\n{}\ndone\n",
                    root.display(),
                    state.display(),
                    root.display(),
                )
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "detached fixture did not complete"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
