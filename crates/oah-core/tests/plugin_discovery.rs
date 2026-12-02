use oah_core::app::{Session, plugins_discover};
use oah_core::config::AgentId;
use oah_core::dto::{AgentIdDto, PluginApplyReq, PluginListStatus, PluginsDiscoverReq};
use oah_core::net::{RecordingTransport, Response};
use oah_core::paths::Env;
use serde_json::{json, to_value};
use std::sync::Arc;

#[test]
fn cursor_search_uses_the_official_catalog_and_exposes_a_read_only_wire_row() {
    let transport = Arc::new(RecordingTransport::new());
    transport.answer("https://raw.githubusercontent.com/cursor/plugins/main/.cursor-plugin/marketplace.json", Response::new(200, br#"{
        "name":"cursor-plugins", "plugins":[{"name":"teaching","source":"teaching","description":"Skill mapping"},{"name":"another","source":"another"}]
    }"#.to_vec()));
    let session =
        Session::with_transport(Env::new(std::env::temp_dir()).unwrap(), transport.clone());
    let result = plugins_discover(
        &session,
        PluginsDiscoverReq {
            agent: AgentIdDto(AgentId::Cursor),
            query: "SKILL".to_owned(),
            repository: None,
        },
    );
    assert_eq!(
        to_value(&result).unwrap(),
        json!({
            "status":"ready", "message": result.message,
            "plugins":[{"id":"teaching", "name":"teaching", "source":"github.com/cursor/plugins", "version":null,
                "scope":null, "enabled":null, "description":"Skill mapping", "actions":[]}]
        })
    );
    let forged_request = json!({ "agent":"codex", "id":"ponytail@ponytail", "action":"remove", "revision":null, "command":"arbitrary" });
    assert!(serde_json::from_value::<PluginApplyReq>(forged_request).is_err());

    let exact = |repo: &str| {
        plugins_discover(
            &session,
            PluginsDiscoverReq {
                agent: AgentIdDto(AgentId::Cursor),
                query: String::new(),
                repository: Some(repo.to_owned()),
            },
        )
    };
    assert_eq!(
        exact("https://github.com/cursor/plugins").status,
        PluginListStatus::Error
    );
    assert_eq!(
        exact("elsewhere/plugins").status,
        PluginListStatus::Unsupported
    );
    assert_eq!(transport.requests().len(), 1);
    let scoped = exact("Cursor/Plugins");
    assert_eq!(scoped.status, PluginListStatus::Ready);
    assert_eq!(scoped.plugins.len(), 2);
    assert!(
        scoped
            .plugins
            .iter()
            .all(|plugin| plugin.actions.is_empty())
    );
    assert_eq!(transport.requests().len(), 2);
}

#[cfg(unix)]
#[path = "plugin_discovery/codex.rs"]
mod codex;

#[cfg(unix)]
#[path = "plugin_discovery/providers.rs"]
mod providers;
