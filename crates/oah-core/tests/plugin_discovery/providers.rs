use oah_core::app::{Session, plugin_apply, plugins_discover, plugins_installed};
use oah_core::config::AgentId;
use oah_core::dto::{
    AgentIdDto, PluginAction, PluginApplyReq, PluginApplyStatus, PluginInstallation,
    PluginListStatus, PluginsDiscoverReq, PluginsInstalledReq,
};
use oah_core::net::{RecordingTransport, Response};
use oah_core::paths::Env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;

fn executable(root: &Path, command: &str, script: &str) -> Env {
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let path = bin.join(command);
    fs::write(&path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    Env::new(root).unwrap().with("HOME", root).with("PATH", bin)
}

#[test]
fn opencode_reads_jsonc_and_local_declarations_without_starting_the_plugin_runtime() {
    let fixture = TempDir::new().unwrap();
    let config = fixture.path().join("configured");
    fs::create_dir_all(config.join("plugins/local-tools")).unwrap();
    fs::write(
        config.join("opencode.jsonc"),
        "{ // user configuration\n \"plugins\": [\"@example/format@1.2.3\",],\n}",
    )
    .unwrap();
    let env = executable(fixture.path(), "opencode", "#!/bin/sh\nif [ \"$1\" = '--version' ]; then printf 'opencode v2.4.3\\n'; else printf started > \"$HOME/runtime-started\"; exit 1; fi\n")
        .with("OPENCODE_CONFIG_DIR", &config);
    let session = Session::new(env);
    let result = plugins_installed(
        &session,
        PluginsInstalledReq {
            agent: AgentIdDto(AgentId::Opencode),
        },
    );
    assert_eq!(result.status, PluginListStatus::Ready);
    assert!(result.message.is_some());
    assert_eq!(
        result
            .plugins
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["local-tools", "@example/format"]
    );
    assert!(
        result
            .plugins
            .iter()
            .all(|p| p.installation == Some(PluginInstallation::Configured)
                && p.enabled.is_none()
                && p.version.is_none()
                && p.actions.is_empty())
    );
    assert!(!fixture.path().join("runtime-started").exists());
}

#[test]
fn gemini_gallery_uses_verified_repository_identity_and_checks_native_installation() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "gemini",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '0.71.1\n' ;;
    'extensions list --output-format json') /bin/cat "$HOME/installed.json" >&2 ;;
    'extensions install --consent --skip-settings https://github.com/example/format')
        printf '[{"name":"formatter","version":"1.4.0","id":"fixture","isActive":true,"installMetadata":{"type":"git","source":"https://github.com/example/format"}}]\n' > "$HOME/installed.json" ;;
    *) exit 1 ;;
esac
"#,
    );
    fs::write(fixture.path().join("installed.json"), "[]").unwrap();
    let transport = Arc::new(RecordingTransport::new());
    transport.answer("https://geminicli.com/extensions.json", Response::new(200, br#"[
        {"fullName":"example/format","extensionName":"formatter","extensionVersion":"1.3.0","extensionDescription":"A formatter.","url":"https://example.invalid/wrong-source"},
        {"fullName":"invalid/path/extra","extensionName":"formatter"}
    ]"#.to_vec()));
    let session = Session::with_transport(env, transport.clone());
    let agent = AgentIdDto(AgentId::Gemini);
    let discover = || {
        plugins_discover(
            &session,
            PluginsDiscoverReq {
                agent,
                query: "formatter".to_owned(),
            },
        )
    };
    let mut found = discover();
    assert_eq!(found.status, PluginListStatus::Ready);
    assert_eq!(found.plugins.len(), 1);
    let row = found.plugins.pop().unwrap();
    assert_eq!(
        row.source.as_deref(),
        Some("https://github.com/example/format")
    );
    let request = PluginApplyReq {
        agent,
        id: row.id,
        action: PluginAction::Install,
        revision: row.revision,
    };
    assert_eq!(
        plugin_apply(&session, request).status,
        PluginApplyStatus::Applied
    );
    let installed = plugins_installed(&session, PluginsInstalledReq { agent });
    assert_eq!(installed.plugins[0].version.as_deref(), Some("1.4.0"));
    assert!(discover().plugins.is_empty());
    assert!(
        transport
            .requests()
            .iter()
            .all(|r| r.header_value("authorization").is_none())
    );
}

#[test]
fn antigravity_catalog_binds_confirmed_install_to_the_published_marketplace() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "agy",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '1.5.21\n' ;;
    'plugin list --json') /bin/cat "$HOME/installed.json" ;;
    'plugin install formatter@antigravity-plugins-partners')
        printf '[{"name":"formatter","version":"1.4.0","source":"antigravity-plugins-partners","enabled":true}]\n' > "$HOME/installed.json" ;;
    *) exit 1 ;;
esac
"#,
    );
    fs::write(fixture.path().join("installed.json"), "[]").unwrap();
    let transport = Arc::new(RecordingTransport::new());
    let url = "https://antigravity.google/docs/marketplace";
    let html = "<div data-mp-explorer><article data-mp-card data-plugin-id='formatter' data-marketplace='antigravity-plugins-partners'><h3 class='mp-card-title'>Partner Formatter</h3><p class='mp-card-desc'>Format files</p></article><article data-mp-card data-plugin-id='' data-marketplace=''></article></div>";
    transport.answer(url, Response::new(200, html));
    let session = Session::with_transport(env, transport.clone());
    let agent = AgentIdDto(AgentId::Antigravity);
    let discover = || {
        plugins_discover(
            &session,
            PluginsDiscoverReq {
                agent,
                query: "Format files".to_owned(),
            },
        )
    };
    let row = discover().plugins.pop().unwrap();
    assert_eq!(row.source.as_deref(), Some("antigravity-plugins-partners"));
    let request = PluginApplyReq {
        agent,
        id: row.id,
        action: PluginAction::Install,
        revision: row.revision,
    };
    transport.answer(
        url,
        Response::new(
            200,
            html.replace(
                "antigravity-plugins-partners",
                "antigravity-plugins-official",
            ),
        ),
    );
    assert_eq!(
        plugin_apply(&session, request.clone()).status,
        PluginApplyStatus::Error
    );
    assert!(
        plugins_installed(&session, PluginsInstalledReq { agent })
            .plugins
            .is_empty()
    );
    transport.answer(url, Response::new(200, html));
    assert_eq!(
        plugin_apply(&session, request).status,
        PluginApplyStatus::Applied
    );
    assert!(discover().plugins.is_empty());
}
