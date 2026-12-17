#![cfg(unix)]

use oah_core::config::ProjectConfig;
use oah_core::rules::thin::MDC_TEXT;
use oah_core::rules::{BEGIN, END, RulesSnapshot, SyncInput, plan_sync};
use serde_json::{Value, json};
use std::fs;
use std::process::Command;

#[test]
fn explicit_language_preview_and_sync_agree_and_preserve_user_bytes() {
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
            .env("OPEN_AGENT_HARNESS_PYTHON", home.join("missing-python"))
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
    let agents_path = root.join("AGENTS.md");
    fs::create_dir_all(root.join(".cursor/rules")).unwrap();
    fs::write(root.join(".cursor/rules/oah.mdc"), MDC_TEXT).unwrap();
    fs::write(root.join("user.txt"), b"unmanaged\xff").unwrap();
    for (current, other, eol) in [("en", "ko", "\n"), ("ko", "en", "\r\n")] {
        let plan = plan_sync(
            &snapshot,
            &SyncInput {
                config: &config,
                always: &[],
                lang: Some(current),
            },
        )
        .unwrap();
        let prefix = format!("# User notes{eol}Keep this \t {eol}");
        let tail = format!("{eol}User tail without a final newline\t ");
        let original_block = std::str::from_utf8(&plan.rules.agents_after)
            .unwrap()
            .trim_end_matches('\n')
            .replace('\n', eol);
        let agents = format!("{prefix}{original_block}{tail}");
        let claude = format!("# Claude notes{eol}  @AGENTS.md  {eol}Keep this too");
        fs::write(&agents_path, &agents).unwrap();
        fs::write(root.join("CLAUDE.md"), &claude).unwrap();

        for args in [
            &["check", "--json"][..],
            &["check", "--lang", current, "--json"],
        ] {
            let out = oah(args);
            assert_eq!(out.status.code(), Some(0), "{out:?}");
            assert_eq!(
                serde_json::from_slice::<Value>(&out.stdout).unwrap()["synced"],
                true
            );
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
        for verb in ["check", "sync"] {
            let out = oah(&[verb, "--lang", "fr", "--json"]);
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            assert!(out.stdout.is_empty());
            assert!(String::from_utf8_lossy(&out.stderr).contains("possible values: en, ko"));
        }
        assert_eq!(fs::read(&agents_path).unwrap(), agents.as_bytes());

        let out = oah(&["sync", "--lang", other, "--json"]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert!(out.stderr.is_empty());
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            result,
            json!({
                "synced": true,
                "written": [{"path": "AGENTS.md", "action": "replace-block", "status": "done"}],
                "error": null,
            })
        );

        let synced = fs::read_to_string(&agents_path).unwrap();
        let block = synced
            .strip_prefix(&prefix)
            .unwrap()
            .strip_suffix(&tail)
            .unwrap();
        assert!(block.starts_with(&format!("{BEGIN}{eol}<!-- oah rules lang={other};")));
        assert!(block.ends_with(&format!("{eol}{END}")));
        assert!(!block.replace(eol, "").contains(['\r', '\n']));
        let written_at = fs::metadata(&agents_path).unwrap().modified().unwrap();
        for args in [
            &["check", "--json"][..],
            &["check", "--lang", other, "--json"],
        ] {
            let out = oah(args);
            assert_eq!(out.status.code(), Some(0), "{out:?}");
            assert_eq!(
                serde_json::from_slice::<Value>(&out.stdout).unwrap()["synced"],
                true
            );
        }
        let out = oah(&["sync", "--lang", other, "--json"]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap()["written"],
            json!([])
        );
        assert_eq!(
            fs::metadata(&agents_path).unwrap().modified().unwrap(),
            written_at
        );

        assert_eq!(fs::read(&agents_path).unwrap(), synced.as_bytes());
        assert_eq!(fs::read(root.join("CLAUDE.md")).unwrap(), claude.as_bytes());
        assert_eq!(
            fs::read(root.join(".cursor/rules/oah.mdc")).unwrap(),
            MDC_TEXT.as_bytes()
        );
        assert_eq!(fs::read(root.join("user.txt")).unwrap(), b"unmanaged\xff");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 4);
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
    }
}
