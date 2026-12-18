// 감지 판정 시험: 버전 실행 실패·정체 확인·찾지 못함·거절된 shim, 확인된 상태 명령이 없는 다섯 에이전트의 감지를 미리 적은 결과로 본다.
use crate::adapters::probed;
use crate::fake_agents::FakeProbe;
use oah_core::agents::{AgentError, Failure, Os, Resolution, RunError, Status, detect, installed};
use oah_core::config::AgentId;
use oah_core::error::Coded;
use std::path::PathBuf;
use std::time::Duration;

#[test]
fn version_failures_are_errors_and_build_no_witness() {
    let cases = [
        (
            RunError::Launch(String::from("exec format error")),
            "'codex --version' could not launch: exec format error",
        ),
        (RunError::TimedOut, "'codex --version' timed out after 10s"),
    ];
    for (error, message) in cases {
        let probe = FakeProbe::new(Os::Macos)
            .program("codex", "/bin/codex")
            .run_fails("/bin/codex --version", error);
        let detection = detect(AgentId::Codex, &probe, None);
        assert_eq!(detection.status, Status::Error);
        assert_eq!(
            detection.problem.as_ref().map(Coded::message).as_deref(),
            Some(message)
        );
        assert!(installed(&detection).is_none());
    }
    let probe = FakeProbe::new(Os::Macos)
        .program("codex", "/bin/codex")
        .run("/bin/codex --version", Some(2), "codex-cli 0.1.0", "");
    let detection = detect(AgentId::Codex, &probe, None);
    let failure = AgentError::ProbeFailed {
        command: String::from("codex --version"),
        failure: Failure::Exit(Some(2)),
    };
    assert_eq!(detection.problem, Some(failure));
    assert_eq!(
        detection.version, None,
        "non-zero exit must drop version text (L2-C1)"
    );
}

#[test]
fn a_name_owned_by_another_program_is_unidentified() {
    for (id, name, line) in [
        (AgentId::Claude, "claude", "agent 1.4.0 (other vendor)"),
        (AgentId::Codex, "codex", "codex 9.9.9"),
    ] {
        let program = format!("/bin/{name}");
        let probe = FakeProbe::new(Os::Macos).program(name, &program).run(
            &format!("{program} --version"),
            Some(0),
            line,
            "",
        );
        let check = probed(id, &probe, None);
        assert_eq!(check.status(), Status::Error);
        assert_eq!(
            check.problem().map(Coded::code),
            Some("OAH_AGENT_UNIDENTIFIED")
        );
        assert_eq!(
            check.detection.version, None,
            "a foreign program's output is not kept"
        );
        assert!(installed(&check.detection).is_none());
        assert_eq!(
            probe.ran().len(),
            1,
            "no sign-in check for an unidentified program"
        );
    }
}

#[test]
fn missing_and_unsupported_shim_run_nothing() {
    let probe = FakeProbe::new(Os::Windows);
    let detection = detect(AgentId::Codex, &probe, None);
    assert_eq!(
        (detection.status, detection.source),
        (Status::Missing, None)
    );
    let shim = Resolution::UnsupportedShim {
        path: PathBuf::from("/npm/codex.cmd"),
        reason: String::from("no package"),
    };
    let probe = FakeProbe::new(Os::Windows).resolves("codex", shim);
    let detection = detect(AgentId::Codex, &probe, None);
    assert_eq!(detection.status, Status::UnsupportedShim);
    assert_eq!(
        detection.problem.as_ref().map(Coded::code),
        Some("OAH_UNSUPPORTED_BATCH_SHIM")
    );
    assert!(installed(&detection).is_none());
    assert!(probe.ran().is_empty());
}

#[test]
fn agents_without_a_verified_status_command_are_sign_in_unknown() {
    let rows = [
        (AgentId::Copilot, "copilot", "version"),
        (AgentId::Opencode, "opencode", "--version"),
    ];
    for (id, name, args) in rows {
        let program = format!("/bin/{name}");
        let version = if id == AgentId::Copilot {
            "GitHub Copilot CLI 1.2.3.\n"
        } else {
            "1.2.3\n"
        };
        let probe = FakeProbe::new(Os::Macos).program(name, &program).run(
            &format!("{program} {args}"),
            Some(0),
            version,
            "",
        );
        let check = probed(id, &probe, None);
        assert_eq!(check.status(), Status::SignInUnknown, "{name}");
        assert!(installed(&check.detection).is_some());
        assert_eq!(probe.ran(), [format!("{program} {args}")]);
    }
}

