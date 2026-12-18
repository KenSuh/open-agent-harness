use crate::machine::{Machine, probe, tree};
use crate::session::req;
use oah_core::agents::CapabilityName as Cap;
use oah_core::app::{self, Session};
use oah_core::config::AgentId;
use oah_core::dto::{
    AgentIdDto, AgentMaintenanceAction as Action, AgentMaintenanceReason as Reason,
    AgentMaintenanceReq, AgentMaintenanceResult, AgentMaintenanceState as State, AgentUpdateMode,
    CapabilityCheckReason as CheckReason, CapabilityCheckState as CheckState,
};
use oah_core::net::{RecordingTransport, Response};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;

fn care(
    session: &Session,
    id: AgentId,
    action: Action,
    model: Option<&str>,
) -> AgentMaintenanceResult {
    app::agent_maintenance(
        session,
        AgentMaintenanceReq {
            agent: AgentIdDto(id),
            action,
            model: model.map(str::to_owned),
            update_offer: None,
        },
    )
}

fn confirm_update(session: &Session, id: AgentId, offer: &str) -> AgentMaintenanceResult {
    app::agent_maintenance(
        session,
        serde_json::from_value(serde_json::json!({
            "agent": AgentIdDto(id), "action": "update", "update_offer": offer,
        }))
        .unwrap(),
    )
}

#[test]
fn verified_and_failed_capabilities_are_based_on_this_filesystem_and_tool() {
    let machine = Machine::new();
    machine.script(
        &machine.bin,
        "claude",
        r#"
case "$1 $2" in
  '--version ') echo '2.1.333 (Claude Code)' ;;
  'auth status') echo '{"loggedIn":true,"account":"private-status-sentinel"}' ;;
  'plugin --help') echo '  update [options] <plugin>   Update a plugin' ;;
  *) exit 70 ;;
esac
"#,
    );
    let settings = machine.home.join(".claude/settings.json");
    let skills = machine.home.join(".claude/skills");
    let target = machine.home.join("shared-skill");
    fs::create_dir_all(&skills).unwrap();
    fs::create_dir_all(&target).unwrap();
    symlink(&target, skills.join("demo")).unwrap();
    fs::write(
        &settings,
        r#"{"model":"sonnet","hooks":{"UserPromptSubmit":[{}]}}"#,
    )
    .unwrap();
    let mut request = req(&[AgentId::Claude], false, false);
    request.capability_checks = Some(Cap::ALL.to_vec());
    let state = machine.session();
    let before = tree(&machine.root);
    let rows = probe(&machine, &state, request);
    assert_eq!(
        tree(&machine.root),
        before,
        "Check must never write settings or run hooks"
    );
    let checked = &rows[0].capability_results;
    assert_eq!(checked[&Cap::SignIn].reason, CheckReason::SignedIn);
    assert_eq!(checked[&Cap::SkillsLink].reason, CheckReason::BrokenLinks);
    assert_eq!(
        checked[&Cap::HookPrompt].reason,
        CheckReason::InvalidConfiguration
    );
    assert_eq!(
        checked[&Cap::ModelWrite].reason,
        CheckReason::ModelSettingsValid
    );
    assert_eq!(
        checked[&Cap::PackUpdate].reason,
        CheckReason::UpdateCommandFound
    );
    assert!(
        !serde_json::to_string(&rows)
            .unwrap()
            .contains("private-status-sentinel")
    );
    fs::write(target.join("SKILL.md"), "---\nname: demo\n---\n").unwrap();
    let mut one = req(&[AgentId::Claude], false, false);
    one.capability_checks = Some(vec![Cap::SkillsLink]);
    let rows = probe(&machine, &state, one);
    assert_eq!(
        rows[0].capability_results[&Cap::SkillsLink].state,
        CheckState::Verified
    );
    assert_eq!(
        rows[0].capability_results[&Cap::PackUpdate].reason,
        CheckReason::UpdateCommandFound
    );
    symlink("loop", skills.join("loop")).unwrap();
    let mut request = req(&[AgentId::Claude], false, false);
    request.capability_checks = Some(vec![Cap::SkillsLink]);
    let rows = probe(&machine, &state, request);
    assert_eq!(
        rows[0].capability_results[&Cap::SkillsLink].reason,
        CheckReason::BrokenLinks
    );
}

