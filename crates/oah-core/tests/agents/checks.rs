use crate::{fake_agents::FakeProbe, session};
use oah_core::agents::{CapabilityName as Cap, Os};
use oah_core::config::AgentId;
use oah_core::dto::{CapabilityCheckReason as Reason, CapabilityCheckState as State};

#[test]
fn every_agent_can_run_every_diagnostic_and_reports_a_missing_install() {
    let machine = FakeProbe::new(Os::Macos);
    let state = session::session();
    for id in AgentId::ALL {
        let mut request = session::req(&[id], false, false);
        request.capability_checks = Some(Cap::ALL.to_vec());
        let rows = session::probe(&state, request, &machine);
        let [row] = rows.as_slice() else {
            panic!("the diagnostic checked more than the selected agent");
        };
        assert_eq!(row.id.0, id);
        assert_eq!(row.capability_results.len(), Cap::ALL.len());
        for capability in Cap::ALL {
            let result = row.capability_results[&capability];
            assert_eq!(result.reason, Reason::NotInstalled);
            assert_eq!(
                result.state,
                if capability == Cap::Detect {
                    State::Failed
                } else {
                    State::Unavailable
                }
            );
        }
    }
    assert!(machine.ran().is_empty());
}

#[test]
fn an_explicit_check_reads_the_new_windows_npm_path_and_the_result_is_scoped() {
    let state = session::session();
    let initial = FakeProbe::new(Os::Windows);
    let appdata = initial.home().join("AppData/Roaming");
    let folder = appdata.join("npm");
    let file = folder.join("gemini.cmd");
    let call = format!("{} --version", file.display());
    let machine = initial
        .env("APPDATA", appdata.to_str().unwrap())
        .located("gemini", &folder, file.to_str().unwrap())
        .run(&call, Some(0), "0.71.1", "");
    let mut request = session::req(&[AgentId::Gemini], false, false);
    request.capability_checks = Some(vec![Cap::Detect]);
    let rows = session::probe(&state, request, &machine);
    assert!(rows[0].installed);
    assert_eq!(
        rows[0].capability_results[&Cap::Detect].state,
        State::Verified
    );
    assert_eq!(rows[0].capability_results.len(), 1);
    assert_eq!(machine.ran(), [call]);
    assert!(!machine.asked().iter().any(|call| call.contains("copilot")));
}

#[test]
fn cursor_windows_diagnoses_the_user_installer_path() {
    let state = session::session();
    let initial = FakeProbe::new(Os::Windows);
    let local = initial.home().join("AppData/Local");
    let cursor = local.join("Programs/cursor/Cursor.exe");
    let machine = initial
        .env("LOCALAPPDATA", local.to_str().unwrap())
        .bundle(cursor.to_str().unwrap());
    let mut request = session::req(&[AgentId::Cursor], false, false);
    request.capability_checks = Some(vec![Cap::Detect, Cap::SignIn]);
    let rows = session::probe(&state, request, &machine);
    assert_eq!(
        rows[0].capability_results[&Cap::Detect].state,
        State::Verified
    );
    assert_eq!(
        rows[0].capability_results[&Cap::SignIn].state,
        State::Unavailable
    );
    assert!(machine.ran().is_empty());
}

#[test]
fn a_new_sign_out_check_replaces_the_older_signed_in_diagnostic() {
    let state = session::session();
    let mut explicit = session::req(&[AgentId::Claude], false, false);
    explicit.capability_checks = Some(vec![Cap::SignIn]);
    let checked = session::probe(
        &state,
        explicit,
        &session::claude(session::CLAUDE_VERSION, true),
    );
    let previous = checked[0].capability_results[&Cap::SignIn];
    assert_eq!(previous.reason, Reason::SignedIn);
    let rescanned = session::probe(
        &state,
        session::req(&[AgentId::Claude], true, false),
        &session::claude(session::CLAUDE_VERSION, false),
    );
    let latest = rescanned[0].capability_results[&Cap::SignIn];
    assert_eq!(latest.reason, Reason::SignedOut);
    assert_eq!(latest.state, State::Failed);
    assert!(latest.revision.unwrap() > previous.revision.unwrap());
}