#[test]
fn antigravity_is_found_on_path_or_at_its_documented_folder_without_running_it() {
    let probe = FakeProbe::new(Os::Macos).program("agy", "/opt/bin/agy");
    let detection = detect(AgentId::Antigravity, &probe, None);
    assert_eq!((detection.status, detection.version), (Status::Ok, None));
    let home = FakeProbe::new(Os::Macos).home();
    let at_default = home.join(".local").join("bin").join("agy");
    let probe = FakeProbe::new(Os::Macos).located(
        "agy",
        &home.join(".local").join("bin"),
        &at_default.to_string_lossy(),
    );
    let detection = detect(AgentId::Antigravity, &probe, None);
    let shown = PathBuf::from("~").join(".local").join("bin").join("agy");
    assert_eq!(detection.source.as_deref(), shown.to_str());
    let local = std::env::temp_dir().join("fake-agents").join("local");
    let windows = FakeProbe::new(Os::Windows)
        .env("LOCALAPPDATA", &local.to_string_lossy())
        .located(
            "agy",
            &local.join("agy").join("bin"),
            "/local/agy/bin/agy.exe",
        );
    assert_eq!(
        detect(AgentId::Antigravity, &windows, None).status,
        Status::Ok
    );
    assert!(probe.ran().is_empty() && windows.ran().is_empty());
    assert_eq!(
        detect(AgentId::Antigravity, &FakeProbe::new(Os::Macos), None).status,
        Status::Missing
    );
}