#[test]
fn gemini_refreshes_its_catalog_and_saves_only_a_current_model() {
    let machine = Machine::new();
    machine.script(
        &machine.bin,
        "gemini",
        r#"
case "$*" in
  '--version') echo 0.71.1 ;;
  '--help') echo ' gemini models [command]  Manage or list Gemini models.' ;;
  'models list --output-format json')
    echo '[{"modelId":"auto"},{"modelId":"gemini-3.5-flash","description":"not sent to OAH UI"}]' ;;
  *) exit 70 ;;
esac
"#,
    );
    let isolated_home = machine.home.join("gemini profile");
    let config = isolated_home.join(".gemini/settings.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let original = concat!(
        "{\r\n",
        "    \"zeta\": \"auto\",\r\n",
        "    \"model\": { \"name\": \"auto\", \"maxSessionTurns\": 10 },\r\n",
        "    \"other\": true, \"large\": 12345678901234567890123\r\n",
        "}"
    );
    fs::write(&config, original).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let state = Session::new(
        machine
            .session()
            .env()
            .clone()
            .with("GEMINI_CLI_HOME", &isolated_home),
    );
    let skill = isolated_home.join(".gemini/skills");
    let target = machine.home.join("shared gemini skill");
    fs::create_dir_all(&skill).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("SKILL.md"), "---\nname: demo\n---\n").unwrap();
    symlink(&target, skill.join("active")).unwrap();
    let mut request = req(&[AgentId::Gemini], false, false);
    request.capability_checks = Some(vec![Cap::ModelRead, Cap::SkillsLink]);
    let rows = probe(&machine, &state, request);
    assert_eq!(
        rows[0].capability_results[&Cap::ModelRead].state,
        CheckState::Verified
    );
    assert_eq!(
        rows[0].capability_results[&Cap::SkillsLink].state,
        CheckState::Verified
    );
    let before = fs::read(&config).unwrap();
    let answer = care(&state, AgentId::Gemini, Action::ListModels, None);
    assert_eq!(answer.state, State::Ready);
    assert_eq!(answer.current_model.as_deref(), Some("auto"));
    assert_eq!(answer.model_configurable, Some(true));
    assert!(answer.models.iter().any(|m| m.id == "gemini-3.5-flash"));
    let invalid = care(
        &state,
        AgentId::Gemini,
        Action::UseModel,
        Some("not-in-list"),
    );
    assert_eq!(invalid.reason, Some(Reason::ModelSaveFailed));
    assert_eq!(fs::read(&config).unwrap(), before);
    let saved = care(
        &state,
        AgentId::Gemini,
        Action::UseModel,
        Some("gemini-3.5-flash"),
    );
    assert_eq!(saved.state, State::Done);
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        original.replace(r#""name": "auto""#, r#""name": "gemini-3.5-flash""#)
    );
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!machine.home.join(".gemini/settings.json").exists());
}

#[test]
fn older_gemini_without_a_catalog_does_not_offer_invented_models() {
    let machine = Machine::new();
    machine.script(
        &machine.bin,
        "gemini",
        r#"
case "$*" in
  '--version') echo '0.70.0' ;;
  '--help') echo ' --model Model [string]' ;;
  *) exit 70 ;;
esac
"#,
    );
    let state = machine.session();
    let answer = care(&state, AgentId::Gemini, Action::ListModels, None);
    assert_eq!(answer.reason, Some(Reason::ModelsUnavailable));
    assert!(answer.models.is_empty());
    assert!(!machine.home.join(".gemini").exists());
}

#[test]
fn codex_reads_and_saves_an_existing_legacy_profile_model() {
    let machine = Machine::new();
    machine.script(
        &machine.bin,
        "codex",
        r#"
case "$*" in
  '--version') echo 'codex-cli 0.128.0' ;;
  'debug models') echo '{"models":[{"slug":"gpt-new","visibility":"list"}]}' ;;
  *) exit 70 ;;
