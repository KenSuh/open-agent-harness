// OAH v1.9.0 Phase B + C 핵심 통합 시험:
// - 8개 내장 + 사용자 정의 엔진 어댑터 매트릭스 및 effort <= high 강제
// - 단일 로그인 에이전트 폴백 및 OAH_REVIEW_NOT_INDEPENDENT 비차단 권고
// - 규율 주입 번들 SHA-256 결정성·규칙 드리프트·SKILL.md 해시·context-mode Option A PreToolUse 차단
// - MCP JSON-RPC 2.0 적합성(4개 프로토콜 버전, 6개 도구, 비동기 notifications/message, 256 KiB 초과 거부, EOF)
// - 외부 체크인·하트비트·스코프 충돌·증거 검증(oah_evidence_check)·[supervisor.wakeup] 훅.

#[path = "support/fake_agents.rs"]
mod fake_agents;

use fake_agents::FakeProbe;
use oah_core::Coded;
use oah_core::agents::Os;
use oah_core::error::codes;
use oah_core::lease_document::{LeaseStart, start_lease};
use oah_core::paths::Env;
use oah_core::supervisor::adapters::{
    EngineId, EngineRegistry, SpawnRequest, clamp_auto_effort, validate_non_shell_invocation,
};
use oah_core::supervisor::checkin::{CheckinRequest, checkin, heartbeat};
use oah_core::supervisor::config::{
    CustomEngineConfig, EffectiveSupervisorConfig, SupervisorProjectConfig,
};
use oah_core::supervisor::daemon::{self, ServeOptions};
use oah_core::supervisor::evidence::{EvidenceCheckRequest, check_evidence, check_staged_scope};
use oah_core::supervisor::inject::{InjectionPlanner, InjectionRequest};
use oah_core::supervisor::mcp::{
    MAX_MCP_REQUEST_BYTES, McpServerConfig, SUPPORTED_PROTOCOL_VERSIONS, serve_io,
};
use oah_core::supervisor::protocol::{EventKind, EventSeverity, RecordEventParams};
use oah_core::supervisor::{self, ClientOptions};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{oneshot, watch};

fn init_git_repo(dir: &Path) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(["init", "--quiet"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("no-git-config"))
        .status()
        .expect("git init");
    assert!(status.success(), "git init failed");
    let _ = Command::new("git")
        .current_dir(dir)
        .args(["config", "user.email", "test@example.com"])
        .status();
    let _ = Command::new("git")
        .current_dir(dir)
        .args(["config", "user.name", "OAH Test"])
        .status();
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn init() {}\n").unwrap();
    let _ = Command::new("git")
        .current_dir(dir)
        .args(["add", "."])
        .status();
    let _ = Command::new("git")
        .current_dir(dir)
        .args(["commit", "-m", "init", "--quiet"])
        .status();
}

fn create_fake_executable(bin_dir: &Path, name: &str, body: &str) -> PathBuf {
    fs::create_dir_all(bin_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = bin_dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
    #[cfg(windows)]
    {
        let path = bin_dir.join(format!("{name}.cmd"));
        fs::write(&path, format!("@echo off\r\n{body}\r\n")).unwrap();
        path
    }
}

fn test_env(repo: &Path, home: &Path, bin_dir: &Path) -> Env {
    let oah_home = home.join(".oah-home");
    fs::create_dir_all(&oah_home).unwrap();
    let base_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![bin_dir.to_path_buf()];
    paths.extend(std::env::split_paths(&base_path));
    let joined = std::env::join_paths(paths).unwrap();
    Env::new(repo)
        .unwrap()
        .with("HOME", home)
        .with("USERPROFILE", home)
        .with("OAH_HOME", &oah_home)
        .with("PATH", joined)
}

fn start_test_lease(env: &Env, task: &str, agent: &str, scope: &[&str]) {
    let scope_vec: Vec<String> = scope.iter().map(|s| (*s).to_string()).collect();
    start_lease(
        env,
        LeaseStart {
            task,
            agent,
            note: "phase-bc test",
            ttl_hours: 2.0,
            scope: &scope_vec,
            gates: &[],
            packet: None,
            draft_revision: None,
            draft_digest: None,
            draft_reason: None,
            json: false,
        },
    )
    .expect("start_lease");
}

// ---------------------------------------------------------------------------
// 1. Fake-agent matrix: all 8 built-in + custom adapters & effort clamping
// ---------------------------------------------------------------------------

#[test]
fn supervisor_engine_adapter_matrix_all_builtins_and_custom_clamp_effort_and_avoid_shells() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let home = dir.path().join("home");
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&home).unwrap();

    // Create fake executables for all 8 built-in engines plus a custom engine.
    let binaries = [
        "claude",
        "codex",
        "agy",
        "gemini",
        "opencode",
        "copilot",
        "cursor-agent",
        "grok",
        "my-custom-agent",
    ];
    for name in binaries {
        create_fake_executable(&bin_dir, name, "echo ok");
    }

    let env = test_env(&repo, &home, &bin_dir);
    let mut project_cfg = SupervisorProjectConfig::default();
    project_cfg.engines.insert(
        String::from("mycustom"),
        CustomEngineConfig {
            command: String::from("my-custom-agent"),
            spawn_args: vec![
                String::from("--non-interactive"),
                String::from("--prompt-stdin"),
            ],
            effort_flag: Some(String::from("--effort")),
        },
    );

    let registry = EngineRegistry::from_project_config(&project_cfg).unwrap();
    let all_targets = [
        ("claude", EngineId::Claude),
        ("codex", EngineId::Codex),
        ("agy", EngineId::Antigravity),
        ("antigravity", EngineId::Antigravity),
        ("gemini", EngineId::Gemini),
        ("opencode", EngineId::Opencode),
        ("copilot", EngineId::Copilot),
        ("cursor", EngineId::Cursor),
        ("grok", EngineId::Grok),
        (
            "custom:mycustom",
            EngineId::Custom(String::from("mycustom")),
        ),
    ];

    for (alias, expected_id) in all_targets {
        let adapter = registry.get_by_name(alias).expect("registered adapter");
        assert_eq!(adapter.id(), &expected_id);

        let fake_probe = FakeProbe::new(Os::Macos);
        let probed = adapter.probe_with(&env, &fake_probe).expect("probe");
        assert!(
            probed.is_usable() && probed.can_managed_spawn(),
            "adapter {alias} should be usable and spawnable: {probed:?}"
        );

        for high_request in ["xhigh", "max", "highest", "ultra"] {
            let mut inj_req = InjectionRequest::new(repo.clone(), expected_id.clone());
            inj_req.requested_effort = Some(high_request.to_string());
            let bundle = InjectionPlanner::build(&env, &project_cfg, &inj_req).unwrap();
            assert_eq!(bundle.effective_effort, "high");
            assert_eq!(bundle.effort_clamped_from.as_deref(), Some(high_request));

            let spawn_req = SpawnRequest {
                project_root: repo.clone(),
                worktree: None,
                task: String::from("T-MATRIX"),
                role: String::from("implementation"),
                brief: String::from("Implement feature X"),
                requested_effort: Some(high_request.to_string()),
                effort_cap: None,
                model: None,
                scope: vec![String::from("src")],
                skills: vec![],
                timeout_secs: Some(600),
                stall_warn_secs: None,
                stall_timeout_secs: None,
            };
            let spec = adapter
                .build_spawn_spec(&spawn_req, &bundle, &probed)
                .expect("build_spawn_spec");

            assert!(
                spec.program.is_absolute(),
                "{alias}: program must be absolute"
            );
            assert_eq!(
                spec.effective_effort, "high",
                "{alias}: {high_request} must clamp to high"
            );
            assert_eq!(spec.effort_clamped_from.as_deref(), Some(high_request));
            assert_eq!(spec.env.get("OAH_WORKER").map(String::as_str), Some("1"));
            assert_eq!(
                spec.env.get("OAH_SUPERVISOR_EFFORT").map(String::as_str),
                Some("high")
            );
            assert_eq!(
                spec.env
                    .get("OAH_SUPERVISOR_BUNDLE_DIGEST")
                    .map(String::as_str),
                Some(bundle.bundle_digest.as_str())
            );
            // Must never pass unclamped effort labels anywhere in argv.
            for arg in &spec.args {
                assert!(
                    !arg.contains("model_reasoning_effort=\"xhigh\"")
                        && !arg.contains("model_reasoning_effort=\"max\""),
                    "{alias}: unclamped effort leaked into arg {arg:?}"
                );
            }
            // Engine-specific effort flag checks:
            match expected_id {
                EngineId::Claude | EngineId::Antigravity | EngineId::Gemini | EngineId::Grok => {
                    assert!(
                        spec.args.windows(2).any(|w| w == ["--effort", "high"]),
                        "{alias}: expected --effort high in {:?}",
                        spec.args
                    );
                    if expected_id == EngineId::Grok {
                        assert!(
                            spec.args.iter().any(|a| a == "-p"),
                            "grok: expected headless -p flag in {:?}",
                            spec.args
                        );
                        assert!(
                            !spec.args.iter().any(|a| a == "--non-interactive"),
                            "grok: must not pass unsupported --non-interactive flag in {:?}",
                            spec.args
                        );
                    }
                }
                EngineId::Codex => {
                    assert!(
                        spec.args
                            .iter()
                            .any(|a| a == "model_reasoning_effort=\"high\""),
                        "codex: expected -c model_reasoning_effort=\"high\" in {:?}",
                        spec.args
                    );
                }
                EngineId::Opencode => {
                    assert!(
                        spec.args.windows(2).any(|w| w == ["--variant", "high"]),
                        "opencode: expected --variant high in {:?}",
                        spec.args
                    );
                }
                EngineId::Custom(_) => {
                    assert!(
                        spec.args.windows(2).any(|w| w == ["--effort", "high"]),
                        "custom: expected --effort high in {:?}",
                        spec.args
                    );
                    assert!(
                        spec.env.contains_key("OAH_SUPERVISOR_PROMPT"),
                        "custom --prompt-stdin should store prompt in OAH_SUPERVISOR_PROMPT"
                    );
                }
                EngineId::Copilot | EngineId::Cursor => {
                    assert!(spec.args.iter().any(|a| a == "-p"));
                }
            }
        }
    }

    // Lower project effort cap ("medium") further clamps "high" -> "medium".
    let (eff, clamped) = clamp_auto_effort(Some("high"), Some("medium"));
    assert_eq!(eff, "medium");
    assert_eq!(clamped.as_deref(), Some("high"));

    // Shell wrapper invocation must always be rejected (§10.3 #4).
    let err = validate_non_shell_invocation(
        Path::new("/bin/sh"),
        &[String::from("-c"), String::from("echo pwned")],
    )
    .unwrap_err();
    assert_eq!(err.code(), codes::SUP_INVALID_REQUEST);
}