#[cfg(unix)]
#[test]
fn codex_model_read_matches_the_pickers_effective_legacy_setting() {
    use crate::machine::{Machine, probe};
    use oah_core::app::agent_maintenance;
    use oah_core::dto::{AgentIdDto, AgentMaintenanceAction, AgentMaintenanceReq};
    use std::fs;

    let machine = Machine::new();
    machine.script(
        &machine.bin,
        "codex",
        r#"
case "$*" in
  '--version') echo 'codex-cli 0.128.0' ;;
  'debug models') echo '{"models":[{"slug":"gpt-global","visibility":"list"},{"slug":"gpt-old","visibility":"list"}]}' ;;
  *) exit 70 ;;
esac
"#,
    );
    let directory = machine.home.join(".codex");
    fs::create_dir(&directory).unwrap();
    let config = directory.join("config.toml");
    let state = machine.session();
    let id = AgentId::Codex;
    for (contents, expected) in [
        ("model = \"gpt-global\"\n", "gpt-global"),
        (
            "profile = \"work\"\nmodel = \"gpt-global\"\n[profiles.work]\n",
            "gpt-global",
        ),
        (
            "profile = \"work\"\nmodel = \"gpt-global\"\n[profiles.work]\nmodel = \"gpt-old\"\n",
            "gpt-old",
        ),
        (
            "profile = \"work\"\n[profiles.work]\nmodel = \"gpt-old\"\n",
            "gpt-old",
        ),
    ] {
        fs::write(&config, contents).unwrap();
        let picker = agent_maintenance(
            &state,
            AgentMaintenanceReq {
                agent: AgentIdDto(id),
                action: AgentMaintenanceAction::ListModels,
                model: None,
                update_offer: None,
            },
        );
        assert_eq!(
            picker.current_model.as_deref(),
            Some(expected),
            "{contents}"
        );

        let mut request = session::req(&[id], false, false);
        request.capability_checks = Some(vec![Cap::ModelRead]);
        let rows = probe(&machine, &state, request);
        let result = rows[0].capability_results[&Cap::ModelRead];
        assert_eq!(result.reason, Reason::SettingsVerified, "{contents}");
        assert_eq!(result.state, State::Verified, "{contents}");
    }
}

#[test]
fn codex_native_skill_check_requires_structured_settings() {
    let folder = tempfile::tempdir().unwrap();
    let config = folder.path().join("config.toml");
    let machine = FakeProbe::new(Os::Macos)
        .env("CODEX_HOME", folder.path().to_str().unwrap())
        .program("codex", "/bin/codex")
        .run("/bin/codex --version", Some(0), "codex-cli 0.128.0", "");
    let state = session::session();
    let mut request = session::req(&[AgentId::Codex], false, false);
    request.capability_checks = Some(vec![Cap::NativeSwitch]);

    for (contents, expected) in [
        (
            "[[skills.config]]\npath = 'demo/SKILL.md'\nenabled = false\n",
            (State::Verified, Reason::SettingsVerified),
        ),
        (
            "[skills]\nconfig = [{ path = 'demo/SKILL.md', enabled = true }]\n",
            (State::Verified, Reason::SettingsVerified),
        ),
        (
            "[[skills.config]]\nname = 'demo'\nenabled = false\n",
            (State::Verified, Reason::SettingsVerified),
        ),
        (
            "[skills]\nconfig = []\n",
            (State::Unavailable, Reason::NoConfiguration),
        ),
        (
            "[skills]\nconfig = [true]\n",
            (State::Failed, Reason::InvalidConfiguration),
        ),
        (
            "[[skills.config]]\npath = 'demo/SKILL.md'\nenabled = 'false'\n",
            (State::Failed, Reason::InvalidConfiguration),
        ),
        (
            "[[skills.config]]\nname = 'demo'\n",
            (State::Failed, Reason::InvalidConfiguration),
        ),
        (
            "[[skills.config]]\npath = 'demo/SKILL.md'\nname = 'demo'\nenabled = false\n",
            (State::Failed, Reason::InvalidConfiguration),
        ),
        (
            "[[skills.config]]\nname = 'demo'\nenabled = false\nunknown = false\n",
            (State::Failed, Reason::InvalidConfiguration),
        ),
    ] {
        std::fs::write(&config, contents).unwrap();
        let rows = session::probe(&state, request.clone(), &machine);
        let result = rows[0].capability_results[&Cap::NativeSwitch];
        assert_eq!((result.state, result.reason), expected, "{contents}");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), contents);
    }
}