esac
"#,
    );
    let directory = machine.home.join(".codex");
    fs::create_dir_all(&directory).unwrap();
    let config = directory.join("config.toml");
    let original = concat!(
        "\u{feff}profile = \"work.local\"\r\nmodel = \"gpt-global\"\r\n",
        "[profiles.\"work.local\"]\r\nmodel = \"gpt-old\" # profile model\r\n",
        "[profiles.other]\r\nmodel = \"gpt-other\"\r\n",
    );
    fs::write(&config, original).unwrap();
    let state = machine.session();
    let read = || care(&state, AgentId::Codex, Action::ListModels, None);
    let initial = read();
    assert_eq!(initial.current_model.as_deref(), Some("gpt-old"));
    assert_eq!(initial.models.len(), 1);
    assert_eq!(initial.models[0].id, "gpt-new");

    let saved = care(&state, AgentId::Codex, Action::UseModel, Some("gpt-new"));
    assert_eq!(saved.state, State::Done);
    assert_eq!(read().current_model.as_deref(), Some("gpt-new"));
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        original.replace("gpt-old", "gpt-new"),
    );
}

#[cfg(target_os = "macos")]
#[test]
fn model_save_preflight_reports_unpreservable_file_access_without_writing() {
    let machine = Machine::new();
    machine.script(
        &machine.bin,
        "codex",
        r#"
case "$*" in
  '--version') echo 'codex-cli 0.128.0' ;;
  'debug models') echo '{"models":[{"slug":"gpt-new","visibility":"list"}]}' ;;
  *) exit 70 ;;
esac
"#,
    );
    let directory = machine.home.join(".codex");
    fs::create_dir(&directory).unwrap();
    let config = directory.join("config.toml");
    let original = "model = 'gpt-old'\n";
    fs::write(&config, original).unwrap();
    assert!(
        std::process::Command::new("/bin/chmod")
            .args(["+a", "group:everyone deny write"])
            .arg(&config)
            .status()
            .unwrap()
            .success()
    );
    let state = machine.session();
    let mut request = req(&[AgentId::Codex], false, false);
    request.capability_checks = Some(vec![Cap::ModelWrite]);
    let rows = probe(&machine, &state, request);
    let result = rows[0].capability_results[&Cap::ModelWrite];

    assert_eq!(result.state, CheckState::Failed);
    assert_eq!(result.reason, CheckReason::ModelSettingsAccessUnverified);
    let picker = care(&state, AgentId::Codex, Action::ListModels, None);
    assert_eq!(picker.state, State::Ready);
    assert_eq!(picker.current_model.as_deref(), Some("gpt-old"));
    assert_eq!(picker.model_configurable, Some(false));
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
    assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
}

#[test]
fn codex_saves_a_first_model_in_missing_and_table_only_settings_without_widening_access() {
    let machine = Machine::new();
    machine.script(
        &machine.bin,
        "codex",
        r#"
case "$*" in
  '--version') echo 'codex-cli 0.172.0' ;;
  'debug models') echo '{"models":[{"slug":"gpt-model-new","visibility":"list"}]}' ;;
  *) exit 70 ;;
esac
"#,
    );
    let default = machine.home.join(".codex").join("config.toml");
    let state = Session::new(machine.session().env().clone().with("CODEX_HOME", ""));
    assert_eq!(
        care(&state, AgentId::Codex, Action::ListModels, None).model_configurable,
        Some(true)
    );
    assert!(!default.exists());
    assert_eq!(
        care(
            &state,
            AgentId::Codex,
            Action::UseModel,
            Some("gpt-model-new")
        )
        .state,
        State::Done
    );
    assert_eq!(
        fs::read_to_string(&default).unwrap(),
        "model = \"gpt-model-new\"\n"
    );

    let profile = machine.home.join("other codex home");
    let config = profile.join("config.toml");
    fs::create_dir_all(&profile).unwrap();
    let original = "# annotations\r\n[notice]\r\nshow = false";
    fs::write(&config, format!("\u{feff}{original}")).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let state = Session::new(machine.session().env().clone().with("CODEX_HOME", &profile));
    assert_eq!(
        care(
            &state,
            AgentId::Codex,
            Action::UseModel,
            Some("gpt-model-new")
        )
        .state,
        State::Done
    );
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        format!("\u{feff}model = \"gpt-model-new\"\r\n{original}")
    );
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut request = req(&[AgentId::Codex], false, false);
    request.capability_checks = Some(vec![Cap::ModelRead, Cap::ModelWrite]);
    let rows = probe(&machine, &state, request.clone());
    for capability in [Cap::ModelRead, Cap::ModelWrite] {
        assert_eq!(
            rows[0].capability_results[&capability].state,
            CheckState::Verified
        );
    }
    let state = Session::new(
        machine
            .session()
            .env()
            .clone()
            .with("CODEX_HOME", "relative"),
    );
    let rows = probe(&machine, &state, request);
    for capability in [Cap::ModelRead, Cap::ModelWrite] {
        assert_eq!(
            rows[0].capability_results[&capability].reason,
            CheckReason::ReadFailed
        );
    }
}

