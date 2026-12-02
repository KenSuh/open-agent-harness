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
    write_executable(&bin.join(command), script);
    Env::new(root).unwrap().with("HOME", root).with("PATH", bin)
}

fn write_executable(path: &Path, script: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn plugin_inventory_accepts_a_version_response_within_the_read_budget() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') /bin/sleep 3.2; printf '2.1.332 (Claude Code)\n' ;;
    'plugin list --json') printf '%s\n' '[{"id":"native@fixture","scope":"user","enabled":true,"version":"1.0.0"}]' ;;
    *) exit 2 ;;
esac
"#,
    );
    let session = Session::new(env);
    let result = plugins_installed(
        &session,
        PluginsInstalledReq {
            agent: AgentIdDto(AgentId::Claude),
        },
    );
    assert_eq!(result.status, PluginListStatus::Ready, "{result:?}");
    let [row] = result.plugins.as_slice() else {
        panic!("expected one installed plugin: {result:?}");
    };
    assert_eq!(row.id, "native@fixture:user");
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
                repository: None,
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
    let discover_repository = |repository: &str| {
        plugins_discover(
            &session,
            PluginsDiscoverReq {
                agent,
                query: String::new(),
                repository: Some(repository.to_owned()),
            },
        )
    };
    let before = discover_repository("Example/Format");
    assert_eq!(before.status, PluginListStatus::Ready);
    assert_eq!(before.plugins.len(), 1);
    let matching = &before.plugins[0];
    assert_eq!(matching.id, row.id);
    assert_ne!(matching.revision, row.revision);
    let request = PluginApplyReq {
        agent,
        id: matching.id.clone(),
        action: PluginAction::Install,
        revision: matching.revision.clone(),
        repository: Some("example/format".to_owned()),
    };
    assert_eq!(
        plugin_apply(&session, request).status,
        PluginApplyStatus::Applied
    );
    let installed = plugins_installed(&session, PluginsInstalledReq { agent });
    assert_eq!(installed.plugins[0].version.as_deref(), Some("1.4.0"));
    let requests = transport.requests().len();
    let linked = discover_repository("example/format");
    assert_eq!(linked.plugins.len(), 1);
    assert_eq!(linked.plugins[0].id, installed.plugins[0].id);
    assert_eq!(
        linked.plugins[0].installation,
        Some(PluginInstallation::Installed)
    );
    assert!(linked.plugins[0].actions.is_empty());
    assert_eq!(transport.requests().len(), requests);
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
    let env = Env::new(fixture.path())
        .unwrap()
        .with("HOME", fixture.path());
    write_executable(
        &fixture.path().join(".local/bin/agy"),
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
                repository: None,
            },
        )
    };
    let mut catalog = discover();
    assert_eq!(catalog.status, PluginListStatus::Ready);
    let row = catalog.plugins.pop().unwrap();
    assert_eq!(row.source.as_deref(), Some("antigravity-plugins-partners"));
    let request = PluginApplyReq {
        agent,
        id: row.id,
        action: PluginAction::Install,
        revision: row.revision,
        repository: None,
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

#[test]
fn copilot_accepts_the_official_version_line_for_inventory_and_catalog() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "copilot",
        r#"#!/bin/sh
case "$*" in
    'version') printf 'GitHub Copilot CLI 1.0.117.\n' ;;
    'plugin list --json') printf '[{"name":"installed","source":"marketplace","marketplace":"awesome-copilot","installedFrom":"https://github.com/github/awesome-copilot.git","version":"1.2.0","enabled":true}]\n' ;;
    'plugin marketplace list --json') printf '[{"name":"awesome-copilot","source":"GitHub: github/awesome-copilot"}]\n' ;;
    'plugin marketplace browse awesome-copilot --json') printf '[{"name":"installed","marketplace":"awesome-copilot"},{"name":"available","marketplace":"awesome-copilot"}]\n' ;;
    *) exit 1 ;;
esac
"#,
    );
    let session = Session::new(env);
    let agent = AgentIdDto(AgentId::Copilot);
    let installed = plugins_installed(&session, PluginsInstalledReq { agent });
    assert_eq!(installed.status, PluginListStatus::Ready);
    assert_eq!(installed.plugins.len(), 1);
    assert_eq!(installed.plugins[0].id, "installed@awesome-copilot");

    let catalog = plugins_discover(
        &session,
        PluginsDiscoverReq {
            agent,
            query: String::new(),
            repository: None,
        },
    );
    assert_eq!(catalog.status, PluginListStatus::Ready);
    assert_eq!(catalog.plugins.len(), 1);
    assert_eq!(catalog.plugins[0].id, "available@awesome-copilot");
    assert_eq!(catalog.plugins[0].actions, [PluginAction::Install]);

    let scoped = plugins_discover(
        &session,
        PluginsDiscoverReq {
            agent,
            query: String::new(),
            repository: Some("GitHub/awesome-copilot".to_owned()),
        },
    );
    assert_eq!(scoped.status, PluginListStatus::Ready);
    let [installed, available] = scoped.plugins.as_slice() else {
        panic!("expected installed and available entries")
    };
    assert_eq!(installed.installation, Some(PluginInstallation::Installed));
    assert!(installed.actions.is_empty());
    assert_eq!(available.id, "available@awesome-copilot");
    assert_eq!(available.actions, [PluginAction::Install]);
}