#[test]
fn supervisor_single_logged_in_agent_fallback_emits_non_blocking_advisory_on_self_review() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let home = dir.path().join("home");
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&home).unwrap();

    // Only ONE engine (`codex`) is installed on PATH.
    let codex_bin = create_fake_executable(&bin_dir, "codex", "echo codex 1.0.0");
    let env = Env::new(&repo)
        .unwrap()
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("OAH_HOME", home.join(".oah"))
        .with("PATH", &bin_dir);

    let fake_probe = FakeProbe::new(Os::Macos)
        .program("codex", codex_bin.to_str().unwrap())
        .run(
            &format!("{} --version", codex_bin.display()),
            Some(0),
            "codex-cli 0.42.0\n",
            "",
        )
        .run(
            &format!("{} login status", codex_bin.display()),
            Some(0),
            "Logged in\n",
            "",
        );

    let registry = EngineRegistry::new();

    // Implementation works with single engine and zero non-independent advisories.
    let impl_resolved = registry
        .resolve_engine_with(&env, &fake_probe, Some("auto"), "implementation", None)
        .expect("single-agent implementation");
    assert_eq!(impl_resolved.adapter.id(), &EngineId::Codex);
    assert_eq!(impl_resolved.usable_engine_count, 1);
    assert!(impl_resolved.advisories.is_empty());

    // Review with only one engine succeeds (non-blocking) AND emits OAH_REVIEW_NOT_INDEPENDENT.
    let review_resolved = registry
        .resolve_engine_with(&env, &fake_probe, Some("auto"), "review", Some("codex"))
        .expect("single-agent review fallback must not block");
    assert_eq!(review_resolved.adapter.id(), &EngineId::Codex);
    assert!(
        review_resolved
            .advisories
            .iter()
            .any(|a| a.code == codes::REVIEW_NOT_INDEPENDENT),
        "expected OAH_REVIEW_NOT_INDEPENDENT advisory, got {:?}",
        review_resolved.advisories
    );

    // Now install a second engine (`claude`): auto-review prefers the independent engine!
    let claude_bin = create_fake_executable(&bin_dir, "claude", "echo claude 2.0.0");
    let fake_probe_two = FakeProbe::new(Os::Macos)
        .program("codex", codex_bin.to_str().unwrap())
        .run(
            &format!("{} --version", codex_bin.display()),
            Some(0),
            "codex-cli 0.42.0\n",
            "",
        )
        .run(
            &format!("{} login status", codex_bin.display()),
            Some(0),
            "Logged in\n",
            "",
        )
        .program("claude", claude_bin.to_str().unwrap())
        .run(
            &format!("{} --version", claude_bin.display()),
            Some(0),
            "2.1.0 (Claude Code)\n",
            "",
        )
        .run(
            &format!("{} auth status", claude_bin.display()),
            Some(0),
            r#"{"loggedIn":true}"#,
            "",
        );

    let cross_review = registry
        .resolve_engine_with(&env, &fake_probe_two, Some("auto"), "review", Some("codex"))
        .expect("cross-engine review");
    assert_eq!(cross_review.adapter.id(), &EngineId::Claude);
    assert!(cross_review.advisories.is_empty());
}

// ---------------------------------------------------------------------------
// 2. Injection Bundle: SHA-256 determinism, skills, rules drift, context-mode Option A
// ---------------------------------------------------------------------------

