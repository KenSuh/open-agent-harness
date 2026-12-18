// 감지 판정 시험: 버전 실행 실패·정체 확인·찾지 못함·거절된 shim, 확인된 상태 명령이 없는 다섯 에이전트의 감지를 미리 적은 결과로 본다.
use crate::adapters::probed;
use crate::fake_agents::FakeProbe;
use oah_core::agents::{
    AgentError, Failure, Os, Resolution, RunError, Status, detect, installed,
};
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
    assert_eq!(detection.version.as_deref(), Some("codex-cli 0.1.0"));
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
            "<plist><dict><key>CFBundleShortVersionString</key><string>0.48.2</string></dict></plist>",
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

    // Linux path detection and CURSOR_API_KEY sign-in
    let linux = FakeProbe::new(Os::Linux)
        .bundle("/usr/bin/cursor")
        .env("CURSOR_API_KEY", "synthetic-cursor-key");
    let check = probed(AgentId::Cursor, &linux, None);
    assert_eq!(check.status(), Status::Ok);
    assert_eq!(check.detection.source.as_deref(), Some("/usr/bin/cursor"));

    // Verified cursor-agent CLI detection and status check
    let cli = FakeProbe::new(Os::Macos)
        .program("cursor-agent", "/bin/cursor-agent")
        .run("/bin/cursor-agent --help", Some(0), "Cursor Agent CLI", "")
        .run("/bin/cursor-agent --version", Some(0), "1.2.3", "")
        .run(
            "/bin/cursor-agent status",
            Some(1),
            "Not logged in. Run cursor-agent login.",
            "",
        );
    let check = probed(AgentId::Cursor, &cli, None);
    assert_eq!(check.status(), Status::NotSignedIn);
    assert_eq!(check.detection.version.as_deref(), Some("1.2.3"));
}

#[test]
fn grok_detects_on_path_or_default_folder_and_checks_auth_without_leaking_output() {
    let home = FakeProbe::new(Os::Macos).home();
    let default_bin = home.join(".grok").join("bin");
    let grok_path = default_bin.join("grok");
    let grok_str = grok_path.to_string_lossy().into_owned();

    // Signed out via `grok models`
    let signed_out = FakeProbe::new(Os::Macos)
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

    // Signed in via `XAI_API_KEY`
    let api_key = FakeProbe::new(Os::Macos)
        .env("XAI_API_KEY", "synthetic-xai-key")
        .program("grok", "/bin/grok")
        .run("/bin/grok --version", Some(0), "grok 1.0.112\n", "");
    let check = probed(AgentId::Grok, &api_key, None);
    assert_eq!(check.status(), Status::Ok);
    assert_eq!(api_key.ran(), ["/bin/grok --version"]);

    // Signed in via authenticated `grok models`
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

    // Foreign binary named `grok` is rejected as unidentified
    let foreign = FakeProbe::new(Os::Macos)
        .program("grok", "/bin/grok")
        .run("/bin/grok --version", Some(0), "some-other-tool 0.1.0\n", "");
    let check = probed(AgentId::Grok, &foreign, None);
    assert_eq!(check.status(), Status::Error);
    assert_eq!(
        check.problem().map(Coded::code),
        Some("OAH_AGENT_UNIDENTIFIED")
    );
}

#[test]
fn gemini_distinguishes_signed_out_unverifiable_and_workspace_signed_in() {
    let home = FakeProbe::new(Os::Macos).home();
    let base = || {
        FakeProbe::new(Os::Macos)
            .program("gemini", "/bin/gemini")
            .run("/bin/gemini --version", Some(0), "0.72.1\n", "")
    };

    // 1. Signed out (no creds, no accounts, no env)
    let signed_out = base();
    assert_eq!(
        probed(AgentId::Gemini, &signed_out, None).status(),
        Status::NotSignedIn
    );

    // 2. Personal consumer account -> Unverifiable (SignInUnknown)
    let consumer_account = format!(r#"{{"active":"user@{}","old":[]}}"#, "gmail.com");
    let personal = base()
        .file(
            home.join(".gemini/oauth_creds.json"),
            r#"{"access_token":"synthetic-token"}"#,
        )
        .file(home.join(".gemini/google_accounts.json"), &consumer_account);
    assert_eq!(
        probed(AgentId::Gemini, &personal, None).status(),
        Status::SignInUnknown
    );

    // 3. API key only -> Unverifiable (SignInUnknown)
    let api_key = base().env("GEMINI_API_KEY", "synthetic-gemini-key");
    assert_eq!(
        probed(AgentId::Gemini, &api_key, None).status(),
        Status::SignInUnknown
    );

    // 4. Google Workspace / Business domain with OAuth creds -> Signed in (Ok)
    let workspace = base()
        .file(
            home.join(".gemini/oauth_creds.json"),
            r#"{"access_token":"synthetic-token"}"#,
        )
        .file(
            home.join(".gemini/google_accounts.json"),
            r#"{"active":"dev@acme.example","old":[]}"#,
        );
    assert_eq!(
        probed(AgentId::Gemini, &workspace, None).status(),
        Status::Ok
    );

    // 5. Vertex AI enterprise env -> Signed in (Ok)
    let vertex = base()
        .env("GOOGLE_GENAI_USE_VERTEXAI", "true")
        .env("GOOGLE_CLOUD_PROJECT", "synthetic-project");
    assert_eq!(probed(AgentId::Gemini, &vertex, None).status(), Status::Ok);
}

#[test]
fn copilot_detects_gh_extension_and_checks_token_or_gh_auth() {
    let home = FakeProbe::new(Os::Macos).home();
    // gh copilot extension detection + gh auth status signed in
    let ext_probe = FakeProbe::new(Os::Macos)
        .program("gh", "/opt/homebrew/bin/gh")
        .run(
            "/opt/homebrew/bin/gh extension list",
            Some(0),
            "gh copilot\tgithub/gh-copilot\tv1.0.5\n",
            "",
        )
        .run("/opt/homebrew/bin/gh auth status", Some(0), "", "");
    let check = probed(AgentId::Copilot, &ext_probe, None);
    assert_eq!(check.status(), Status::Ok);
    assert_eq!(check.detection.version.as_deref(), Some("gh-copilot v1.0.5"));

    // Standalone copilot + hosts.yml fallback
    let hosts_probe = FakeProbe::new(Os::Macos)
        .program("copilot", "/bin/copilot")
        .run(
            "/bin/copilot version",
            Some(0),
            "GitHub Copilot CLI 1.0.90.\n",
            "",
        )
        .file(
            home.join(".config/gh/hosts.yml"),
            "github.com:\n    user: synthetic-user\n",
        );
    let check = probed(AgentId::Copilot, &hosts_probe, None);
    assert_eq!(check.status(), Status::Ok);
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