#[test]
fn gemini_update_requires_a_reported_installed_version() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "gemini",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '0.71.1\n' ;;
    'extensions list --output-format json') printf '%s\n' '[
        {"id":"1","name":"unknown","isActive":true,"installMetadata":{"type":"git"}},
        {"id":"2","name":"blank","version":" ","isActive":true,"installMetadata":{"type":"github-release"}},
        {"id":"3","name":"versioned","version":"1.0.0","isActive":true,"installMetadata":{"type":"github-release"}},
        {"id":"4","name":"linked","version":"1.0.0","isActive":true,"installMetadata":{"type":"link"}}
    ]' ;;
    *) exit 1 ;;
esac
"#,
    );
    let result = plugins_installed(
        &Session::new(env),
        PluginsInstalledReq {
            agent: AgentIdDto(AgentId::Gemini),
        },
    );
    assert_eq!(result.status, PluginListStatus::Ready);
    assert_eq!(result.plugins.len(), 4);
    for plugin in result.plugins {
        assert_eq!(
            plugin.actions.contains(&PluginAction::Update),
            plugin.id == "versioned",
            "{}",
            plugin.id
        );
        assert!(plugin.actions.contains(&PluginAction::Remove));
        assert!(plugin.actions.contains(&PluginAction::Disable));
    }
}

#[test]
fn claude_update_accepts_a_version_or_a_verifiable_content_revision() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '2.1.332 (Claude Code)\n' ;;
    'plugin list --json') /bin/cat "$HOME/installed.json" ;;
    'plugin update --json --scope user revisioned@fixture') /bin/cp "$HOME/after.json" "$HOME/installed.json" ;;
    *) exit 1 ;;
esac
"#,
    );
    fs::write(
        fixture.path().join("installed.json"),
        r#"[
            {"id":"unknown@fixture","scope":"user","enabled":true},
            {"id":"blank@fixture","scope":"user","gitCommitSha":" "},
            {"id":"versioned@fixture","scope":"user","version":"1.0.0"},
            {"id":"revisioned@fixture","scope":"user","gitCommitSha":"1234567890abcdef01234567890abcdef01234567"},
            {"id":"synced@synced","scope":"user","version":"1.0.0"}
        ]"#,
    )
    .unwrap();
    fs::write(
        fixture.path().join("after.json"),
        r#"[{"id":"revisioned@fixture","scope":"user","gitCommitSha":"2234567890abcdef01234567890abcdef01234567"}]"#,
    )
    .unwrap();
    let session = Session::new(env);
    let agent = AgentIdDto(AgentId::Claude);
    let result = plugins_installed(&session, PluginsInstalledReq { agent });
    assert_eq!(result.status, PluginListStatus::Ready);
    assert_eq!(result.plugins.len(), 5);
    for plugin in &result.plugins {
        assert_eq!(
            plugin.actions.contains(&PluginAction::Update),
            matches!(plugin.name.as_str(), "versioned" | "revisioned"),
            "{}",
            plugin.id
        );
    }
    let unknown = result
        .plugins
        .iter()
        .find(|row| row.name == "unknown")
        .unwrap();
    assert!(unknown.actions.contains(&PluginAction::Remove));
    assert!(unknown.actions.contains(&PluginAction::Disable));
    assert_eq!(
        plugin_apply(
            &session,
            PluginApplyReq {
                agent,
                id: unknown.id.clone(),
                action: PluginAction::Update,
                revision: unknown.revision.clone(),
                repository: None,
            },
        )
        .status,
        PluginApplyStatus::Unsupported
    );
    let revisioned = result
        .plugins
        .iter()
        .find(|row| row.name == "revisioned")
        .unwrap();
    assert_eq!(
        plugin_apply(
            &session,
            PluginApplyReq {
                agent,
                id: revisioned.id.clone(),
                action: PluginAction::Update,
                revision: revisioned.revision.clone(),
                repository: None,
            },
        )
        .status,
        PluginApplyStatus::Applied
    );
}

#[test]
fn claude_builtin_and_inline_plugins_are_read_only_and_refuse_forged_actions() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '2.1.332 (Claude Code)\n' ;;
    'plugin list --json') printf '%s\n' '[{"id":"cc-plugin-privacy@builtin","scope":"user","enabled":true,"version":"unknown"},{"id":"inline-demo@inline","scope":"user","version":"1.0.0","enabled":true}]' ;;
    *) printf 'unexpected mutation' > "$HOME/applied" ;;