#[test]
fn cursor_is_installed_by_bundle_or_verified_cli_and_never_consults_bare_agent() {
    let probe = FakeProbe::new(Os::Macos)
        .bundle("/Applications/Cursor.app")
        .file(
            "/Applications/Cursor.app/Contents/Info.plist",
            "<plist><dict><key>CFBundleName</key><string>Cursor</string><key>CFBundleShortVersionString</key><string>0.48.2</string></dict></plist>",
        )
        .program("agent", "/bin/agent");
    let detection = detect(AgentId::Cursor, &probe, None);
    assert_eq!(detection.status, Status::Ok);
    assert_eq!(detection.version.as_deref(), Some("0.48.2"));
    assert_eq!(
        detection.source.as_deref(),
        Some("/Applications/Cursor.app")
    );
    assert_eq!(
        probe.asked(),
        ["exists /Applications/Cursor.app"],
        "the agent command is never consulted (N-7)"
    );
    assert_eq!(
        detect(AgentId::Cursor, &FakeProbe::new(Os::Macos), None).status,
        Status::Missing
    );
    let windows = FakeProbe::new(Os::Windows).bundle("/Applications/Cursor.app");
    assert_eq!(
        detect(AgentId::Cursor, &windows, None).status,
        Status::Missing
    );

    // Linux requires verified CLI lookup (never accepts empty files or unverified paths)
    let home = FakeProbe::new(Os::Linux).home();
    let empty_linux_file = FakeProbe::new(Os::Linux).file(home.join(".local/bin/cursor-agent"), "");
    assert_eq!(
        detect(AgentId::Cursor, &empty_linux_file, None).status,
        Status::Missing,
        "empty Linux ~/.local/bin/cursor-agent must not be reported as installed (L2-C5)"
    );

    // Windows PATH `cursor` exiting 1 must not be reported as installed (L2-C5)
    let failed_win_cursor = FakeProbe::new(Os::Windows)
        .program("cursor", "/bin/cursor")
        .run("/bin/cursor --version", Some(1), "", "unrelated");
    assert_eq!(
        detect(AgentId::Cursor, &failed_win_cursor, None).status,
        Status::Missing
    );

    // Continuing to verified subsequent candidate after PATH `cursor` mismatch (L2-C5)
    let fallback_to_verified = FakeProbe::new(Os::Linux)
        .program("cursor", "/usr/local/bin/cursor")
        .run("/usr/local/bin/cursor --version", Some(1), "", "wrong tool")
        .located(
            "cursor",
            std::path::Path::new("/usr/bin"),
            "/usr/bin/cursor",
        )
        .run(
            "/usr/bin/cursor --version",
            Some(0),
            "0.48.2\n0123456789abcdef0123456789abcdef01234567\nx64\n",
            "",
        );
    let detected_linux = detect(AgentId::Cursor, &fallback_to_verified, None);
    assert_eq!(detected_linux.status, Status::Ok);
    assert_eq!(detected_linux.version.as_deref(), Some("0.48.2"));
    assert_eq!(detected_linux.source.as_deref(), Some("/usr/bin/cursor"));

    // Verified cursor-agent CLI detection and strict status parsing (L2-C6)
    let cli_signed_out = FakeProbe::new(Os::Macos)
        .env("CURSOR_API_KEY", "synthetic-cursor-key")
        .program("cursor-agent", "/bin/cursor-agent")
        .run("/bin/cursor-agent --help", Some(0), "Cursor Agent CLI", "")
        .run("/bin/cursor-agent --version", Some(0), "1.2.3", "")
        .run("/bin/cursor-agent status", Some(0), "Unauthenticated\n", "");
    let check = probed(AgentId::Cursor, &cli_signed_out, None);
    assert_eq!(
        check.status(),
        Status::NotSignedIn,
        "Unauthenticated must never match 'authenticated' or be masked by CURSOR_API_KEY (L2-C6)"
    );
    assert_eq!(check.detection.version.as_deref(), Some("1.2.3"));

    // Ambiguous cursor-agent output + CURSOR_API_KEY -> Unknown (never SignedIn)
    let cli_ambiguous = FakeProbe::new(Os::Macos)
        .env("CURSOR_API_KEY", "synthetic-cursor-key")
        .forbid_read(
            home.join(".cursor/cli-config.json"),
            r#"{"accessToken":"synthetic-secret"}"#,
        )
        .program("cursor-agent", "/bin/cursor-agent")
        .run("/bin/cursor-agent --help", Some(0), "Cursor Agent CLI", "")
        .run("/bin/cursor-agent --version", Some(0), "1.2.3", "")
        .run(
            "/bin/cursor-agent status",
            Some(0),
            "Check authenticated endpoints in docs\n",
            "",
        );
    let check = probed(AgentId::Cursor, &cli_ambiguous, None);
    assert_eq!(check.status(), Status::SignInUnknown);

    // Negative values after affirmative labels must yield NotSignedIn, never SignedIn (L2-C6)
    for negative_status in [
        "Authenticated: false (token expired)\n",
        "Authenticated: no\n",
        "Status: logged in: false\n",
    ] {
        let probe = FakeProbe::new(Os::Macos)
            .program("cursor-agent", "/bin/cursor-agent")
            .run("/bin/cursor-agent --help", Some(0), "Cursor Agent CLI", "")
            .run("/bin/cursor-agent --version", Some(0), "1.2.3", "")
            .run("/bin/cursor-agent status", Some(0), negative_status, "");
        assert_eq!(
            probed(AgentId::Cursor, &probe, None).status(),
            Status::NotSignedIn,
            "negative field value {negative_status:?} must map to NotSignedIn (L2-C6)"
        );
    }

    // Positive controls after affirmative labels must yield Ok (L2-C6)
    for positive_status in ["Authenticated: true\n", "Logged in as user@example.com\n"] {
        let probe = FakeProbe::new(Os::Macos)
            .program("cursor-agent", "/bin/cursor-agent")
            .run("/bin/cursor-agent --help", Some(0), "Cursor Agent CLI", "")
            .run("/bin/cursor-agent --version", Some(0), "1.2.3", "")
            .run("/bin/cursor-agent status", Some(0), positive_status, "");
        assert_eq!(
            probed(AgentId::Cursor, &probe, None).status(),
            Status::Ok,
            "affirmative status {positive_status:?} must map to Ok (L2-C6)"
        );
    }
}