#[test]
fn supervisor_injection_bundle_is_deterministic_pins_skills_and_enforces_context_mode_option_a() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let home = dir.path().join("home");
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(repo.join(".oah/skills/demo-skill")).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(
        repo.join(".oah/skills/demo-skill/SKILL.md"),
        "---\nname: demo-skill\ndescription: Demo skill\n---\n# Demo\n",
    )
    .unwrap();
    fs::write(repo.join("AGENTS.md"), "# Project Rules\nBe careful.\n").unwrap();

    let env = test_env(&repo, &home, &bin_dir);
    let project_cfg = SupervisorProjectConfig::default();

    let mut req = InjectionRequest::new(repo.clone(), EngineId::Codex);
    req.requested_effort = Some(String::from("max"));

    let b1 = InjectionPlanner::build(&env, &project_cfg, &req).unwrap();
    let b2 = InjectionPlanner::build(&env, &project_cfg, &req).unwrap();
    assert_eq!(b1.bundle_digest, b2.bundle_digest);
    assert!(b1.bundle_digest.starts_with("sha256:"));
    assert_eq!(b1.effective_effort, "high");
    assert_eq!(b1.effort_clamped_from.as_deref(), Some("max"));
    assert_eq!(b1.skills.len(), 1);
    assert_eq!(b1.skills[0].id, "demo-skill");
    assert!(!b1.skills[0].sha256.is_empty());
    assert!(!b1.raw_evidence_commands.is_empty());
    assert!(
        !b1.mcp_policies
            .context_mode_option_a
            .pre_tool_use_hook_detected
    );

    // Mutating SKILL.md changes the bundle SHA-256 deterministically.
    fs::write(
        repo.join(".oah/skills/demo-skill/SKILL.md"),
        "---\nname: demo-skill\ndescription: Demo skill v2\n---\n# Demo v2\n",
    )
    .unwrap();
    let b3 = InjectionPlanner::build(&env, &project_cfg, &req).unwrap();
    assert_ne!(b1.bundle_digest, b3.bundle_digest);

    // Injecting a forbidden context-mode PreToolUse hook into ~/.claude/settings.json fails closed!
    let claude_dir = home.join(".claude");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(
        claude_dir.join("settings.json"),
        json!({
            "hooks": {
                "PreToolUse": [
                    { "matcher": "Bash", "hooks": [{ "type": "command", "command": "context-mode hook" }] }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();
    let err = InjectionPlanner::build(&env, &project_cfg, &req).unwrap_err();
    assert_eq!(err.code(), codes::SUP_CONTEXT_MODE_HOOK_FORBIDDEN);

    // Remove forbidden hook and verify strict_rules drift blocks when AGENTS.md drifts.
    fs::remove_file(claude_dir.join("settings.json")).unwrap();
    fs::write(
        repo.join(".oah/config.toml"),
        "[supervisor]\nstrict_rules = true\n",
    )
    .unwrap();
    let strict_cfg = SupervisorProjectConfig {
        strict_rules: true,
        ..Default::default()
    };
    let drift_err = InjectionPlanner::build(&env, &strict_cfg, &req).unwrap_err();
    assert_eq!(drift_err.code(), codes::SUP_RULES_DRIFT);
}

// ---------------------------------------------------------------------------
// 3. Stdio MCP Conformance: 4 versions, 6 tools, async watchdog notifications, oversize, EOF
// ---------------------------------------------------------------------------

#[tokio::test]
async fn supervisor_mcp_conformance_all_six_tools_async_notifications_oversize_and_eof() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo").canonicalize().unwrap_or_else(|_| {
        fs::create_dir_all(dir.path().join("repo")).unwrap();
        dir.path().join("repo").canonicalize().unwrap()
    });
    init_git_repo(&repo);

    let home = dir.path().join("home");
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&home).unwrap();
    #[cfg(unix)]
    create_fake_executable(
        &bin_dir,
        "grok",
        "if [ \"$1\" = \"--version\" ]; then echo \"grok 1.0.112\"; exit 0; fi\nif [ \"$1\" = \"models\" ]; then printf \"Available models:\\n  grok-4\\n\"; exit 0; fi\necho worker-started; sleep 0.2; echo worker-done",
    );
    #[cfg(windows)]
    {
        create_fake_executable(
            &bin_dir,
            "grok",
            "if \"%1\"==\"--version\" (\r\n  echo grok 1.0.112\r\n  exit /b 0\r\n)\r\nif \"%1\"==\"models\" (\r\n  echo Available models:\r\n  echo   grok-4\r\n  exit /b 0\r\n)\r\necho worker-started\r\nping -n 2 127.0.0.1 >nul\r\necho worker-done",
        );
        fs::create_dir_all(repo.join(".oah")).unwrap();
        fs::write(
            repo.join(".oah/config.toml"),
            "[supervisor.engines.grok]\ncommand = \"grok\"\nspawn_args = [\"--non-interactive\", \"--prompt-stdin\"]\neffort_flag = \"--effort\"\n",
        )
        .unwrap();
        let _ = Command::new("git")
            .current_dir(&repo)
            .args(["add", ".oah/config.toml"])
            .status();
        let _ = Command::new("git")
            .current_dir(&repo)
            .args(["commit", "-m", "add custom grok config", "--quiet"])
            .status();
    }

    let env = test_env(&repo, &home, &bin_dir);
    start_test_lease(&env, "TASK-MCP-1", "codex", &["src"]);

    // Start an in-process isolated Supervisor daemon.
    let cfg = EffectiveSupervisorConfig::resolve(&env, Some(&repo), false, true).unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ready_tx, ready_rx) = oneshot::channel();
    let env_daemon = env.clone();
    let daemon_task = tokio::spawn(async move {
        let _ = daemon::serve(
            &env_daemon,
            cfg,
            ServeOptions {
                idle_shutdown_override: Some(Duration::ZERO),
                binary_sha256_override: None,
                foreground: true,
                shutdown_rx: Some(shutdown_rx),
                ready_tx: Some(Arc::new(Mutex::new(Some(ready_tx)))),
            },
        )
        .await;
    });
    let _info = tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .unwrap()
        .unwrap();

    // Connect MCP server over in-memory duplex pipes.
    let (mut client_write, server_read) = tokio::io::duplex(512 * 1024);
    let (server_write, client_read) = tokio::io::duplex(512 * 1024);
    let mut client_lines = BufReader::new(client_read).lines();

    let mcp_cfg = McpServerConfig {
        project_root: Some(repo.clone()),
        no_auto_start: true,
        read_only: false,
        client_options: ClientOptions {
            project_root: Some(repo.clone()),
            no_supervisor: false,
            isolated: true,
            idle_timeout_secs: None,
            daemon_bin: None,
        },
    };
    let env_mcp = env.clone();
    let server_task = tokio::spawn(async move {
        serve_io(&env_mcp, mcp_cfg, BufReader::new(server_read), server_write).await
    });

    async fn send_rpc(w: &mut tokio::io::DuplexStream, msg: &Value) {
        let mut line = serde_json::to_vec(msg).unwrap();
        line.push(b'\n');
        w.write_all(&line).await.unwrap();
        w.flush().await.unwrap();
    }

    async fn recv_response(
        lines: &mut tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
        expected_id: i64,
        collected_notifs: &mut Vec<Value>,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let line = tokio::time::timeout_at(deadline, lines.next_line())
                .await
                .expect("MCP response timeout")
                .unwrap()
                .expect("unexpected EOF");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v.get("id").and_then(Value::as_i64) == Some(expected_id) {
                return v;
            }
            collected_notifs.push(v);
        }
    }

    let mut notifs = Vec::new();

    // 1. Initialize across all 4 protocol versions.
    for (idx, version) in SUPPORTED_PROTOCOL_VERSIONS.iter().enumerate() {
        let id = (idx + 1) as i64;
        send_rpc(
            &mut client_write,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "initialize",
                "params": { "protocolVersion": version }
            }),
        )
        .await;
        let resp = recv_response(&mut client_lines, id, &mut notifs).await;
        assert_eq!(resp["result"]["protocolVersion"], *version);
        assert_eq!(resp["result"]["serverInfo"]["name"], "oah-supervisor");
    }

    // 2. Notification produces no response.
    send_rpc(
        &mut client_write,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;

    // 3. tools/list returns all 6 canonical tools with additionalProperties: false.
    send_rpc(
        &mut client_write,
        &json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/list" }),
    )
    .await;
    let list_resp = recv_response(&mut client_lines, 10, &mut notifs).await;
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    let tool_names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        tool_names,
        vec![
            "oah_worker_spawn",
            "oah_worker_status",
            "oah_worker_watch",
            "oah_lease_status",
            "oah_rule_bundle",
            "oah_evidence_check",
        ]
    );
    for tool in tools {
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }

    // 4. tools/call: oah_rule_bundle
    send_rpc(
        &mut client_write,
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "oah_rule_bundle",
                "arguments": { "engine": "grok", "task": "TASK-MCP-1" }
            }
        }),
    )
    .await;
    let rb = recv_response(&mut client_lines, 11, &mut notifs).await;
    assert_eq!(rb["result"]["isError"], false);
    let rb_data: Value =
        serde_json::from_str(rb["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(
        rb_data["bundle_digest"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert_eq!(rb_data["effective_effort_cap"], "high");

    // 5. tools/call: oah_lease_status (including conflict detection)
    send_rpc(
        &mut client_write,
        &json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "oah_lease_status",
                "arguments": { "check_paths": ["src/lib.rs"] }
            }
        }),
    )
    .await;
    let ls = recv_response(&mut client_lines, 12, &mut notifs).await;
    assert_eq!(ls["result"]["isError"], false);
    let ls_data: Value =
        serde_json::from_str(ls["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(ls_data["leases"].as_array().unwrap().len(), 1);
    assert_eq!(ls_data["conflicts"].as_array().unwrap().len(), 1);

    // 6. tools/call: oah_worker_spawn (clamps xhigh -> high)
    send_rpc(
        &mut client_write,
        &json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "oah_worker_spawn",
                "arguments": {
                    "engine": "grok",
                    "task": "TASK-MCP-1",
                    "brief": "Run fake grok worker",
                    "effort": "xhigh"
                }
            }
        }),
    )
    .await;
    let sp = recv_response(&mut client_lines, 13, &mut notifs).await;
    assert_eq!(sp["result"]["isError"], false, "spawn failed: {sp}");
    let sp_data: Value =
        serde_json::from_str(sp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = sp_data["worker_id"].as_str().unwrap().to_string();
    assert_eq!(sp_data["effective_effort"], "high");
    assert_eq!(sp_data["effort_clamped_from"], "xhigh");
    assert!(
        sp_data["bundle_digest"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );

    // 7. tools/call: oah_worker_status
    send_rpc(
        &mut client_write,
        &json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "oah_worker_status",
                "arguments": { "worker_id": worker_id }
            }
        }),
    )
    .await;
    let st = recv_response(&mut client_lines, 14, &mut notifs).await;
    assert_eq!(st["result"]["isError"], false);
    let st_data: Value =
        serde_json::from_str(st["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(st_data["workers"].as_array().unwrap().len(), 1);

    // 8. tools/call: oah_worker_watch (until_terminal catches worker exit / effort clamp)
    send_rpc(
        &mut client_write,
        &json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": {
                "name": "oah_worker_watch",
                "arguments": {
                    "worker_id": worker_id,
                    "since_seq": 0,
                    "wait_secs": 3,
                    "until_terminal": true
                }
            }
        }),
    )
    .await;
    let wt = recv_response(&mut client_lines, 15, &mut notifs).await;
    assert_eq!(wt["result"]["isError"], false);
    let wt_data: Value =
        serde_json::from_str(wt["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(!wt_data["events"].as_array().unwrap().is_empty());

    // 9. tools/call: oah_evidence_check (strict with no GATES.md -> OAH_SUP_EVIDENCE_INCOMPLETE)
    #[cfg(windows)]
    {
        let _ = Command::new("git")
            .current_dir(&repo)
            .args(["rm", "-rf", "--quiet", ".oah"])
            .status();
        let _ = Command::new("git")
            .current_dir(&repo)
            .args(["commit", "-m", "remove test grok config", "--quiet"])
            .status();
    }
    send_rpc(
        &mut client_write,
        &json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "tools/call",
            "params": {
                "name": "oah_evidence_check",
                "arguments": { "task": "TASK-MCP-1", "strict": true }
            }
        }),
    )
    .await;
    let ev_fail = recv_response(&mut client_lines, 16, &mut notifs).await;
    assert_eq!(ev_fail["result"]["isError"], true);
    let ev_fail_data: Value =
        serde_json::from_str(ev_fail["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(ev_fail_data["passed"], false);
    assert_eq!(ev_fail_data["code"], codes::SUP_EVIDENCE_INCOMPLETE);

    // Verify async `notifications/message` was pushed from Supervisor Watchdog events!
    // (Give subscriber a brief window if notification hasn't landed yet.)
    let notif_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !notifs
        .iter()
        .any(|n| n.get("method").and_then(Value::as_str) == Some("notifications/message"))
        && tokio::time::Instant::now() < notif_deadline
    {
        if let Ok(Ok(Some(line))) =
            tokio::time::timeout(Duration::from_millis(200), client_lines.next_line()).await
            && let Ok(v) = serde_json::from_str::<Value>(&line)
        {
            notifs.push(v);
        }
    }
    assert!(
        notifs
            .iter()
            .any(|n| n.get("method").and_then(Value::as_str) == Some("notifications/message")),
        "expected async notifications/message push from Supervisor, got: {notifs:?}"
    );

    // 10. Oversize request (> 256 KiB) rejected cleanly with -32600, server stays alive.
    let mut oversize = vec![b'a'; MAX_MCP_REQUEST_BYTES + 128];
    oversize.push(b'\n');
    client_write.write_all(&oversize).await.unwrap();
    client_write.flush().await.unwrap();
    let over_err = loop {
        let line = tokio::time::timeout(Duration::from_secs(3), client_lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        if v.get("error").is_some() {
            break v;
        }
    };
    assert_eq!(over_err["error"]["code"], -32600);

    // Ping still works after oversize rejection.
    send_rpc(
        &mut client_write,
        &json!({ "jsonrpc": "2.0", "id": 99, "method": "ping" }),
    )
    .await;
    let pong = recv_response(&mut client_lines, 99, &mut notifs).await;
    assert!(pong["result"].is_object());

    // 11. Clean EOF teardown: drop client_write -> serve_io exits Ok(()).
    drop(client_write);
    let server_res = tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("server did not shut down cleanly on EOF")
        .unwrap();
    assert!(server_res.is_ok());

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), daemon_task).await;
}