esac
"#,
    );
    let session = Session::new(env);
    let agent = AgentIdDto(AgentId::Claude);
    let inventory = plugins_installed(&session, PluginsInstalledReq { agent });
    assert_eq!(inventory.status, PluginListStatus::Ready);
    assert_eq!(inventory.plugins.len(), 2);
    assert_eq!(inventory.plugins[0].version, None);
    for row in inventory.plugins {
        assert_eq!(row.enabled, Some(true));
        assert!(row.actions.is_empty());
        assert!(row.revision.is_none());
        for action in [
            PluginAction::Update,
            PluginAction::Remove,
            PluginAction::Disable,
        ] {
            let result = plugin_apply(
                &session,
                PluginApplyReq {
                    agent,
                    id: row.id.clone(),
                    action,
                    revision: Some("0000000000000000".to_owned()),
                    repository: None,
                },
            );
            assert_eq!(result.status, PluginApplyStatus::Unsupported);
        }
    }
    assert!(!fixture.path().join("applied").exists());
}

#[test]
fn claude_repository_search_requires_exact_github_market_and_plugin_sources() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '2.1.332 (Claude Code)\n' ;;
    'plugin marketplace list --json') printf '%s\n' '[
        {"name":"ponytail","source":"github","repo":"DietrichGebert/ponytail"},
        {"name":"local","source":"directory","repo":"dietrichgebert/ponytail"},
        {"name":"other","source":"github","repo":"elsewhere/ponytail"}
    ]' ;;
    'plugin list --json') printf '%s\n' '[
        {"id":"known@ponytail","scope":"user","version":"1.0.0"},
        {"id":"unverified@ponytail","scope":"user","version":"1.0.0"},
        {"id":"app@local","scope":"user","version":"1.0.0"}
    ]' ;;
    'plugin list --json --available') printf '%s\n' '{"available":[
        {"pluginId":"known@ponytail","marketplaceName":"ponytail","name":"known","source":"."},
        {"pluginId":"candidate@ponytail","marketplaceName":"ponytail","name":"candidate","source":"./plugins/candidate"},
        {"pluginId":"elsewhere@ponytail","marketplaceName":"ponytail","name":"elsewhere","source":{"source":"github","repo":"elsewhere/ponytail"}},
        {"pluginId":"same-name@local","marketplaceName":"local","name":"same-name","source":"."},
        {"pluginId":"same-name@other","marketplaceName":"other","name":"same-name","source":"."}
    ]}' ;;
    *) exit 1 ;;
esac
"#,
    );
    let session = Session::new(env);
    let result = plugins_discover(
        &session,
        PluginsDiscoverReq {
            agent: AgentIdDto(AgentId::Claude),
            query: "ignored fuzzy search".to_owned(),
            repository: Some("dietrichgebert/ponytail".to_owned()),
        },
    );
    assert_eq!(result.status, PluginListStatus::Ready);
    let [installed, candidate] = result.plugins.as_slice() else {
        panic!("expected exact installed and catalog rows: {result:?}")
    };
    assert_eq!(installed.id, "known@ponytail:user");
    assert_eq!(installed.installation, Some(PluginInstallation::Installed));
    assert!(installed.actions.is_empty());
    assert_eq!(candidate.id, "candidate@ponytail:user");
    assert_eq!(candidate.actions, [PluginAction::Install]);
    assert!(candidate.revision.is_some());
}

#[test]
fn user_plugin_action_explains_when_the_open_project_pin_is_unverifiable() {
    use oah_core::app::project_open;
    use oah_core::tasks::{CancelToken, NoProgress};

    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '2.1.332 (Claude Code)\n' ;;
    'plugin list --json') printf '%s\n' '[{"id":"native@fixture","scope":"user","enabled":true,"version":"1.0.0"}]' ;;
    *) printf 'unexpected mutation' > "$HOME/applied" ;;
esac
"#,
    );
    write_executable(
        &fixture.path().join("bin/git"),
        "#!/bin/sh\nprintf 'fatal: not a git repository\\n' >&2\nexit 128\n",
    );
    let session = Session::new(env);
    project_open(
        &session.ctx(&CancelToken::new(), &NoProgress),
        fixture.path(),
    )
    .unwrap();
    let agent = AgentIdDto(AgentId::Claude);
    let inventory = plugins_installed(&session, PluginsInstalledReq { agent });
    let row = &inventory.plugins[0];
    let result = plugin_apply(
        &session,
        PluginApplyReq {
            agent,
            id: row.id.clone(),
            action: PluginAction::Remove,
            revision: row.revision.clone(),
            repository: None,
        },
    );
    assert_eq!(result.status, PluginApplyStatus::Error);
    assert!(
        result
            .message
            .as_deref()
            .is_some_and(|message| message.contains("cannot verify the open project"))
    );
    assert!(!fixture.path().join("applied").exists());
}