#[test]
fn opencode_does_not_write_under_a_config_override_or_alongside_jsonc() {
    let machine = Machine::new();
    machine.script(
        &machine.bin,
        "opencode",
        r#"
case "$*" in
  '--version') echo '1.4.3' ;;
  'models --standalone --log-level error') echo 'provider/latest' ;;
  *) exit 70 ;;
esac
"#,
    );
    let folder = machine.home.join(".config").join("opencode");
    let path = folder.join("opencode.json");
    fs::create_dir_all(&folder).unwrap();
    let config = r#"{"model":"provider/previous","permission":{"skill":"allow"}}"#;
    fs::write(&path, config).unwrap();
    let state = Session::new(
        machine
            .session()
            .env()
            .clone()
            .with("OPENCODE_CONFIG_DIR", &machine.bin),
    );
    let mut checks = req(&[AgentId::Opencode], false, false);
    checks.capability_checks = Some(vec![Cap::ModelWrite, Cap::NativeSwitch]);
    for state in [
        state,
        Session::new(
            machine
                .session()
                .env()
                .clone()
                .with("OPENCODE_CONFIG_CONTENT", "{}"),
        ),
    ] {
        assert_eq!(
            care(
                &state,
                AgentId::Opencode,
                Action::UseModel,
                Some("provider/latest")
            )
            .reason,
            Some(Reason::ModelWriteUnavailable)
        );
        let rows = probe(&machine, &state, checks.clone());
        for capability in [Cap::ModelWrite, Cap::NativeSwitch] {
            assert_eq!(
                rows[0].capability_results[&capability].state,
                CheckState::Unavailable
            );
        }
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), config);
    let jsonc = folder.join("opencode.jsonc");
    fs::write(&jsonc, format!("// retain comments\n{config}")).unwrap();
    let state = machine.session();
    assert_eq!(
        care(
            &state,
            AgentId::Opencode,
            Action::UseModel,
            Some("provider/latest")
        )
        .reason,
        Some(Reason::ModelWriteUnavailable)
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), config);
    assert_eq!(
        fs::read_to_string(&jsonc).unwrap(),
        format!("// retain comments\n{config}")
    );
    fs::remove_file(jsonc).unwrap();
    let state = Session::new(machine.session().env().clone().with("OPENCODE_CONFIG", ""));
    let answer = care(
        &state,
        AgentId::Opencode,
        Action::UseModel,
        Some("provider/latest"),
    );
    assert_eq!(answer.state, State::Done);
    let result: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(result["model"], "provider/latest");
    assert_eq!(result["permission"]["skill"], "allow");
}

#[test]
fn copilot_reply_controls_sign_in_and_available_models_without_exposing_status_text() {
    let machine = Machine::new();
    machine.script(&machine.bin, "copilot", r#"
case "$*" in
  'version') echo 'GitHub Copilot CLI 1.0.117.' ;;
  '--no-auto-update --help') echo "  --model <model>    use 'auto'" ;;
  '--headless --stdio --no-auto-update')
    request=$(/bin/cat)
    case "$request" in
      *'"method":"auth.getStatus"'*) body='{"jsonrpc":"2.0","id":1,"result":{"isAuthenticated":true,"account":"private-status-sentinel"}}' ;;
      *'"method":"models.list"'*) body='{"jsonrpc":"2.0","id":1,"result":{"models":[{"id":"copilot-live"},{"id":"copilot-blocked","policy":{"state":"disabled"}}]}}' ;;
      *) exit 70 ;;
    esac
    printf 'Content-Type: application/json\r\nContent-Length: %s\r\n\r\n%s' "${#body}" "$body" ;;
  *) exit 70 ;;