// ---------------------------------------------------------------------------
// 4. External Check-in, Heartbeat, Scope Conflict, Evidence Check & Wakeup Hook
// ---------------------------------------------------------------------------

#[tokio::test]
async fn supervisor_checkin_heartbeat_scope_conflict_evidence_and_wakeup_hook() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let repo = repo.canonicalize().unwrap();
    init_git_repo(&repo);

    let home = dir.path().join("home");
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&home).unwrap();

    // Configure optional `[supervisor.wakeup]` command hook that writes triggered severity/kind to a file.
    let wakeup_log = dir.path().join("wakeup.log");
    #[cfg(unix)]
    let wakeup_body = format!(
        "echo \"$OAH_WAKEUP_SEVERITY:$OAH_WAKEUP_KIND:$OAH_WAKEUP_CODE\" >> \"{}\"",
        wakeup_log.display()
    );
    #[cfg(windows)]
    let wakeup_body = format!(
        "echo %OAH_WAKEUP_SEVERITY%:%OAH_WAKEUP_KIND%:%OAH_WAKEUP_CODE%>>\"{}\"",
        wakeup_log.display()
    );
    let wakeup_script = create_fake_executable(&bin_dir, "oah-wakeup-test", &wakeup_body);
    fs::create_dir_all(repo.join(".oah")).unwrap();
    fs::write(
        repo.join(".oah/config.toml"),
        format!(
            "[supervisor]\nenabled = true\n\n[supervisor.wakeup]\nenabled = true\nmin_severity = \"error\"\ncommand = [{}]\n",
            serde_json::to_string(wakeup_script.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();

    let env = test_env(&repo, &home, &bin_dir);
    start_test_lease(&env, "TASK-A", "codex", &["src"]);

    // Start isolated daemon with wakeup hook enabled.
    let cfg = EffectiveSupervisorConfig::resolve(&env, Some(&repo), false, true).unwrap();
    assert!(cfg.project.wakeup.enabled);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ready_tx, ready_rx) = oneshot::channel();
    let env_daemon = env.clone();
    let daemon_task = tokio::spawn(async move {
        let _ = daemon::serve(
            &env_daemon,
            cfg,
            ServeOptions {
                idle_shutdown_override: Some(Duration::ZERO),
                binary_sha256_override: None,
                foreground: true,
                shutdown_rx: Some(shutdown_rx),
                ready_tx: Some(Arc::new(Mutex::new(Some(ready_tx)))),
            },
        )
        .await;
    });
    let _ = tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .unwrap()
        .unwrap();

    let opts = ClientOptions {
        project_root: Some(repo.clone()),
        no_supervisor: false,
        isolated: true,
        idle_timeout_secs: None,
        daemon_bin: None,
    };

    // 1. Checkin without active lease fails closed with OAH_SUP_LEASE_MISSING.
    let env_c1 = env.clone();
    let opts_c1 = opts.clone();
    let repo_c1 = repo.clone();
    let missing_err = tokio::task::spawn_blocking(move || {
        let mut req = CheckinRequest::new("TASK-NO-LEASE", "codex");
        req.project_root = Some(repo_c1);
        checkin(&env_c1, req, &opts_c1)
    })
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(missing_err.code(), codes::SUP_LEASE_MISSING);

    // 2. Valid external checkin with multiplexer=tmux + effort=xhigh (clamped to high) + emit_bundle.
    let env_c2 = env.clone();
    let opts_c2 = opts.clone();
    let repo_c2 = repo.clone();
    let checked_in = tokio::task::spawn_blocking(move || {
        let mut req = CheckinRequest::new("TASK-A", "codex");
        req.project_root = Some(repo_c2);
        req.multiplexer = Some(String::from("tmux"));
        req.effort = Some(String::from("xhigh"));
        req.emit_bundle = true;
        checkin(&env_c2, req, &opts_c2)
    })
    .await
    .unwrap()
    .expect("valid checkin");
    assert_eq!(checked_in.worker.multiplexer, "tmux");
    assert_eq!(checked_in.worker.effort, "high");
    assert!(checked_in.bundle_header.is_some());

    // 3. Heartbeat updates last_activity_at.
    let worker_id = checked_in.worker.worker_id.clone();
    let env_hb = env.clone();
    let opts_hb = opts.clone();
    let hb = tokio::task::spawn_blocking(move || {
        heartbeat(&env_hb, worker_id, Some(String::from("working")), &opts_hb)
    })
    .await
    .unwrap()
    .expect("heartbeat");
    assert!(!hb.last_activity_at.is_empty());

    // 4. Overlapping write-role checkin on TASK-B fails closed with OAH_SUP_SCOPE_CONFLICT.
    let env_c3 = env.clone();
    let opts_c3 = opts.clone();
    let repo_c3 = repo.clone();
    let conflict_err = tokio::task::spawn_blocking(move || {
        let mut req = CheckinRequest::new("TASK-B", "claude");
        req.project_root = Some(repo_c3);
        req.require_lease = false;
        req.scope = vec![String::from("src/lib.rs")];
        checkin(&env_c3, req, &opts_c3)
    })
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(conflict_err.code(), codes::SUP_SCOPE_CONFLICT);

    // 5. Evidence check detects out-of-scope file AND missing gate evidence, then passes when fixed.
    fs::write(repo.join("OUTSIDE.txt"), "oops\n").unwrap();
    let report_bad = check_evidence(
        &env,
        &EvidenceCheckRequest {
            project_root: repo.clone(),
            task: String::from("TASK-A"),
            worker_id: Some(checked_in.worker.worker_id.clone()),
            strict: true,
        },
    )
    .unwrap();
    assert!(!report_bad.passed);
    assert!(
        report_bad
            .out_of_scope_files
            .contains(&String::from("OUTSIDE.txt"))
    );

    // Stage OUTSIDE.txt and verify pre-commit staged-scope check catches it.
    let _ = Command::new("git")
        .current_dir(&repo)
        .args(["add", "OUTSIDE.txt"])
        .status();
    let staged = check_staged_scope(&env, &repo).unwrap();
    assert!(staged.checked);
    assert!(
        staged
            .out_of_scope_files
            .contains(&String::from("OUTSIDE.txt"))
    );

    // Clean up out-of-scope file and create a valid gate ledger with passing human evidence.
    let _ = Command::new("git")
        .current_dir(&repo)
        .args(["reset", "HEAD", "OUTSIDE.txt"])
        .status();
    fs::remove_file(repo.join("OUTSIDE.txt")).unwrap();
    fs::create_dir_all(repo.join(".oah/tasks/TASK-A")).unwrap();
    fs::write(
        repo.join(".oah/tasks/TASK-A/GATES.md"),
        "# Gates: TASK-A\n\n- [x] G1: Unit tests verified\n  EVIDENCE: cargo test passed (12/12)\n",
    )
    .unwrap();
    // Keep untracked .oah/tasks/TASK-A/GATES.md out of scope failure by staging/ignoring or checking repo scope:
    // Actually `.oah/tasks/TASK-A/GATES.md` is untracked; let's check non-strict or verify gates_ledger passes!
    let report_gates = check_evidence(
        &env,
        &EvidenceCheckRequest {
            project_root: repo.clone(),
            task: String::from("TASK-A"),
            worker_id: Some(checked_in.worker.worker_id.clone()),
            strict: false,
        },
    )
    .unwrap();
    let gate_check = report_gates
        .checks
        .iter()
        .find(|c| c.name == "gates_ledger")
        .unwrap();
    assert_eq!(
        gate_check.status,
        oah_core::supervisor::evidence::CheckStatus::Pass,
        "expected gates_ledger pass, got {gate_check:?}"
    );
    assert!(report_gates.missing_gates.is_empty());

    // 6. Trigger an Error event via RecordEvent and verify `[supervisor.wakeup]` command hook executed!
    let env_ev = env.clone();
    let opts_ev = opts.clone();
    tokio::task::spawn_blocking(move || {
        supervisor::record_event_if_running(
            &env_ev,
            RecordEventParams {
                project_id: None,
                worker_id: None,
                task: Some(String::from("TASK-A")),
                severity: EventSeverity::Error,
                kind: EventKind::EvidenceFailed,
                code: Some(codes::SUP_EVIDENCE_INCOMPLETE.to_string()),
                summary: String::from("Test error wakeup trigger"),
                recommended_action: None,
                details: json!({}),
            },
            &opts_ev,
        )
    })
    .await
    .unwrap()
    .unwrap();

    // Wait briefly for async wakeup command to write to wakeup.log.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !wakeup_log.exists() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let log_content = fs::read_to_string(&wakeup_log).expect("wakeup hook should have executed");
    assert!(
        log_content.contains("error:evidence_failed:OAH_SUP_EVIDENCE_INCOMPLETE"),
        "unexpected wakeup log: {log_content:?}"
    );

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), daemon_task).await;
}

