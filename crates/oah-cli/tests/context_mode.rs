use serde_json::Value;
use std::fs;
use std::process::Command;

fn oah_bin() -> &'static str {
    env!("CARGO_BIN_EXE_oah")
}

#[test]
fn cli_context_mode_opt_in_dry_run_apply_and_remove() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();

    // 1. status --json reports not-configured across all 3 engines and Option A policy.
    let out = Command::new(oah_bin())
        .args(["context-mode", "status", "--json"])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let status: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status["server"], "context-mode");
    assert_eq!(status["recommended_version"], "2.2.20");
    assert_eq!(status["license"], "Elastic-2.0");
    assert_eq!(status["policy"]["pre_tool_use_hooks"], false);
    assert_eq!(status["policy"]["url_fetch_enabled"], false);
    assert_eq!(status["policy"]["preserve_evidence_raw_output"], true);
    assert_eq!(status["policy"]["setup_command_allowed"], false);

    // 2. on --dry-run --json plans 3 adds without writing any file.
    let dry = Command::new(oah_bin())
        .args(["context-mode", "on", "--dry-run", "--json"])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .output()
        .unwrap();
    assert!(dry.status.success());
    let dry_json: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["applied"], false);
    assert!(!home.join(".claude.json").exists());
    assert!(!home.join(".codex/config.toml").exists());
    assert!(!home.join(".gemini/config/mcp_config.json").exists());

    // 3. on --json without --yes refuses with OAH_CONTEXT_MODE_CONSENT and writes nothing.
    let refused = Command::new(oah_bin())
        .args(["context-mode", "on", "--json"])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    let refused_json: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(refused_json["error"]["code"], "OAH_CONTEXT_MODE_CONSENT");
    assert!(!home.join(".claude.json").exists());

    // 4. on --yes --json writes all 3 configs and never creates PreToolUse hooks.
    let apply = Command::new(oah_bin())
        .args(["context-mode", "on", "--yes", "--json"])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .output()
        .unwrap();
    assert!(
        apply.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&apply.stderr)
    );
    let apply_json: Value = serde_json::from_slice(&apply.stdout).unwrap();
    assert_eq!(apply_json["applied"], true);
    assert!(home.join(".claude.json").is_file());
    assert!(home.join(".codex/config.toml").is_file());
    assert!(home.join(".gemini/config/mcp_config.json").is_file());
    assert!(!home.join(".claude/settings.json").exists());

    // 5. off --yes --json cleanly removes all 3 entries.
    let remove = Command::new(oah_bin())
        .args(["context-mode", "off", "--yes", "--json"])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .output()
        .unwrap();
    assert!(remove.status.success());
    let claude_text = fs::read_to_string(home.join(".claude.json")).unwrap();
    assert!(!claude_text.contains("context-mode"));
    let codex_text = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(!codex_text.contains("context-mode"));
    let agy_text = fs::read_to_string(home.join(".gemini/config/mcp_config.json")).unwrap();
    assert!(!agy_text.contains("context-mode"));
}
