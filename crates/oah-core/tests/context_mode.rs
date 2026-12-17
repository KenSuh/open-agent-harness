use oah_core::capabilities::{self, Engine as CapEngine, Settings as CapSettings};
use oah_core::context_mode::{
    self, Engine, RegistrationState, apply_plan, find_cli, plan_configure, plan_remove,
    probe_stdio, status,
};
use oah_core::paths::Env;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

fn isolated_env(root: &Path) -> Env {
    Env::new(root)
        .unwrap()
        .with("HOME", root)
        .with("USERPROFILE", root)
}

#[test]
fn option_a_registration_is_detected_by_capabilities_and_preserves_existing_configs() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&project).unwrap();

    // Pre-populate existing personal configs across all 3 engines.
    fs::write(
        home.join(".claude.json"),
        serde_json::to_string_pretty(&json!({
            "theme": "solarized",
            "mcpServers": {
                "context7": {
                    "type": "stdio",
                    "command": "npx",
                    "args": ["-y", "@upstash/context7-mcp@4.9.7"],
                    "env": {}
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::create_dir_all(home.join(".codex")).unwrap();
    fs::write(
        home.join(".codex/config.toml"),
        "# keep me\n[mcp_servers.context7]\ncommand = \"npx\"\nargs = [\"-y\", \"@upstash/context7-mcp@4.9.7\"]\n",
    )
    .unwrap();
    fs::create_dir_all(home.join(".gemini/config")).unwrap();
    fs::write(
        home.join(".gemini/config/mcp_config.json"),
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "aside": {
                    "command": "aside",
                    "args": ["mcp"],
                    "disabled": false
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let env = isolated_env(&home);
    let plan = plan_configure(&env, &Engine::ALL).unwrap();
    assert!(!plan.is_empty());
    apply_plan(&plan).unwrap();

    // Verify capabilities::child (configured::read) detects mcp:context-mode/* for Claude and Codex
    // alongside the preserved context7 server.
    let now = SystemTime::now();
    let claude_inv = capabilities::child(
        CapEngine::Claude,
        &project,
        &env,
        &home,
        now,
        &CapSettings::default(),
    );
    let claude_ids: Vec<_> = claude_inv.entries.iter().map(|e| e.id.as_str()).collect();
    assert!(claude_ids.contains(&"mcp:context-mode/*"), "{claude_ids:?}");
    assert!(claude_ids.contains(&"mcp:context7/*"), "{claude_ids:?}");

    let codex_inv = capabilities::child(
        CapEngine::Codex,
        &project,
        &env,
        &home,
        now,
        &CapSettings::default(),
    );
    let codex_ids: Vec<_> = codex_inv.entries.iter().map(|e| e.id.as_str()).collect();
    assert!(codex_ids.contains(&"mcp:context-mode/*"), "{codex_ids:?}");
    assert!(codex_ids.contains(&"mcp:context7/*"), "{codex_ids:?}");

    // Verify Antigravity config preserved aside and added context-mode.
    let agy: Value = serde_json::from_str(
        &fs::read_to_string(home.join(".gemini/config/mcp_config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(agy["mcpServers"]["aside"]["command"], "aside");
    assert_eq!(agy["mcpServers"]["context-mode"]["disabled"], false);
    assert_eq!(
        agy["mcpServers"]["context-mode"]["args"],
        json!(["server", "--agent", "gemini"])
    );

    // Strictly assert PreToolUse hooks were never installed.
    assert!(!home.join(".claude/settings.json").exists());
    assert!(!project.join(".claude/settings.json").exists());
    assert!(!project.join(".claude/settings.local.json").exists());

    let current = status(&env).unwrap();
    assert!(!current.policy.pre_tool_use_hooks);
    assert!(!current.policy.url_fetch_enabled);
    assert!(current.policy.preserve_evidence_raw_output);
    assert!(!current.policy.setup_command_allowed);
    assert!(!current.pre_tool_use_hook_detected);
    assert!(
        current
            .engines
            .iter()
            .all(|e| e.state == RegistrationState::Configured)
    );

    // Remove and verify preservation of existing entries.
    let remove = plan_remove(&env, &Engine::ALL).unwrap();
    apply_plan(&remove).unwrap();

    let claude_after = capabilities::child(
        CapEngine::Claude,
        &project,
        &env,
        &home,
        now,
        &CapSettings::default(),
    );
    let claude_after_ids: Vec<_> = claude_after.entries.iter().map(|e| e.id.as_str()).collect();
    assert!(!claude_after_ids.contains(&"mcp:context-mode/*"));
    assert!(claude_after_ids.contains(&"mcp:context7/*"));

    let codex_after = capabilities::child(
        CapEngine::Codex,
        &project,
        &env,
        &home,
        now,
        &CapSettings::default(),
    );
    let codex_after_ids: Vec<_> = codex_after.entries.iter().map(|e| e.id.as_str()).collect();
    assert!(!codex_after_ids.contains(&"mcp:context-mode/*"));
    assert!(codex_after_ids.contains(&"mcp:context7/*"));
}

#[test]
fn custom_config_dir_overrides_are_respected() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let claude_dir = dir.path().join("custom-claude");
    let codex_dir = dir.path().join("custom-codex");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&claude_dir).unwrap();
    fs::create_dir_all(&codex_dir).unwrap();

    let env = isolated_env(&home)
        .with("CLAUDE_CONFIG_DIR", &claude_dir)
        .with("CODEX_HOME", &codex_dir);

    let plan = plan_configure(&env, &[Engine::Claude, Engine::Codex]).unwrap();
    apply_plan(&plan).unwrap();

    assert!(claude_dir.join(".claude.json").is_file());
    assert!(codex_dir.join("config.toml").is_file());
    assert!(!home.join(".claude.json").exists());
    assert!(!home.join(".codex/config.toml").exists());
    assert!(!claude_dir.join("settings.json").exists());
}

#[test]
fn live_stdio_probe_when_context_mode_is_installed() {
    let env = Env::from_process().unwrap();
    let Some(binary) = find_cli(&env) else {
        // CI environments without npm global context-mode skip the live probe cleanly.
        return;
    };
    let result = probe_stdio(&binary, Engine::Codex, Duration::from_secs(15)).unwrap();
    assert_eq!(result.server_name, context_mode::SERVER_NAME);
    assert!(
        result.tools.iter().any(|t| t == "ctx_batch"),
        "expected ctx_batch in {:?}",
        result.tools
    );
    assert!(
        result.tools.iter().any(|t| t == "ctx_search"),
        "expected ctx_search in {:?}",
        result.tools
    );
}