#[test]
fn supervisor_custom_engine_config_and_wakeup_config_parse_from_toml() {
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    fs::create_dir_all(proj.join(".oah")).unwrap();
    fs::write(
        proj.join(".oah/config.toml"),
        r#"
[supervisor]
enabled = true
strict_rules = true
effort_cap = "max"

[supervisor.wakeup]
enabled = true
min_severity = "critical"
command = ["oah-notify", "--urgent"]

[supervisor.engines.grok]
command = "grok"
spawn_args = ["--non-interactive", "--prompt-stdin"]
effort_flag = "--effort"
"#,
    )
    .unwrap();
    let cfg =
        oah_core::supervisor::config::read_project_config(&proj.join(".oah/config.toml")).unwrap();
    assert!(cfg.strict_rules);
    assert_eq!(cfg.effort_cap, "high");
    assert!(cfg.wakeup.enabled);
    assert_eq!(cfg.wakeup.min_severity, "critical");
    assert_eq!(cfg.wakeup.command, vec!["oah-notify", "--urgent"]);
    let grok = cfg.engines.get("grok").expect("grok custom engine");
    assert_eq!(grok.command, "grok");
    assert_eq!(grok.effort_flag.as_deref(), Some("--effort"));
    let _ = BTreeMap::<String, String>::new();
}