#[test]
fn grok_detects_on_path_or_default_folder_and_checks_auth_without_leaking_output() {
    let home = FakeProbe::new(Os::Macos).home();
    let default_bin = home.join(".grok").join("bin");
    let grok_path = default_bin.join("grok");
    let grok_str = grok_path.to_string_lossy().into_owned();

    // Signed out via `grok models` (even if XAI_API_KEY is set, live negative wins - L2-C4)
    let signed_out = FakeProbe::new(Os::Macos)
        .env("XAI_API_KEY", "synthetic-xai-key")
        .located("grok", &default_bin, &grok_str)
        .run(
            &format!("{grok_str} --version"),
            Some(0),
            "grok 1.0.112 (87734434fd21) [stable]\n",
            "",
        )
        .run(
            &format!("{grok_str} models"),
            Some(0),
            "You are not authenticated.\n\nDefault model: grok-4.5\n",
            "",
        );
    let check = probed(AgentId::Grok, &signed_out, None);
    assert_eq!(check.status(), Status::NotSignedIn);
    assert_eq!(
        check.detection.version.as_deref(),
        Some("grok 1.0.112 (87734434fd21) [stable]")
    );

    // Failed `grok models` + generic auth.json metadata must NEVER yield SignedIn or read auth.json (L2-C2, L2-C4)
    let failed_models = FakeProbe::new(Os::Macos)
        .env("XAI_API_KEY", "synthetic-xai-key")
        .forbid_read(home.join(".grok/auth.json"), r#"{"theme":"dark"}"#)
        .program("grok", "/bin/grok")
        .run("/bin/grok --version", Some(0), "grok 1.0.112\n", "")
        .run("/bin/grok models", Some(1), "", "offline");
    let check = probed(AgentId::Grok, &failed_models, None);
    assert_eq!(check.status(), Status::SignInUnknown);

    // Arbitrary bullet `- Run grok login` must NOT yield SignedIn (L2-C4)
    let bullet_login = FakeProbe::new(Os::Macos)
        .program("grok", "/bin/grok")
        .run("/bin/grok --version", Some(0), "grok 1.0.112\n", "")
        .run("/bin/grok models", Some(0), "- Run grok login\n", "");
    let check = probed(AgentId::Grok, &bullet_login, None);
    assert_eq!(check.status(), Status::NotSignedIn);

    // Signed in via authenticated `grok models` with structured Available models section
    let authed = FakeProbe::new(Os::Macos)
        .program("grok", "/bin/grok")
        .run("/bin/grok --version", Some(0), "grok 1.0.112\n", "")
        .run(
            "/bin/grok models",
            Some(0),
            "Default model: grok-4.5\nAvailable models:\n  * grok-4.5 (default)\n",
            "",
        );
    let check = probed(AgentId::Grok, &authed, None);
    assert_eq!(check.status(), Status::Ok);

    // Foreign binaries (including `grok log parser`) are rejected as unidentified with version=None (L2-C1)
    for foreign_out in ["some-other-tool 0.1.0\n", "grok log parser\n"] {
        let foreign = FakeProbe::new(Os::Macos).program("grok", "/bin/grok").run(
            "/bin/grok --version",
            Some(0),
            foreign_out,
            "",
        );
        let check = probed(AgentId::Grok, &foreign, None);
        assert_eq!(check.status(), Status::Error, "{foreign_out}");
        assert_eq!(check.detection.version, None, "{foreign_out}");
        assert_eq!(
            check.problem().map(Coded::code),
            Some("OAH_AGENT_UNIDENTIFIED")
        );
    }
}

#[test]
fn gemini_distinguishes_signed_out_and_unverifiable_without_promoting_config_or_reading_creds() {
    let home = FakeProbe::new(Os::Macos).home();
    let base = || {
        FakeProbe::new(Os::Macos)
            .program("gemini", "/bin/gemini")
            .run("/bin/gemini --version", Some(0), "0.72.1\n", "")
    };

    // 1. Conclusive absence (no creds, no accounts, no selectedType, no env) -> SignedOut
    assert_eq!(
        probed(AgentId::Gemini, &base(), None).status(),
        Status::NotSignedIn
    );

    // Benign settings without auth method still counts as conclusive absence -> SignedOut
    let benign_settings = base().file(home.join(".gemini/settings.json"), r#"{"theme":"dark"}"#);
    assert_eq!(
        probed(AgentId::Gemini, &benign_settings, None).status(),
        Status::NotSignedIn
    );

    // 2. Lone selectedType=vertex-ai must NEVER promote to SignedIn (L2-C3)
    let vertex_setting = base().file(
        home.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"vertex-ai"}}}"#,
    );
    assert_eq!(
        probed(AgentId::Gemini, &vertex_setting, None).status(),
        Status::SignInUnknown
    );

    // 3. Expired synthetic token + personal non-Gmail address must NEVER open oauth_creds or promote to SignedIn (L2-C2, L2-C3)
    let outlook_account = format!(r#"{{"active":"synthetic@{}"}}"#, "outlook.com");
    let expired_outlook = base()
        .forbid_read(
            home.join(".gemini/oauth_creds.json"),
            r#"{"access_token":"synthetic","expiry_date":1}"#,
        )
        .forbid_read(home.join(".gemini/google_accounts.json"), &outlook_account);
    assert_eq!(
        probed(AgentId::Gemini, &expired_outlook, None).status(),
        Status::SignInUnknown
    );

    // 4. Personal consumer account -> Unverifiable (SignInUnknown) without opening creds
    let consumer_account = format!(r#"{{"active":"user@{}","old":[]}}"#, "gmail.com");
    let personal = base()
        .forbid_read(
            home.join(".gemini/oauth_creds.json"),
            r#"{"access_token":"synthetic-token"}"#,
        )
        .forbid_read(home.join(".gemini/google_accounts.json"), &consumer_account);
    assert_eq!(
        probed(AgentId::Gemini, &personal, None).status(),
        Status::SignInUnknown
    );

    // 5. Malformed google_accounts.json alone -> Unverifiable (NEVER SignedOut, L2-C3)
    let malformed_accounts = base().forbid_read(home.join(".gemini/google_accounts.json"), "{");
    assert_eq!(
        probed(AgentId::Gemini, &malformed_accounts, None).status(),
        Status::SignInUnknown
    );

    // 6. API key or Vertex env vars alone -> Unverifiable (NEVER SignedIn)
    let api_key = base().env("GEMINI_API_KEY", "synthetic-gemini-key");
    assert_eq!(
        probed(AgentId::Gemini, &api_key, None).status(),
        Status::SignInUnknown
    );
    let vertex_env = base()
        .env("GOOGLE_GENAI_USE_VERTEXAI", "true")
        .env("GOOGLE_CLOUD_PROJECT", "synthetic-project");
    assert_eq!(
        probed(AgentId::Gemini, &vertex_env, None).status(),
        Status::SignInUnknown
    );
}

#[test]
fn copilot_keeps_gh_extensions_and_generic_gh_auth_separate_from_standalone_cli() {
    let home = FakeProbe::new(Os::Macos).home();

    // Third-party gh extension `gh copilot-tools` + gh auth status -> Missing (NEVER installed/signed in, L2-C7)
    let unrelated_ext = FakeProbe::new(Os::Macos)
        .program("gh", "/opt/homebrew/bin/gh")
        .run(
            "/opt/homebrew/bin/gh extension list",
            Some(0),
            "gh copilot-tools\tother/gh-copilot-tools\tv1\n",
            "",
        )
        .run("/opt/homebrew/bin/gh auth status", Some(0), "", "");
    let check = probed(AgentId::Copilot, &unrelated_ext, None);
    assert_eq!(check.status(), Status::Missing);

    // Even exact `github/gh-copilot` extension does NOT provide standalone `copilot` CLI / `copilot login` (L2-C7)
    let official_ext = FakeProbe::new(Os::Macos)
        .program("gh", "/opt/homebrew/bin/gh")
        .run(
            "/opt/homebrew/bin/gh extension list",
            Some(0),
            "gh copilot\tgithub/gh-copilot\tv1.0.5\n",
            "",
        )
        .run("/opt/homebrew/bin/gh auth status", Some(0), "", "");
    let check = probed(AgentId::Copilot, &official_ext, None);
    assert_eq!(check.status(), Status::Missing);

    // Standalone copilot with failing RPC must NEVER read hosts.yml or fall back to GH_TOKEN / gh auth status (L2-C2, L2-C7)
    let hosts_and_gh = FakeProbe::new(Os::Macos)
        .env("GH_TOKEN", "synthetic-gh-token")
        .program("copilot", "/bin/copilot")
        .program("gh", "/opt/homebrew/bin/gh")
        .run(
            "/bin/copilot version",
            Some(0),
            "GitHub Copilot CLI 1.0.90.\n",
            "",
        )
        .run("/opt/homebrew/bin/gh auth status", Some(0), "", "")
        .forbid_read(
            home.join(".config/gh/hosts.yml"),
            "github.com:\n    git_protocol: https\nexample.test:\n    user: synthetic\n",
        );
    let check = probed(AgentId::Copilot, &hosts_and_gh, None);
    assert_eq!(check.status(), Status::SignInUnknown);

    // Standalone copilot with authoritative JSON-RPC auth.getStatus
    let rpc_ok_body = r#"{"jsonrpc":"2.0","id":1,"result":{"isAuthenticated":true}}"#;
    let rpc_ok = format!("Content-Length: {}\r\n\r\n{rpc_ok_body}", rpc_ok_body.len());
    let authed_rpc = FakeProbe::new(Os::Macos)
        .program("copilot", "/bin/copilot")
        .run(
            "/bin/copilot version",
            Some(0),
            "GitHub Copilot CLI 1.0.117\n",
            "",
        )
        .run_with_input(
            "/bin/copilot --headless --stdio --no-auto-update",
            Some(0),
            &rpc_ok,
            "",
        );
    assert_eq!(
        probed(AgentId::Copilot, &authed_rpc, None).status(),
        Status::Ok
    );
}

#[test]
fn version_errors_and_untrusted_stderr_never_leak_sentinels_into_dto() {
    use oah_core::agents::Probe;
    use oah_core::dto::AgentStatusDto;
    use std::time::UNIX_EPOCH;

    let secret_sentinel = format!("{}={}", "XAI_API_KEY", "test-sentinel-value");

    let cases: Vec<(AgentId, FakeProbe)> = vec![
        (
            AgentId::Grok,
            FakeProbe::new(Os::Linux).program("grok", "/bin/grok").run(
                "/bin/grok --version",
                Some(1),
                "",
                &secret_sentinel,
            ),
        ),
        (
            AgentId::Grok,
            FakeProbe::new(Os::Linux).program("grok", "/bin/grok").run(
                "/bin/grok --version",
                Some(1),
                &secret_sentinel,
                "",
            ),
        ),
        (
            AgentId::Grok,
            FakeProbe::new(Os::Linux).program("grok", "/bin/grok").run(
                "/bin/grok --version",
                Some(0),
                "",
                &secret_sentinel,
            ),
        ),
        (
            AgentId::Grok,
            FakeProbe::new(Os::Linux).program("grok", "/bin/grok").run(
                "/bin/grok --version",
                Some(0),
                &format!("grok 1.0.112 {secret_sentinel}"),
                "",
            ),
        ),
        (
            AgentId::Gemini,
            FakeProbe::new(Os::Macos)
                .program("gemini", "/bin/gemini")
                .run("/bin/gemini --version", Some(1), "", &secret_sentinel),
        ),
        (
            AgentId::Gemini,
            FakeProbe::new(Os::Macos)
                .program("gemini", "/bin/gemini")
                .run("/bin/gemini --version", Some(0), &secret_sentinel, ""),
        ),
        (
            AgentId::Copilot,
            FakeProbe::new(Os::Macos)
                .program("copilot", "/bin/copilot")
                .run("/bin/copilot version", Some(1), "", &secret_sentinel),
        ),
        (
            AgentId::Opencode,
            FakeProbe::new(Os::Macos)
                .program("opencode", "/bin/opencode")
                .run("/bin/opencode --version", Some(0), &secret_sentinel, ""),
        ),
    ];

    for (id, probe) in cases {
        let check = probed(id, &probe, None);
        let dto = AgentStatusDto::new(Probe::env(&probe), &check, probe.os(), UNIX_EPOCH);
        let json = serde_json::to_string(&dto).unwrap();
        assert!(
            !json.contains(&secret_sentinel),
            "sentinel leaked in serialized AgentStatusDto for {id:?}: {json}"
        );
        if dto.version.is_some() {
            assert!(!dto.version.as_deref().unwrap().contains(&secret_sentinel));
        }
    }
}

#[test]
fn routine_probes_never_open_credential_files_for_reading() {
    for os in [Os::Macos, Os::Linux, Os::Windows] {
        let home = FakeProbe::new(os).home();
        let spy = FakeProbe::new(os)
            .forbid_read(
                home.join(".gemini/oauth_creds.json"),
                r#"{"access_token":"synthetic-oauth-secret"}"#,
            )
            .forbid_read(
                home.join(".gemini/google_accounts.json"),
                r#"{"active":"synthetic@example.test"}"#,
            )
            .forbid_read(
                home.join(".grok/auth.json"),
                r#"{"token":"synthetic-grok-secret"}"#,
            )
            .forbid_read(
                home.join(".cursor/cli-config.json"),
                r#"{"accessToken":"synthetic-cursor-secret"}"#,
            )
            .forbid_read(
                home.join(".config/cursor/auth.json"),
                r#"{"authToken":"synthetic-cursor-secret"}"#,
            )
            .forbid_read(
                home.join(".config/gh/hosts.yml"),
                "github.com:\n    oauth_token: synthetic-gh-secret\n",
            )
            .program("claude", "/bin/claude")
            .run(
                "/bin/claude --version",
                Some(0),
                "2.1.329 (Claude Code)",
                "",
            )
            .run(
                "/bin/claude auth status",
                Some(0),
                r#"{"loggedIn":true}"#,
                "",
            )
            .program("codex", "/bin/codex")
            .run("/bin/codex --version", Some(0), "codex-cli 0.170.0", "")
            .run("/bin/codex login status", Some(0), "Logged in", "")
            .program("gemini", "/bin/gemini")
            .run("/bin/gemini --version", Some(0), "0.72.1", "")
            .program("copilot", "/bin/copilot")
            .run(
                "/bin/copilot version",
                Some(0),
                "GitHub Copilot CLI 1.0.117",
                "",
            )
            .program("opencode", "/bin/opencode")
            .run("/bin/opencode --version", Some(0), "opencode v2.4.1", "")
            .program("agy", "/bin/agy")
            .run(
                "/bin/agy login --help",
                Some(0),
                "  --status  Check status\n",
                "",
            )
            .run("/bin/agy login --status", Some(0), "", "")
            .program("cursor-agent", "/bin/cursor-agent")
            .run("/bin/cursor-agent --help", Some(0), "Cursor Agent", "")
            .run("/bin/cursor-agent --version", Some(0), "1.2.3", "")
            .run(
                "/bin/cursor-agent status",
                Some(0),
                "Logged in as synthetic@example.test",
                "",
            )
            .program("grok", "/bin/grok")
            .run("/bin/grok --version", Some(0), "grok 1.0.112", "")
            .run("/bin/grok models", Some(1), "", "offline");

        for id in AgentId::ALL {
            let _ = probed(id, &spy, None);
        }
        assert!(
            spy.files_read().is_empty(),
            "unexpected file reads on {os:?}: {:?}",
            spy.files_read()
        );
    }
}

#[test]
fn the_v0_4_doctor_accepts_a_version_exactly_at_the_floor() {
    let node = oah_core::agents::catalog()
        .into_iter()
        .find(|tool| tool.name == "node")
        .unwrap();
    for (line, status) in [("v16.0.0\n", Status::Ok), ("v15.9.9\n", Status::TooOld)] {
        let probe = FakeProbe::new(Os::Macos).program("node", "/bin/node").run(
            "/bin/node --version",
            Some(0),
            line,
            "",
        );
        let row =
            oah_core::agents::doctor::check_tool(&node, &probe, Duration::from_secs(10), false);
        assert_eq!(row.status, status, "{line}");
    }
}
