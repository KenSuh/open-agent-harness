#![cfg(unix)]

use oah_core::config::ProjectConfig;
use oah_core::rules::{RulesSnapshot, SyncInput, plan_sync};
use serde_json::{Value, json};
use std::fs;
use std::process::Command;

#[test]
fn explicit_check_language_previews_drift_in_both_directions_without_writing() {
    let machine = tempfile::tempdir().unwrap();
    let home = machine.path().join("home");
    let bin = machine.path().join("bin");
    let root = machine.path().join("project");
    for path in [&home, &bin, &root] {
        fs::create_dir(path).unwrap();
    }
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|folder| folder.join("git"))
        .find(|path| path.is_file())
        .expect("git is on PATH");
    std::os::unix::fs::symlink(git, bin.join("git")).unwrap();
    let oah = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_oah"))
            .env_clear()
            .env("PATH", &bin)
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", machine.path())
            .current_dir(&root)
            .arg("rules")
            .args(args)
            .output()
            .unwrap()
    };

    let config = ProjectConfig::read(&root.join(".oah/config.toml")).unwrap();
    let snapshot = RulesSnapshot::read(&root, &[]).unwrap();
    for (current, other) in [("en", "ko"), ("ko", "en")] {
        let plan = plan_sync(
            &snapshot,
            &SyncInput {
                config: &config,
                always: &[],
                lang: Some(current),
            },
        )
        .unwrap();
        let agents = &plan.rules.agents_after;
        let claude = &plan.rules.claude_after;
        fs::write(root.join("AGENTS.md"), agents).unwrap();
        fs::write(root.join("CLAUDE.md"), claude).unwrap();

        for args in [&["check"][..], &["check", "--lang", current]] {
            let out = oah(args);
            assert_eq!(out.status.code(), Some(0), "{out:?}");
            assert_eq!(out.stdout, b"Rules: in sync\n");
            assert!(out.stderr.is_empty());
        }
        let out = oah(&["check", "--lang", other, "--json"]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stderr.is_empty());
        let state: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            state,
            json!({
                "synced": false,
                "error": null,
                "drift": [{
                    "code": "OAH_RULES_DRIFT",
                    "path": "AGENTS.md",
                    "message": format!("the managed block in AGENTS.md is missing or differs from the {other} template plus .oah/rules.local.md"),
                }],
                "writes": [{"path": "AGENTS.md", "action": "replace-block"}],
            })
        );
        let out = oah(&["check", "--lang", "fr"]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("possible values: en, ko"));
        assert_eq!(oah(&["sync", "--lang", other]).status.code(), Some(2));

        assert_eq!(fs::read(root.join("AGENTS.md")).unwrap(), *agents);
        assert_eq!(fs::read(root.join("CLAUDE.md")).unwrap(), *claude);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
    }
}