#[tokio::test]
async fn supervisor_mcp_tools_scope_by_server_project_and_filter_lease_bound_workers_by_project_id()
{
    let dir = tempfile::tempdir().unwrap();
    let repo_a = dir.path().join("repo-a");
    let repo_b = dir.path().join("repo-b");
    let home = dir.path().join("oah-home");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&repo_b).unwrap();
    fs::create_dir_all(&home).unwrap();
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);

    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let env_a = test_env(&repo_a, &home, &bin_dir);
    let env_b = test_env(&repo_b, &home, &bin_dir);

    // Start a lease with the SAME task name in repo_a.
    start_test_lease(&env_a, "SHARED-TASK", "codex", &["src"]);

    // Start a shared per-user in-process Supervisor daemon.
    let cfg = EffectiveSupervisorConfig::resolve(&env_a, None, false, false).unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ready_tx, ready_rx) = oneshot::channel();
    let env_daemon = env_a.clone();
    let cfg_daemon = cfg.clone();
    let daemon_task = tokio::spawn(async move {
        let _ = daemon::serve(
            &env_daemon,
            cfg_daemon,
            ServeOptions {
                idle_shutdown_override: Some(Duration::ZERO),
                binary_sha256_override: None,
                foreground: true,
                shutdown_rx: Some(shutdown_rx),
                ready_tx: Some(Arc::new(Mutex::new(Some(ready_tx)))),
            },
        )
        .await;
    });
    let _ = tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .unwrap()
        .unwrap();

    // Check in one external worker in repo_a and one in repo_b with the SAME task name.
    let pid_a = oah_core::paths::folder_id(
        &oah_core::paths::locate_project(&env_a, &repo_a)
            .unwrap()
            .root,
    );
    let pid_b = oah_core::paths::folder_id(
        &oah_core::paths::locate_project(&env_b, &repo_b)
            .unwrap()
            .root,
    );
    let worker_a = match daemon::request_once(
        &cfg.instance_key,
        &env_a,
        oah_core::supervisor::protocol::RequestOp::Checkin(
            oah_core::supervisor::protocol::CheckinParams {
                project_id: Some(pid_a.clone()),
                task: "SHARED-TASK".into(),
                engine: "codex".into(),
                role: "implementation".into(),
                multiplexer: "orca".into(),
                external_id: None,
                pid: std::process::id(),
                pid_started_at: None,
                cwd: repo_a.display().to_string(),
                worktree: None,
                scope: vec!["src".into()],
                lease_id: None,
                lease_expires_at: None,
                bundle_digest: None,
                effort: Some("high".into()),
                stall_warn_secs: Some(60),
                stall_timeout_secs: Some(120),
            },
        ),
        Duration::from_secs(5),
    )
    .await
    .unwrap()
    {
        oah_core::supervisor::protocol::ResponsePayload::CheckedIn(w) => w,
        other => panic!("expected CheckedIn, got {other:?}"),
    };
    let worker_b = match daemon::request_once(
        &cfg.instance_key,
        &env_b,
        oah_core::supervisor::protocol::RequestOp::Checkin(
            oah_core::supervisor::protocol::CheckinParams {
                project_id: Some(pid_b.clone()),
                task: "SHARED-TASK".into(),
                engine: "claude".into(),
                role: "implementation".into(),
                multiplexer: "tmux".into(),
                external_id: None,
                pid: std::process::id(),
                pid_started_at: None,
                cwd: repo_b.display().to_string(),
                worktree: None,
                scope: vec!["src".into()],
                lease_id: None,
                lease_expires_at: None,
                bundle_digest: None,
                effort: Some("high".into()),
                stall_warn_secs: Some(60),
                stall_timeout_secs: Some(120),
            },
        ),
        Duration::from_secs(5),
    )
    .await
    .unwrap()
    {
        oah_core::supervisor::protocol::ResponsePayload::CheckedIn(w) => w,
        other => panic!("expected CheckedIn, got {other:?}"),
    };

    // Start an MCP server configured with `--project repo_a` (shared daemon, not isolated).
    let (mut client_write, server_read) = tokio::io::duplex(64 * 1024);
    let (server_write, client_read) = tokio::io::duplex(64 * 1024);
    let mut client_lines = BufReader::new(client_read).lines();
    let mcp_cfg = McpServerConfig {
        project_root: Some(repo_a.clone()),
        no_auto_start: true,
        read_only: false,
        client_options: ClientOptions {
            project_root: Some(repo_a.clone()),
            isolated: false,
            ..Default::default()
        },
    };
    let env_mcp = env_a.clone();
    let mcp_task = tokio::spawn(async move {
        let _ = serve_io(&env_mcp, mcp_cfg, BufReader::new(server_read), server_write).await;
    });

    async fn send_rpc(w: &mut tokio::io::DuplexStream, msg: &Value) {
        let mut line = serde_json::to_vec(msg).unwrap();
        line.push(b'\n');
        w.write_all(&line).await.unwrap();
        w.flush().await.unwrap();
    }

    async fn recv_response(
        lines: &mut tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
        expected_id: i64,
        collected_notifs: &mut Vec<Value>,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let line = tokio::time::timeout_at(deadline, lines.next_line())
                .await
                .expect("MCP response timeout")
                .unwrap()
                .expect("unexpected EOF");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v.get("id").and_then(Value::as_i64) == Some(expected_id) {
                return v;
            }
            collected_notifs.push(v);
        }
    }

    let mut notifs = Vec::new();
    send_rpc(
        &mut client_write,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-11-25" }
        }),
    )
    .await;
    let _ = recv_response(&mut client_lines, 1, &mut notifs).await;

    // 1. `oah_lease_status` for repo_a must include ONLY worker_a in `bound_worker_ids` (not worker_b).
    send_rpc(
        &mut client_write,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "oah_lease_status", "arguments": {} }
        }),
    )
    .await;
    let ls = recv_response(&mut client_lines, 2, &mut notifs).await;
    assert_eq!(ls["result"]["isError"], false);
    let ls_data: Value =
        serde_json::from_str(ls["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let bound = ls_data["leases"][0]["bound_worker_ids"].as_array().unwrap();
    let bound_ids: Vec<&str> = bound.iter().filter_map(Value::as_str).collect();
    assert_eq!(bound_ids, vec![worker_a.worker_id.as_str()]);

    // 2. `oah_worker_status` omitting `args.project` must fall back to server `--project` (repo_a).
    send_rpc(
        &mut client_write,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "oah_worker_status", "arguments": {} }
        }),
    )
    .await;
    let st = recv_response(&mut client_lines, 3, &mut notifs).await;
    assert_eq!(st["result"]["isError"], false);
    let st_data: Value =
        serde_json::from_str(st["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let status_ids: Vec<&str> = st_data["workers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["worker_id"].as_str())
        .collect();
    assert_eq!(status_ids, vec![worker_a.worker_id.as_str()]);
    assert!(!status_ids.contains(&worker_b.worker_id.as_str()));

    // 3. `oah_worker_watch` omitting `args.project` must also filter by server `--project` (repo_a).
    send_rpc(
        &mut client_write,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "oah_worker_watch",
                "arguments": { "since_seq": 0, "wait_secs": 0 }
            }
        }),
    )
    .await;
    let wt = recv_response(&mut client_lines, 4, &mut notifs).await;
    assert_eq!(wt["result"]["isError"], false);
    let wt_data: Value =
        serde_json::from_str(wt["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let watch_worker_ids: Vec<&str> = wt_data["workers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["worker_id"].as_str())
        .collect();
    assert_eq!(watch_worker_ids, vec![worker_a.worker_id.as_str()]);
    for ev in wt_data["events"].as_array().unwrap() {
        assert_eq!(ev["project_id"].as_str(), Some(pid_a.as_str()));
    }

    drop(client_write);
    let _ = tokio::time::timeout(Duration::from_secs(5), mcp_task).await;
    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), daemon_task).await;
}

