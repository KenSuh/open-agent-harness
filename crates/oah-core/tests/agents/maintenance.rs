use crate::machine::{Machine, probe, tree};
use crate::session::req;
use oah_core::agents::CapabilityName as Cap;
use oah_core::app::{self, Session};
use oah_core::config::AgentId;
use oah_core::dto::{
    AgentIdDto, AgentMaintenanceAction as Action, AgentMaintenanceReason as Reason,
    AgentMaintenanceReq, AgentMaintenanceResult, AgentMaintenanceState as State,
    CapabilityCheckReason as CheckReason, CapabilityCheckState as CheckState,
};
use std::fs;
use std::os::unix::fs::symlink;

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
        },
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
    let config = machine.home.join(".gemini/settings.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(
        &config,
        r#"{"model":{"name":"auto","maxSessionTurns":10},"other":true}"#,
    )
    .unwrap();
    let state = machine.session();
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
    let config: serde_json::Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert_eq!(config["model"]["name"], "gemini-3.5-flash");
    assert_eq!(config["model"]["maxSessionTurns"], 10);
    assert_eq!(config["other"], true);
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
fn a_brew_upgrade_is_verified_by_redetecting_the_agent_version() {
    let machine = Machine::new();
    let version = machine.home.join(".gemini-version");
    fs::write(&version, "0.71.0").unwrap();
    machine.script(
        &machine.bin,
        "gemini",
        "test \"$1\" = --version || exit 70\n/bin/cat \"$HOME/.gemini-version\"\n",
    );
    machine.script(&machine.bin, "brew", r#"
case "$*" in
  'info --json=v2 --formula gemini-cli')
    current=$(/bin/cat "$HOME/.gemini-version")
    printf '{"formulae":[{"name":"gemini-cli","installed":[{"version":"%s"}],"versions":{"stable":"0.71.1"}}]}' "$current" ;;
  'upgrade --formula gemini-cli') printf 0.71.1 > "$HOME/.gemini-version" ;;
  *) exit 70 ;;
esac
"#);
    let state = machine.session();
    let offered = care(&state, AgentId::Gemini, Action::CheckUpdate, None);
    assert_eq!(offered.state, State::Available);
    assert_eq!(offered.current_version.as_deref(), Some("0.71.0"));
    assert_eq!(offered.available_version.as_deref(), Some("0.71.1"));
    assert_eq!(fs::read_to_string(&version).unwrap(), "0.71.0");
    let updated = care(&state, AgentId::Gemini, Action::Update, None);
    assert_eq!(updated.state, State::Done);
    assert_eq!(updated.current_version.as_deref(), Some("0.71.1"));
    let offered = care(&state, AgentId::Gemini, Action::CheckUpdate, None);
    assert_eq!(offered.state, State::UpToDate);
}