esac
"#);
    let state = machine.session();
    let mut checks = req(&[AgentId::Copilot], false, false);
    checks.capability_checks = Some(vec![Cap::SignIn, Cap::ModelWrite]);
    let cancel = oah_core::tasks::CancelToken::new();
    let rows =
        app::agents_probe(&state.ctx(&cancel, &oah_core::tasks::NoProgress), checks).unwrap();
    assert_eq!(
        rows[0].capability_results[&Cap::SignIn].reason,
        CheckReason::SignedIn
    );
    assert!(
        !serde_json::to_string(&rows)
            .unwrap()
            .contains("private-status-sentinel")
    );
    let answer = care(&state, AgentId::Copilot, Action::ListModels, None);
    assert_eq!(
        answer
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["auto", "copilot-live"]
    );
    assert_eq!(
        care(
            &state,
            AgentId::Copilot,
            Action::UseModel,
            Some("copilot-live")
        )
        .state,
        State::Done
    );
}

#[test]
fn antigravity_detect_checks_the_cli_output_and_uses_its_native_catalog() {
    let machine = Machine::new();
    machine.script(
        &machine.bin,
        "agy",
        r#"
case "$*" in
  '--version') printf 'Antigravity CLI v1.2.3\nadditional version details\n' ;;
  'models') printf 'agy-live\tLive model\n' ;;
  *) exit 70 ;;
esac
"#,
    );
    let state = machine.session();
    let mut checks = req(&[AgentId::Antigravity], false, false);
    checks.capability_checks = Some(vec![Cap::Detect, Cap::SignIn]);
    let rows = probe(&machine, &state, checks.clone());
    assert_eq!(
        rows[0].capability_results[&Cap::Detect].state,
        CheckState::Verified
    );
    assert_eq!(
        rows[0].capability_results[&Cap::SignIn].reason,
        CheckReason::SignInUnconfirmed
    );
    assert_eq!(
        care(
            &state,
            AgentId::Antigravity,
            Action::UseModel,
            Some("agy-live")
        )
        .state,
        State::Done
    );
    machine.script(&machine.bin, "agy", "echo ...");
    let rows = probe(&machine, &state, checks);
    assert_eq!(
        rows[0].capability_results[&Cap::Detect].state,
        CheckState::Failed
    );
}

#[test]
fn native_claude_checks_the_official_channel_and_requires_the_offered_distribution() {
    let machine = Machine::new();
    let bin = machine.home.join(".local").join("bin");
    let versions = machine
        .home
        .join(".local")
        .join("share")
        .join("claude")
        .join("versions");
    let directory = machine.home.join(".claude");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&versions).unwrap();
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("settings.json"),
        r#"{"autoUpdatesChannel":"stable"}"#,
    )
    .unwrap();
    let current = machine.home.join(".claude-version");
    let launched = machine.home.join(".claude-installer-ran");
    fs::write(&current, "2.1.330").unwrap();
    let fixture = r#"
case "$*" in
  --version) printf '%s (Claude Code)\n' "$(/bin/cat "$HOME/.claude-version")" ;;
  'install 2.1.333')
    /usr/bin/touch "$HOME/.claude-installer-ran"
    printf '%s' "$2" > "$HOME/.claude-version" ;;
  install*) /usr/bin/touch "$HOME/.claude-installer-ran"; exit 71 ;;
  *) exit 70 ;;