#[test]
fn opencode_single_row_checks_run_only_the_selected_service_query() {
    let id = AgentId::Opencode;
    let version = "/bin/opencode --version";
    let auth = "/bin/opencode auth list --format json --log-level error";
    let model = "/bin/opencode api GET /api/model/default --log-level error";
    let machine = |connections, default_model| {
        FakeProbe::new(Os::Macos)
            .program("opencode", "/bin/opencode")
            .run(version, Some(0), "opencode v2.4.1", "")
            .run(auth, Some(0), connections, "")
            .run(model, Some(0), default_model, "")
    };
    for (capability, command, reason, expected_state) in [
        (
            Cap::SignIn,
            auth,
            Reason::NoSavedConnections,
            State::Unavailable,
        ),
        (
            Cap::ModelRead,
            model,
            Reason::SettingsVerified,
            State::Verified,
        ),
    ] {
        let state = session::session();
        let mut request = session::req(&[id], false, false);
        request.capability_checks = Some(vec![capability]);
        let mut combined = session::req(&[id], false, false);
        combined.opencode_details = Some(true);
        let initial = machine(
            r#"[{"connections":[{}]}]"#,
            r#"{"data":{"providerID":"synthetic","modelID":"combined"}}"#,
        );
        let rows = session::probe(&state, combined, &initial);
        let details = rows[0].opencode.as_ref().unwrap();
        assert!(details.checked);
        assert_eq!(details.saved_connections, Some(1));
        assert_eq!(details.default_model.as_deref(), Some("synthetic/combined"));

        let check = machine(
            "[]",
            r#"{"data":{"providerID":"synthetic","modelID":"row"}}"#,
        );
        let rows = session::probe(&state, request, &check);
        assert_eq!(check.ran(), [version, command]);
        let result = rows[0].capability_results[&capability];
        assert_eq!(result.reason, reason);
        assert_eq!(result.state, expected_state);
        let expected_opencode = if capability == Cap::SignIn {
            oah_core::agents::OpenCodeDetails {
                checked: true,
                saved_connections: Some(0),
                default_model: Some(String::from("synthetic/combined")),
            }
        } else {
            details.clone()
        };
        assert_eq!(
            session::list(&state)[0].opencode.as_ref(),
            Some(&expected_opencode)
        );
    }
}

#[test]
fn opencode_scoped_sign_in_updates_cached_connection_count_while_preserving_default_model() {
    let id = AgentId::Opencode;
    let version = "/bin/opencode --version";
    let auth = "/bin/opencode auth list --format json --log-level error";
    let model = "/bin/opencode api GET /api/model/default --log-level error";
    let machine = |auth_exit, connections, default_model| {
        FakeProbe::new(Os::Macos)
            .program("opencode", "/bin/opencode")
            .run(version, Some(0), "opencode v2.5.1", "")
            .run(auth, auth_exit, connections, "")
            .run(model, Some(0), default_model, "")
    };

    let state = session::session();
    let mut full = session::req(&[id], false, false);
    full.opencode_details = Some(true);
    let initial = machine(
        Some(0),
        r#"[{"connections":[{"type":"credential"}]}]"#,
        r#"{"data":{"providerID":"synthetic","modelID":"combined"}}"#,
    );
    let rows = session::probe(&state, full, &initial);
    let details = rows[0].opencode.as_ref().unwrap();
    assert_eq!(
        (
            details.checked,
            details.saved_connections,
            details.default_model.as_deref()
        ),
        (true, Some(1), Some("synthetic/combined"))
    );

    let mut scoped = session::req(&[id], false, false);
    scoped.capability_checks = Some(vec![Cap::SignIn]);

    // Positive-to-positive (1 -> 4), zero (4 -> 0), and failed read (0 -> None) all update cached count while
    // running only the auth query and preserving the prior full details default_model.
    for (auth_exit, payload, expected_count, expected_state, expected_reason) in [
        (
            Some(0),
            r#"[{"connections":[{}]},{"connections":[{},{},{}]}]"#,
            Some(4),
            State::Unavailable,
            Reason::SavedConnections,
        ),
        (
            Some(0),
            "[]",
            Some(0),
            State::Unavailable,
            Reason::NoSavedConnections,
        ),
        (Some(1), "", None, State::Failed, Reason::SignInFailed),
    ] {
        let probe = machine(
            auth_exit,
            payload,
            r#"{"data":{"providerID":"synthetic","modelID":"ignored-row"}}"#,
        );
        let rows = session::probe(&state, scoped.clone(), &probe);
        assert_eq!(probe.ran(), [version, auth]);
        let result = rows[0].capability_results[&Cap::SignIn];
        assert_eq!(
            (result.state, result.reason),
            (expected_state, expected_reason)
        );
        for snapshot in [&rows[0], &session::list(&state)[0]] {
            let cached = snapshot.opencode.as_ref().unwrap();
            assert!(cached.checked);
            assert_eq!(cached.saved_connections, expected_count);
            assert_eq!(cached.default_model.as_deref(), Some("synthetic/combined"));
        }
    }
}