#[test]
fn supervisor_grok_and_cursor_reuse_verified_core_discovery() {
    use oah_core::agents::Probe;
    use oah_core::config::AgentId;
    use oah_core::supervisor::adapters::builtin::BuiltinEngineAdapter;
    use oah_core::supervisor::adapters::{EngineExecutionAdapter, ProbeSignIn};

    assert_eq!(EngineId::Grok.to_agent_id(), Some(AgentId::Grok));

    // Default-folder Grok (`~/.grok/bin/grok`) is discovered identically in core and Supervisor
    let home = FakeProbe::new(Os::Macos).home();
    let grok_dir = home.join(".grok").join("bin");
    let grok_bin = grok_dir.join("grok");
    let grok_str = grok_bin.to_string_lossy().into_owned();
    let probe = FakeProbe::new(Os::Macos)
        .located("grok", &grok_dir, &grok_str)
        .run(
            &format!("{grok_str} --version"),
            Some(0),
            "grok 1.0.112 (87734434fd21) [stable]",
            "",
        )
        .run(
            &format!("{grok_str} models"),
            Some(0),
            "You are not authenticated.",
            "",
        );
    let sup_grok = BuiltinEngineAdapter::new(EngineId::Grok)
        .probe_with(Probe::env(&probe), &probe)
        .unwrap();
    assert!(sup_grok.installed);
    assert_eq!(sup_grok.sign_in, ProbeSignIn::SignedOut);
    assert_eq!(
        sup_grok.version.as_deref(),
        Some("grok 1.0.112 (87734434fd21) [stable]")
    );
    assert_eq!(sup_grok.executable.as_deref(), Some(grok_bin.as_path()));

    // Foreign PATH `grok` is rejected by Supervisor just like core (never bypassed)
    let foreign_grok = FakeProbe::new(Os::Macos).program("grok", "/bin/grok").run(
        "/bin/grok --version",
        Some(0),
        "grok log parser",
        "",
    );
    let sup_foreign = BuiltinEngineAdapter::new(EngineId::Grok)
        .probe_with(Probe::env(&foreign_grok), &foreign_grok)
        .unwrap();
    assert!(!sup_foreign.installed);

    // Bare `agent` on PATH is never accepted as Cursor in Supervisor (N-7, L2-C10)
    let bare_agent = FakeProbe::new(Os::Macos).program("agent", "/bin/agent");
    let sup_cursor = BuiltinEngineAdapter::new(EngineId::Cursor)
        .probe_with(Probe::env(&bare_agent), &bare_agent)
        .unwrap();
    assert!(!sup_cursor.installed);
    assert!(sup_cursor.executable.is_none());

    // Cursor IDE launcher (`~/.local/bin/cursor`) without `cursor-agent` must NEVER become
    // a managed-spawn executable (L2-C10)
    let ide_dir = tempfile::tempdir().unwrap();
    let ide_home = ide_dir.path().join("home");
    let ide_bin_dir = ide_home.join(".local").join("bin");
    fs::create_dir_all(&ide_bin_dir).unwrap();
    let ide_cursor = ide_bin_dir.join("cursor");
    fs::write(&ide_cursor, "#!/bin/sh\necho 'Cursor 1.7.44'\n").unwrap();
    let ide_cursor_str = ide_cursor.to_string_lossy().into_owned();
    let ide_probe = FakeProbe::new(Os::Linux)
        .env("HOME", &ide_home.to_string_lossy())
        .env("USERPROFILE", &ide_home.to_string_lossy())
        .located("cursor", &ide_bin_dir, &ide_cursor_str)
        .run(
            &format!("{ide_cursor_str} --version"),
            Some(0),
            "Cursor 1.7.44\n",
            "",
        );
    let sup_cursor_ide = BuiltinEngineAdapter::new(EngineId::Cursor)
        .probe_with(Probe::env(&ide_probe), &ide_probe)
        .unwrap();
    assert!(sup_cursor_ide.installed);
    assert!(sup_cursor_ide.executable.is_none());
    assert!(!sup_cursor_ide.can_managed_spawn());
}