esac
"#;
    machine.script(&versions, "install-a", fixture);
    machine.script(&versions, "install-b", fixture);
    let launcher = bin.join("claude");
    symlink(versions.join("install-a"), &launcher).unwrap();
    let transport = Arc::new(RecordingTransport::new());
    let url = "https://downloads.claude.ai/claude-code-releases/stable";
    transport.answer(url, Response::new(200, "2.1.333\n"));
    let state = Session::with_transport(
        machine.session().env().clone().with("PATH", bin),
        transport.clone(),
    );
    let answer = care(&state, AgentId::Claude, Action::CheckUpdate, None);
    assert_eq!(answer.state, State::Available);
    assert_eq!(answer.current_version.as_deref(), Some("2.1.330"));
    assert_eq!(answer.available_version.as_deref(), Some("2.1.333"));
    let payload = serde_json::to_string(&answer).unwrap();
    assert!(!payload.contains(machine.root.to_str().unwrap()));
    let offered = answer.update_offer.unwrap();
    assert_eq!(offered.mode, AgentUpdateMode::ExactVersion);
    assert_eq!(offered.id.len(), 16);
    assert!(offered.id.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let requests = transport.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url, url);
    assert!(
        !requests[0]
            .headers
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case("authorization"))
    );
    fs::remove_file(&launcher).unwrap();
    symlink(versions.join("install-b"), &launcher).unwrap();
    let refused = confirm_update(&state, AgentId::Claude, &offered.id);
    assert_eq!(refused.reason, Some(Reason::UpdateOfferStale));
    assert!(!launched.exists());

    fs::remove_file(&launcher).unwrap();
    symlink(versions.join("install-a"), &launcher).unwrap();
    fs::write(
        directory.join("settings.json"),
        r#"{"autoUpdatesChannel":"latest"}"#,
    )
    .unwrap();
    transport.answer(
        "https://downloads.claude.ai/claude-code-releases/latest",
        Response::new(200, "2.1.333\n"),
    );
    let refused = confirm_update(&state, AgentId::Claude, &offered.id);
    assert_eq!(refused.reason, Some(Reason::UpdateOfferStale));
    assert!(!launched.exists());

    let fresh = care(&state, AgentId::Claude, Action::CheckUpdate, None)
        .update_offer
        .unwrap();
    let updated = confirm_update(&state, AgentId::Claude, &fresh.id);
    assert_eq!(updated.state, State::Done);
    assert!(launched.exists());
    assert_eq!(fs::read_to_string(current).unwrap(), "2.1.333");
}

#[cfg(target_os = "macos")]
#[test]
fn cursor_lists_the_worker_catalog_but_cannot_save_an_ide_default() {
    let machine = Machine::new();
    let contents = machine
        .home
        .join("Applications")
        .join("Cursor.app")
        .join("Contents");
    fs::create_dir_all(contents.join("MacOS")).unwrap();
    fs::write(
        contents.join("Info.plist"),
        "<plist><dict><key>CFBundleName</key><string>Cursor</string><key>CFBundleShortVersionString</key><string>0.48.2</string></dict></plist>",
    )
    .unwrap();
    fs::write(contents.join("MacOS").join("Cursor"), b"fake-binary").unwrap();
    machine.script(
        &machine.bin,
        "cursor-agent",
        r#"
case "$*" in
  '--help') printf 'Cursor Agent\n  models   List models\n' ;;
  'models') printf 'cursor-latest - Latest model\n' ;;
  *) exit 70 ;;
esac
"#,
    );
    let state = machine.session();
    let listed = care(&state, AgentId::Cursor, Action::ListModels, None);
    assert_eq!(listed.state, State::Ready);
    assert_eq!(listed.models[0].id, "cursor-latest");
    assert_eq!(listed.model_configurable, Some(false));
    fs::remove_file(machine.bin.join("cursor-agent")).unwrap();
    let saved = care(
        &state,
        AgentId::Cursor,
        Action::UseModel,
        Some("cursor-latest"),
    );
    assert_eq!(saved.reason, Some(Reason::ModelWriteUnavailable));
}

#[test]
fn npm_install_passes_only_the_public_registry_and_an_exact_official_copilot_version() {
    let machine = Machine::new();
    let shell = r#"
case "$*" in
  'view --global --json --registry=https://registry.npmjs.org --@github:registry=https://registry.npmjs.org @github/copilot dist-tags.latest')
    echo '"1.0.117"' ;;
  'install --global --ignore-scripts --no-audit --no-fund --registry=https://registry.npmjs.org --@github:registry=https://registry.npmjs.org @github/copilot@1.0.117')
    printf '%s\n' '#!/bin/sh' 'test "$1" = version || exit 70' 'echo "GitHub Copilot CLI 1.0.117."' > "__BIN__/copilot"
    /bin/chmod +x "__BIN__/copilot" ;;
  *) exit 70 ;;