/// The rows the Desktop window checks by itself for an installed agent (`automaticKeys` in
/// apps/desktop/ui/src/agentWork.ts): everything but detection and sign-in, which the agent scan answers.
const AUTOMATIC: [Cap; 6] = [
    Cap::SkillsLink,
    Cap::NativeSwitch,
    Cap::ModelRead,
    Cap::ModelWrite,
    Cap::HookPrompt,
    Cap::PackUpdate,
];
/// OpenCode's automatic rows: its sign-in, default model and plug-in command go through its own service.
const OPENCODE_AUTOMATIC: [Cap; 4] = [
    Cap::SkillsLink,
    Cap::NativeSwitch,
    Cap::ModelWrite,
    Cap::HookPrompt,
];

#[test]
fn automatic_rows_are_bounded_reads_that_survive_rescans_and_clear_on_a_new_installation() {
    let state = session::session();
    let plugin_help = "/bin/claude plugin --help";
    let machine = session::claude(session::CLAUDE_VERSION, true).run(
        plugin_help,
        Some(0),
        "Usage: claude plugin [command]\n  update  Update an installed plugin\n",
        "",
    );
    let mut automatic = session::req(&[AgentId::Claude], false, false);
    automatic.capability_checks = Some(AUTOMATIC.to_vec());
    let rows = session::probe(&state, automatic, &machine);
    // A bounded read: the version and the plug-in command's help, never sign-in, an install or an update.
    assert_eq!(machine.ran(), ["/bin/claude --version", plugin_help]);
    let checked = rows[0].capability_results.clone();
    assert_eq!(checked.len(), AUTOMATIC.len());
    assert_eq!(
        (
            checked[&Cap::PackUpdate].state,
            checked[&Cap::PackUpdate].reason
        ),
        (State::Verified, Reason::UpdateCommandFound)
    );

    // A rescan and a focus probe of the same installation (the refresh step sends the rescan request) keep them.
    for (sign_in, focus) in [(true, false), (true, true)] {
        let rows = session::probe(
            &state,
            session::req(&[AgentId::Claude], sign_in, focus),
            &session::claude(session::CLAUDE_VERSION, true),
        );
        for capability in AUTOMATIC {
            assert_eq!(
                rows[0].capability_results.get(&capability),
                checked.get(&capability),
                "{capability:?} after sign_in={sign_in} focus={focus}"
            );
        }
    }

    // Another version is another installation: no result of the old one is claimed for it.
    let rows = session::probe(
        &state,
        session::req(&[AgentId::Claude], true, false),
        &session::claude("2.1.340 (Claude Code)\n", true),
    );
    for capability in AUTOMATIC {
        assert!(
            !rows[0].capability_results.contains_key(&capability),
            "{capability:?} kept across an installation change"
        );
    }
}

#[test]
fn opencode_automatic_rows_never_start_its_service() {
    let machine = FakeProbe::new(Os::Macos)
        .program("opencode", "/bin/opencode")
        .run("/bin/opencode --version", Some(0), "opencode v2.4.1", "");
    let state = session::session();
    let mut automatic = session::req(&[AgentId::Opencode], false, false);
    automatic.capability_checks = Some(OPENCODE_AUTOMATIC.to_vec());
    let rows = session::probe(&state, automatic, &machine);
    assert_eq!(machine.ran(), ["/bin/opencode --version"]);
    assert_eq!(rows[0].capability_results.len(), OPENCODE_AUTOMATIC.len());
    assert!(
        !rows[0]
            .opencode
            .as_ref()
            .is_some_and(|details| details.checked)
    );
}