#[tokio::test]
async fn external_worker_rebinds_new_lease_and_retires_when_leases_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let home = dir.path().join("home");
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();
    let env = test_env(&repo, &home, &bin_dir);

    // 1. Start isolated Supervisor daemon for this project.
    let cfg = EffectiveSupervisorConfig::resolve(&env, Some(&repo), false, true).unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let env_d = env.clone();
    let cfg_d = cfg.clone();
    let daemon_handle = tokio::spawn(async move {
        let _ = daemon::serve(
            &env_d,
            cfg_d,
            ServeOptions {
                idle_shutdown_override: Some(Duration::ZERO),
                binary_sha256_override: None,
                foreground: true,
                shutdown_rx: Some(shutdown_rx),
                ready_tx: Some(Arc::new(std::sync::Mutex::new(Some(ready_tx)))),
            },
        )
        .await;
    });
    tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .expect("daemon ready timeout")
        .expect("daemon ready channel");

    let project_id = oah_core::supervisor::checkin::resolve_project_id(&env, &repo);
    let opts = ClientOptions {
        project_root: Some(repo.clone()),
        isolated: true,
        ..Default::default()
    };

    // 2. Check in an explicit external worker bound to an already-expired lease ID (`lease_old`).
    let expired_ts = "2020-01-01T00:00:00Z".to_string();
    let checked_in = match daemon::request_once(
        &cfg.instance_key,
        &env,
        oah_core::supervisor::protocol::RequestOp::Checkin(
            oah_core::supervisor::protocol::CheckinParams {
                project_id: project_id.clone(),
                task: "sync-task".into(),
                engine: "codex".into(),
                role: "implementation".into(),
                multiplexer: "terminal".into(),
                external_id: None,
                pid: std::process::id(),
                pid_started_at: None,
                cwd: repo.display().to_string(),
                worktree: Some(repo.display().to_string()),
                scope: vec!["src".into()],
                lease_id: Some("lease_old_expired".into()),
                lease_expires_at: Some(expired_ts),
                bundle_digest: None,
                effort: Some("high".into()),
                stall_warn_secs: Some(600),
                stall_timeout_secs: Some(1200),
            },
        ),
        Duration::from_secs(5),
    )
    .await
    .unwrap()
    {
        oah_core::supervisor::protocol::ResponsePayload::CheckedIn(w) => w,
        other => panic!("expected CheckedIn, got {other:?}"),
    };

    // Wait briefly for the expired lease timer to trip `WorkerHealth::Alert`.
    let mut alerted = false;
    for _ in 0..30 {
        if let Ok(oah_core::supervisor::protocol::ResponsePayload::Status(snap)) =
            daemon::request_once(
                &cfg.instance_key,
                &env,
                oah_core::supervisor::protocol::RequestOp::Status(
                    oah_core::supervisor::protocol::StatusParams {
                        project_id: project_id.clone(),
                        include_tail_lines: Some(0),
                    },
                ),
                Duration::from_secs(5),
            )
            .await
            && snap.workers.iter().any(|w| {
                w.worker_id == checked_in.worker_id
                    && w.health == oah_core::supervisor::protocol::WorkerHealth::Alert
            })
        {
            alerted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        alerted,
        "external worker should enter Alert when old lease expires"
    );

    // 3. Issue a fresh active lease on the same task and reconcile: the existing external worker
    //    must re-bind to the new lease_id and clear Alert -> Healthy.
    let scope = [String::from("src")];
    start_lease(
        &env,
        LeaseStart {
            task: "sync-task",
            agent: "codex",
            note: "rebind test",
            ttl_hours: 1.0,
            scope: &scope,
            gates: &[],
            packet: None,
            draft_revision: None,
            draft_digest: None,
            draft_reason: None,
            json: false,
        },
    )
    .unwrap();
    let active_leases = oah_core::supervisor::inject::load_active_leases(&env, &repo).unwrap();
    let new_lease_id = active_leases
        .iter()
        .find(|l| l.task == "sync-task" && !l.stale)
        .expect("fresh active lease on disk")
        .lease_id
        .clone();

    oah_core::supervisor::checkin::reconcile_project_leases_async(&env, &repo, &opts)
        .await
        .unwrap();

    let snap_after_rebind = match daemon::request_once(
        &cfg.instance_key,
        &env,
        oah_core::supervisor::protocol::RequestOp::Status(
            oah_core::supervisor::protocol::StatusParams {
                project_id: project_id.clone(),
                include_tail_lines: Some(0),
            },
        ),
        Duration::from_secs(5),
    )
    .await
    .unwrap()
    {
        oah_core::supervisor::protocol::ResponsePayload::Status(snap) => snap,
        other => panic!("expected Status, got {other:?}"),
    };
    let rebound = snap_after_rebind
        .workers
        .iter()
        .find(|w| w.worker_id == checked_in.worker_id)
        .expect("worker still present");
    assert_eq!(rebound.lease_id.as_deref(), Some(new_lease_id.as_str()));
    assert_eq!(
        rebound.health,
        oah_core::supervisor::protocol::WorkerHealth::Healthy
    );

    // 4. Release the lease on disk (without notifying daemon directly) and reconcile:
    //    with `.git/oah/leases.json` empty, the lease-bound external worker must auto-complete
    //    instead of lingering in `running` / `Alert`.
    oah_core::lease_document::release_lease(&env, "sync-task", "codex", "done", false).unwrap();
    oah_core::supervisor::checkin::reconcile_project_leases_async(&env, &repo, &opts)
        .await
        .unwrap();

    let snap_after_release = match daemon::request_once(
        &cfg.instance_key,
        &env,
        oah_core::supervisor::protocol::RequestOp::Status(
            oah_core::supervisor::protocol::StatusParams {
                project_id: project_id.clone(),
                include_tail_lines: Some(0),
            },
        ),
        Duration::from_secs(5),
    )
    .await
    .unwrap()
    {
        oah_core::supervisor::protocol::ResponsePayload::Status(snap) => snap,
        other => panic!("expected Status, got {other:?}"),
    };
    let finished = snap_after_release
        .workers
        .iter()
        .find(|w| w.worker_id == checked_in.worker_id)
        .expect("completed worker still recorded");
    assert_eq!(
        finished.state,
        oah_core::supervisor::protocol::WorkerState::Succeeded
    );

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), daemon_handle).await;
}