esac
"#;
    machine.script(
        &machine.bin,
        "npm",
        &shell.replace("__BIN__", machine.bin.to_str().unwrap()),
    );
    let result = care(&machine.session(), AgentId::Copilot, Action::Install, None);
    assert_eq!(result.state, State::Done);
    assert_eq!(result.current_version.as_deref(), Some("1.0.117"));
}

#[cfg(target_os = "macos")]
#[test]
fn brew_update_requires_the_current_offer_then_reports_the_installed_version() {
    let machine = Machine::new();
    let version = machine.home.join(".gemini-version");
    let available = machine.home.join(".brew-version");
    let launched = machine.home.join(".brew-installer-ran");
    fs::write(&version, "0.71.0").unwrap();
    fs::write(&available, "0.71.1").unwrap();
    machine.script(
        &machine.bin,
        "gemini",
        "test \"$1\" = --version || exit 70\n/bin/cat \"$HOME/.gemini-version\"\n",
    );
    machine.script(&machine.bin, "brew", r#"
case "$*" in
  'info --json=v2 --formula gemini-cli')
    current=$(/bin/cat "$HOME/.gemini-version")
    available=$(/bin/cat "$HOME/.brew-version")
    printf '{"formulae":[{"name":"gemini-cli","installed":[{"version":"%s_1"}],"versions":{"stable":"%s"}}]}' "$current" "$available" ;;
  'upgrade --formula gemini-cli')
    /usr/bin/touch "$HOME/.brew-installer-ran"
    test "$(/bin/cat "$HOME/.gemini-version")" = 0.71.0 || exit 71
    printf 0.71.3 > "$HOME/.gemini-version" ;;
  *) exit 70 ;;
esac
"#);
    let state = machine.session();
    let offered = care(&state, AgentId::Gemini, Action::CheckUpdate, None);
    assert_eq!(offered.state, State::Available);
    assert_eq!(offered.current_version.as_deref(), Some("0.71.0"));
    assert_eq!(offered.available_version.as_deref(), Some("0.71.1"));
    let offered = offered.update_offer.unwrap();
    assert_eq!(offered.mode, AgentUpdateMode::HomebrewCurrent);
    let missing = care(&state, AgentId::Gemini, Action::Update, None);
    assert_eq!(missing.reason, Some(Reason::UpdateOfferStale));
    let incorrect = confirm_update(&state, AgentId::Gemini, "ffffffffffffffff");
    assert_eq!(incorrect.reason, Some(Reason::UpdateOfferStale));
    fs::write(&available, "0.71.2").unwrap();
    let changed = confirm_update(&state, AgentId::Gemini, &offered.id);
    assert_eq!(changed.reason, Some(Reason::UpdateOfferStale));
    assert!(!launched.exists());
    assert_eq!(fs::read_to_string(&version).unwrap(), "0.71.0");

    fs::write(&version, "0.70.9").unwrap();
    fs::write(&available, "0.71.1").unwrap();
    let changed = confirm_update(&state, AgentId::Gemini, &offered.id);
    assert_eq!(changed.reason, Some(Reason::UpdateOfferStale));
    assert!(!launched.exists());

    fs::write(&version, "0.71.0").unwrap();
    fs::write(&available, "0.71.2").unwrap();
    let fresh = care(&state, AgentId::Gemini, Action::CheckUpdate, None)
        .update_offer
        .unwrap();
    let updated = confirm_update(&state, AgentId::Gemini, &fresh.id);
    assert_eq!(updated.state, State::Done);
    assert_eq!(updated.current_version.as_deref(), Some("0.71.3"));
    assert!(launched.exists());
    let offered = care(&state, AgentId::Gemini, Action::CheckUpdate, None);
    assert_eq!(offered.state, State::UpToDate);
    assert!(offered.update_offer.is_none());
}
