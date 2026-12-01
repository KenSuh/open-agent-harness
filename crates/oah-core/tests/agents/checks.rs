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
