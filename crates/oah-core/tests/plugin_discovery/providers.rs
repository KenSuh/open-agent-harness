use oah_core::app::{Session, plugin_apply, plugins_discover, plugins_installed, project_open};
use oah_core::config::AgentId;
use oah_core::dto::{
    AgentIdDto, PluginAction, PluginApplyReq, PluginApplyStatus, PluginInstallation, PluginListDto,
    PluginListStatus, PluginsDiscoverReq, PluginsInstalledReq,
};
use oah_core::net::{RecordingTransport, Response};
use oah_core::paths::Env;
use oah_core::tasks::{CancelToken, NoProgress};
use serde_json::json;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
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
    let root = fixture.path();
    let config = root.join("configured");
    let override_dir = root.join("config-link");
    fs::create_dir_all(config.join("plugins/local-tools")).unwrap();
    symlink(&config, &override_dir).unwrap();
    fs::write(
        config.join("opencode.jsonc"),
        "{ // user configuration\n \"plugins\": [\"@example/format@1.2.3\",],\n}",
    )
    .unwrap();
    fs::write(
        config.join("profile.json"),
        r#"{"plugin":["profile-file"]}"#,
    )
    .unwrap();
    let project = root.join("project");
    let project_config = project.join(".opencode");
    fs::create_dir_all(project_config.join("plugin")).unwrap();
    fs::create_dir(project_config.join("plugins")).unwrap();
    fs::write(
        project.join("opencode.json"),
        r#"{"plugin":["root-addon"]}"#,
    )
    .unwrap();
    fs::write(
        project_config.join("tui.jsonc"),
        r#"{"plugin":["tui-addon"]}"#,
    )
    .unwrap();
    fs::write(project_config.join("plugin/local.ts"), "// inert fixture").unwrap();
    symlink(
        config.join("plugins/local-tools"),
        project_config.join("plugins/local-link"),
    )
    .unwrap();
    let env = opencode_env(root)
        .with("OPENCODE_CONFIG_DIR", &override_dir)
        .with("OPENCODE_CONFIG", "../config-link/profile.json")
        .with(
            "OPENCODE_CONFIG_CONTENT",
            r#"{"plugin":["profile-inline"]}"#,
        );

    let result = opencode_project_inventory(env, &project);

    assert_eq!(result.status, PluginListStatus::Ready, "{result:?}");
    assert!(result.message.is_some());
    let mut declarations: Vec<_> = result
        .plugins
        .iter()
        .map(|row| (row.scope.as_deref().unwrap(), row.name.as_str()))
        .collect();
    declarations.sort_unstable();
    assert_eq!(
        declarations,
        [
            ("profile", "profile-file"),
            ("profile", "profile-inline"),
            ("project", "local-link"),
            ("project", "local.ts"),
            ("project", "root-addon"),
            ("project", "tui-addon"),
            ("user", "@example/format"),
            ("user", "local-tools"),
        ]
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
    assert!(!root.join("runtime-started").exists());
}

#[test]
fn opencode_rejects_linked_project_declaration_directories() {
    for relative in [".opencode", ".opencode/plugin", ".opencode/plugins"] {
        let fixture = TempDir::new().unwrap();
        let root = fixture.path();
        let project = root.join("project");
        let linked = project.join(relative);
        fs::create_dir_all(linked.parent().unwrap()).unwrap();
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(
            outside.join("opencode.json"),
            r#"{"plugin":["outside-addon"]}"#,
        )
        .unwrap();
        fs::write(outside.join("outside.ts"), "// inert fixture").unwrap();
        symlink(&outside, &linked).unwrap();

        let result = opencode_project_inventory(opencode_env(root), &project);

        assert_eq!(
            result.status,
            PluginListStatus::Error,
            "{relative}: {result:?}"
        );
        assert!(result.plugins.is_empty(), "{relative}: {result:?}");
    }
}

#[test]
fn opencode_reads_project_root_config_when_declaration_directories_are_missing() {
    let fixture = TempDir::new().unwrap();
    let root = fixture.path();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(
        project.join("opencode.json"),
        r#"{"plugin":["root-addon"]}"#,
    )
    .unwrap();

    let result = opencode_project_inventory(opencode_env(root), &project);

    assert_eq!(result.status, PluginListStatus::Ready, "{result:?}");
    let [row] = result.plugins.as_slice() else {
        panic!("expected one project plugin: {result:?}");
    };
    assert_eq!(row.name, "root-addon");
    assert_eq!(row.scope.as_deref(), Some("project"));
}

fn opencode_env(root: &Path) -> Env {
    write_executable(
        &root.join("bin/git"),
        "#!/bin/sh\nprintf 'fatal: not a git repository\\n' >&2\nexit 128\n",
    );
    executable(
        root,
        "opencode",
        r#"#!/bin/sh
if [ "$*" = '--version' ]; then
    printf 'opencode v2.4.3\n'
else
    printf started > "$HOME/runtime-started"
    exit 1
fi
"#,
    )
}

fn opencode_project_inventory(env: Env, project: &Path) -> PluginListDto {
    let session = Session::with_transport(env, Arc::new(RecordingTransport::new()));
    project_open(&session.ctx(&CancelToken::new(), &NoProgress), project).unwrap();
    plugins_installed(
        &session,
        PluginsInstalledReq {
            agent: AgentIdDto(AgentId::Opencode),
        },
    )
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
    'plugin list --json') printf '%s\n' '[
        {"name":"installed","source":"marketplace","marketplace":"awesome-copilot","installedFrom":"https://github.com/github/awesome-copilot.git","version":"1.2.0","enabled":true},
        {"name":"no-origin","source":"marketplace","marketplace":"awesome-copilot","installedFrom":null,"enabled":true},
        {"name":"display-origin","source":"marketplace","marketplace":"awesome-copilot","installedFrom":"GitHub: github/awesome-copilot","enabled":false},
        {"name":"different-origin","source":"marketplace","marketplace":"awesome-copilot","installedFrom":"https://github.com/other/awesome-copilot.git","enabled":true},
        {"name":"different-display","source":"marketplace","marketplace":"awesome-copilot","installedFrom":"GitHub: other/awesome-copilot","enabled":true}
    ]' ;;
    'plugin marketplace list --json') printf '[{"name":"awesome-copilot","source":"GitHub: github/awesome-copilot"}]\n' ;;
    'plugin marketplace browse awesome-copilot --json') printf '%s\n' '[
        {"name":"installed","marketplace":"awesome-copilot"},
        {"name":"no-origin","marketplace":"awesome-copilot"},
        {"name":"display-origin","marketplace":"awesome-copilot"},
        {"name":"different-origin","marketplace":"awesome-copilot"},
        {"name":"different-display","marketplace":"awesome-copilot"},
        {"name":"available","marketplace":"awesome-copilot"}
    ]' ;;
    *) exit 1 ;;
esac
"#,
    );
    let session = Session::new(env);
    let agent = AgentIdDto(AgentId::Copilot);
    let installed = plugins_installed(&session, PluginsInstalledReq { agent });
    assert_eq!(installed.status, PluginListStatus::Ready);
    assert_eq!(installed.plugins.len(), 5);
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
    let [direct, absent, display, available] = scoped.plugins.as_slice() else {
        panic!("expected verified installed and available entries: {scoped:?}")
    };
    assert_eq!(direct.id, "installed@awesome-copilot");
    assert_eq!(absent.id, "no-origin@awesome-copilot");
    assert_eq!(display.id, "display-origin@awesome-copilot");
    assert_eq!(display.enabled, Some(false));
    for row in [direct, absent, display] {
        assert_eq!(row.installation, Some(PluginInstallation::Installed));
        assert!(row.actions.is_empty());
    }
    assert_eq!(available.id, "available@awesome-copilot");
    assert_eq!(available.actions, [PluginAction::Install]);
}

#[test]
fn copilot_repository_install_requires_an_unambiguous_market_and_matching_read_back() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "copilot",
        r#"#!/bin/sh
case "$*" in
    'version') printf 'GitHub Copilot CLI 1.0.117.\n' ;;
    'plugin marketplace list --json') /bin/cat "$HOME/markets.json" ;;
    'plugin marketplace browse awesome-copilot --json')
        printf '%s\n' '[{"name":"helper","marketplace":"awesome-copilot"}]' ;;
    'plugin list --json') /bin/cat "$HOME/installed.json" ;;
    'plugin install helper@awesome-copilot') /bin/cp "$HOME/after.json" "$HOME/installed.json" ;;
    *) exit 1 ;;
esac
"#,
    );
    let session = Session::new(env);
    let agent = AgentIdDto(AgentId::Copilot);
    let repository = Some("github/awesome-copilot".to_owned());
    let discover = || {
        plugins_discover(
            &session,
            PluginsDiscoverReq {
                agent,
                query: String::new(),
                repository: repository.clone(),
            },
        )
    };
    let markets = fixture.path().join("markets.json");
    let inventory = fixture.path().join("installed.json");
    let market = json!({"name":"awesome-copilot","source":"GitHub: github/awesome-copilot"});
    fs::write(&inventory, "[]").unwrap();
    for unverified in [
        json!([]),
        json!([{"name":"awesome-copilot","source":"GitHub: other/awesome-copilot"}]),
        json!([market, market]),
    ] {
        fs::write(&markets, unverified.to_string()).unwrap();
        let result = discover();
        assert_eq!(result.status, PluginListStatus::Unsupported);
        assert!(result.plugins.is_empty());
    }
    fs::write(&markets, json!([market]).to_string()).unwrap();
    let result = discover();
    let [candidate] = result.plugins.as_slice() else {
        panic!("expected a verified candidate: {result:?}");
    };
    let request = PluginApplyReq {
        agent,
        id: candidate.id.clone(),
        action: PluginAction::Install,
        revision: candidate.revision.clone(),
        repository,
    };
    for (origins, expected) in [
        (&[None][..], PluginApplyStatus::Applied),
        (
            &[Some("GitHub: github/awesome-copilot")],
            PluginApplyStatus::Applied,
        ),
        (
            &[Some("https://github.com/other/awesome-copilot.git")],
            PluginApplyStatus::Error,
        ),
        (
            &[Some("GitHub: other/awesome-copilot")],
            PluginApplyStatus::Error,
        ),
        (
            &[Some("https://example.org/plugin.git")],
            PluginApplyStatus::Error,
        ),
        (
            &[None, Some("https://github.com/other/awesome-copilot.git")],
            PluginApplyStatus::Error,
        ),
    ] {
        fs::write(&inventory, "[]").unwrap();
        let rows: Vec<_> = origins
            .iter()
            .map(|origin| {
                json!({
                    "name":"helper", "marketplace":"awesome-copilot", "source":"marketplace",
                    "installedFrom":origin, "enabled":true
                })
            })
            .collect();
        fs::write(fixture.path().join("after.json"), json!(rows).to_string()).unwrap();
        assert_eq!(
            plugin_apply(&session, request.clone()).status,
            expected,
            "installedFrom: {origins:?}"
        );
    }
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
    assert_eq!(result.status, PluginListStatus::Ready, "{result:?}");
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
fn claude_refreshes_the_selected_marketplace_before_verifying_a_plugin_update() {
    let fixture = TempDir::new().unwrap();
    let installed_version = fixture.path().join("installed-version");
    let upstream_version = fixture.path().join("upstream-version");
    fs::write(&installed_version, "1.0.0").unwrap();
    fs::write(&upstream_version, "1.1.0").unwrap();
    let env = executable(
        fixture.path(),
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '2.1.332 (Claude Code)\n' ;;
    'plugin list --json')
        printf '[{"id":"demo@fixture","scope":"user","version":"%s","enabled":true}]\n' "$(/bin/cat "$HOME/installed-version")"
        ;;
    'plugin marketplace update --help') printf '  --json  Print a JSON result line\n' ;;
    'plugin marketplace update --json fixture')
        test ! -e "$HOME/offline" || exit 1
        if test -e "$HOME/catalog-rejected"; then
            printf '%s\n' '{"command":"marketplace-update","outcome":"failed","marketplace":"fixture"}'
            exit 0
        fi
        /bin/cp "$HOME/upstream-version" "$HOME/catalog-version"
        printf '%s\n' '{"command":"marketplace-update","outcome":"ok","marketplace":"fixture"}'
        ;;
    'plugin update --json --scope user demo@fixture')
        printf x >> "$HOME/update-calls"
        if test -e "$HOME/native-refresh-failed"; then
            printf '%s\n' 'Reading marketplace cache' '{"command":"update","outcome":"ok","pluginId":"demo@fixture","scope":"user","updateOutcome":"up_to_date","refreshFailed":true}'
            exit 0
        fi
        if test -e "$HOME/native-update-rejected"; then
            printf '%s\n' '{"command":"update","outcome":"failed","pluginId":"demo@fixture","scope":"user"}'
            exit 0
        fi
        old=$(/bin/cat "$HOME/installed-version")
        new=$old
        if test -e "$HOME/catalog-version"; then
            new=$(/bin/cat "$HOME/catalog-version")
        fi
        if test "$new" = "$old"; then
            outcome=up_to_date
            if test -e "$HOME/unconfirmed"; then
                outcome=updated
            fi
        else
            outcome=updated
            printf '%s' "$new" > "$HOME/installed-version"
        fi
        printf '{"command":"update","outcome":"ok","pluginId":"demo@fixture","scope":"user","updateOutcome":"%s","oldVersion":"%s","newVersion":"%s"}\n' "$outcome" "$old" "$new"
        ;;
    *) exit 1 ;;
esac
"#,
    );
    let session = Session::new(env);
    let agent = AgentIdDto(AgentId::Claude);
    let update = || {
        let inventory = plugins_installed(&session, PluginsInstalledReq { agent });
        let [row] = inventory.plugins.as_slice() else {
            panic!("expected one installed plugin: {inventory:?}");
        };
        plugin_apply(
            &session,
            PluginApplyReq {
                agent,
                id: row.id.clone(),
                action: PluginAction::Update,
                revision: row.revision.clone(),
                repository: None,
            },
        )
    };

    let applied = update();
    assert_eq!(applied.status, PluginApplyStatus::Applied, "{applied:?}");
    assert_eq!(fs::read_to_string(&installed_version).unwrap(), "1.1.0");
    // Maintenance update must not fabricate runtime invocations (L3-C2).
    let after_update = plugins_installed(&session, PluginsInstalledReq { agent });
    assert_eq!(after_update.plugins[0].usage.as_ref().unwrap().count, 0);
    assert!(
        after_update.plugins[0]
            .usage
            .as_ref()
            .unwrap()
            .last_used_at
            .is_none()
    );
    assert_eq!(update().status, PluginApplyStatus::Unchanged);

    fs::write(fixture.path().join("unconfirmed"), "").unwrap();
    assert_eq!(update().status, PluginApplyStatus::Error);
    fs::remove_file(fixture.path().join("unconfirmed")).unwrap();

    for flag in [
        "native-refresh-failed",
        "native-update-rejected",
        "catalog-rejected",
    ] {
        let marker = fixture.path().join(flag);
        fs::write(&marker, "").unwrap();
        let result = update();
        assert_eq!(
            result.status,
            PluginApplyStatus::Error,
            "{flag}: {result:?}"
        );
        fs::remove_file(marker).unwrap();
    }

    fs::write(fixture.path().join("offline"), "").unwrap();
    fs::write(&upstream_version, "1.2.0").unwrap();
    let failed = update();
    assert_eq!(failed.status, PluginApplyStatus::Error, "{failed:?}");
    assert_eq!(fs::read_to_string(&installed_version).unwrap(), "1.1.0");
    assert_eq!(
        fs::read(fixture.path().join("update-calls")).unwrap(),
        b"xxxxx"
    );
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
    'plugin marketplace update --help') printf 'Update a marketplace by name\n' ;;
    'plugin marketplace update fixture') ;;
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
    assert_eq!(result.status, PluginListStatus::Ready, "{result:?}");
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
        {"id":"elsewhere@ponytail","scope":"user","version":"1.0.0"},
        {"id":"candidate@ponytail","scope":"project","projectPath":"/some/other/project","version":"1.0.0"},
        {"id":"app@local","scope":"user","version":"1.0.0"}
    ]' ;;
    'plugin list --json --available') printf '%s\n' '{"installed":[
        {"id":"known@ponytail","scope":"user","version":"1.0.0"},
        {"id":"unverified@ponytail","scope":"user","version":"1.0.0"},
        {"id":"elsewhere@ponytail","scope":"user","version":"1.0.0"},
        {"id":"candidate@ponytail","scope":"project","projectPath":"/some/other/project","version":"1.0.0"},
        {"id":"app@local","scope":"user","version":"1.0.0"}
    ],"available":[
        {"pluginId":"known@ponytail","marketplaceName":"ponytail","name":"known","source":"."},
        {"pluginId":"candidate@ponytail","marketplaceName":"ponytail","name":"candidate","source":"./plugins/candidate"},
        {"pluginId":"elsewhere@ponytail","marketplaceName":"ponytail","name":"elsewhere","source":{"source":"github","repo":"elsewhere/ponytail"}},
        {"pluginId":"external@other","marketplaceName":"other","name":"external","source":{"source":"github","repo":"DietrichGebert/ponytail","sha":"0123456789abcdef0123456789abcdef01234567"}},
        {"pluginId":"same-name@local","marketplaceName":"local","name":"same-name","source":"."},
        {"pluginId":"same-name@other","marketplaceName":"other","name":"same-name","source":"."},
        {"pluginId":"invalid-path@ponytail","marketplaceName":"ponytail","name":"invalid-path","source":"./../outside"},
        {"pluginId":"pseudo@builtin","marketplaceName":"builtin","name":"pseudo","source":{"source":"github","repo":"DietrichGebert/ponytail"}}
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
    assert_eq!(result.status, PluginListStatus::Ready, "{result:?}");
    let [installed, candidate, external] = result.plugins.as_slice() else {
        panic!("expected exact installed and catalog rows: {result:?}")
    };
    assert_eq!(installed.id, "known@ponytail:user");
    assert_eq!(installed.installation, Some(PluginInstallation::Installed));
    assert!(installed.actions.is_empty());
    assert_eq!(candidate.id, "candidate@ponytail:user");
    assert!(candidate.actions.is_empty());
    assert!(candidate.revision.is_none());
    assert_eq!(external.id, "external@other:user");
    assert_eq!(external.actions, [PluginAction::Install]);
}

#[test]
fn claude_verifies_explicit_catalog_sources_without_market_registration() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '2.1.332 (Claude Code)\n' ;;
    'plugin marketplace list --json') /bin/cat "$HOME/markets.json" ;;
    'plugin list --json --available') /bin/cat "$HOME/catalog.json" ;;
    'plugin install --json --scope user superpowers@anthropic-plugin-directory')
        /bin/cp "$HOME/after.json" "$HOME/catalog.json" ;;
    *) exit 1 ;;
esac
"#,
    );
    let session = Session::new(env.clone());
    let agent = AgentIdDto(AgentId::Claude);
    let repository = Some("obra/superpowers".to_owned());
    let discover = |session: &Session| {
        plugins_discover(
            session,
            PluginsDiscoverReq {
                agent,
                query: String::new(),
                repository: repository.clone(),
            },
        )
    };
    let target = "superpowers@anthropic-plugin-directory";
    let exact = "https://github.com/obra/superpowers.git";
    let sha = "22f0b463e7a5e579904dd6211a520321035526f7";
    let plugins = fixture.path().join(".claude/plugins");
    fs::create_dir_all(&plugins).unwrap();
    let native_record = plugins.join("installed_plugins.json");
    let install_path = plugins.join("cache/anthropic-plugin-directory/superpowers/7.0.2");
    let installed_at = "2026-11-30T14:26:35.200Z";
    let installed = json!({
        "id":target, "scope":"user", "installPath":install_path, "installedAt":installed_at,
        "lastUpdated":installed_at, "version":"7.0.2", "enabled":true, "projectEnabled":false
    });
    let native_row = json!({
        "scope":"user", "installPath":install_path, "installedAt":installed_at,
        "lastUpdated":installed_at, "version":"7.0.2", "gitCommitSha":sha
    });
    let with_field = |key: &str, value| {
        let mut row = native_row.clone();
        row[key] = value;
        row
    };
    let profile = |rows| json!({"version":2, "plugins":{(target):rows}});
    let native = profile(json!([native_row]));
    let available = |id: &str, url: &str, sha: &str| {
        json!({
            "pluginId":id, "name":"Superpowers", "marketplaceName":"anthropic-plugin-directory",
            "source":{"source":"url","url":url,"sha":sha}
        })
    };
    let markets = fixture.path().join("markets.json");
    fs::write(&markets, "[]").unwrap();
    let catalog = fixture.path().join("catalog.json");
    let empty_catalog = r#"{"installed":[],"available":[]}"#;
    fs::write(&catalog, empty_catalog).unwrap();
    fs::write(&native_record, native.to_string()).unwrap();
    let empty = discover(&session);
    assert_eq!(empty.status, PluginListStatus::Ready);
    assert!(empty.plugins.is_empty());
    let before = json!({"installed":[],"available":[available(target, exact, sha)]}).to_string();
    let confirm = |session: &Session| {
        fs::write(&catalog, &before).unwrap();
        let result = discover(session);
        let [candidate] = result.plugins.as_slice() else {
            panic!("expected the explicit catalog match: {result:?}");
        };
        assert_eq!(candidate.id, format!("{target}:user"));
        assert_eq!(candidate.actions, [PluginAction::Install]);
        PluginApplyReq {
            agent,
            id: candidate.id.clone(),
            action: PluginAction::Install,
            revision: candidate.revision.clone(),
            repository: repository.clone(),
        }
    };
    let request = confirm(&session);
    let after_file = fixture.path().join("after.json");
    let apply = |session: &Session, request: &PluginApplyReq, installed, available| {
        fs::write(&catalog, &before).unwrap();
        let after = json!({"installed":installed,"available":available}).to_string();
        fs::write(&after_file, &after).unwrap();
        let result = plugin_apply(session, request.clone());
        assert_eq!(fs::read_to_string(&catalog).unwrap(), after);
        result.status
    };
    let apply_installed_only = || apply(&session, &request, json!([installed]), json!([]));
    assert_eq!(apply_installed_only(), PluginApplyStatus::Applied);
    let scoped_after_install = discover(&session);
    assert_eq!(scoped_after_install.status, PluginListStatus::Ready);
    assert!(scoped_after_install.plugins.is_empty());
    fs::write(&catalog, empty_catalog).unwrap();
    assert_eq!(
        plugin_apply(&session, request.clone()).status,
        PluginApplyStatus::Error
    );
    assert_eq!(fs::read_to_string(&catalog).unwrap(), empty_catalog);
    fs::remove_file(&native_record).unwrap();
    assert_eq!(apply_installed_only(), PluginApplyStatus::Error);
    let unrelated_catalog = json!([available(
        "unrelated@anthropic-plugin-directory",
        exact,
        sha
    )]);
    assert_eq!(
        apply(&session, &request, json!([installed]), unrelated_catalog),
        PluginApplyStatus::Error
    );
    let matching_catalog = json!([available(target, exact, sha)]);
    let conflicting_catalog = json!([available(
        target,
        "https://github.com/other/superpowers.git",
        sha
    )]);
    assert_eq!(
        apply(
            &session,
            &request,
            json!([installed]),
            matching_catalog.clone()
        ),
        PluginApplyStatus::Applied
    );

    let different_sha = "0123456789abcdef0123456789abcdef01234567";
    for (key, value) in [
        ("gitCommitSha", json!(different_sha)),
        ("gitCommitSha", json!("22f0b46")),
        ("gitCommitSha", json!("z".repeat(40))),
        ("installPath", json!(plugins.join("other"))),
        ("installedAt", json!("2026-11-29T14:26:35.200Z")),
        ("scope", json!("project")),
    ] {
        let records = profile(json!([with_field(key, value.clone())]));
        fs::write(&native_record, records.to_string()).unwrap();
        assert_eq!(
            apply_installed_only(),
            PluginApplyStatus::Error,
            "{key} = {value}"
        );
    }
    for invalid in [
        profile(json!([
            native_row,
            with_field("installPath", json!(plugins.join("other")))
        ]))
        .to_string(),
        json!({"version":2, "plugins":{"superpowers@other":[native_row]}}).to_string(),
        json!({"version":3, "plugins":{(target):[native_row]}}).to_string(),
        format!(r#"{{"version":2,"plugins":{{"{target}":[],"{target}":[{native_row}]}}}}"#),
        format!("{native}{}", " ".repeat(1024 * 1024)),
    ] {
        fs::write(&native_record, invalid).unwrap();
        assert_eq!(apply_installed_only(), PluginApplyStatus::Error);
    }
    fs::write(
        &native_record,
        profile(json!([with_field("gitCommitSha", json!(different_sha))])).to_string(),
    )
    .unwrap();
    assert_eq!(
        apply(
            &session,
            &request,
            json!([installed]),
            matching_catalog.clone()
        ),
        PluginApplyStatus::Error
    );

    fs::write(&native_record, native.to_string()).unwrap();
    for (listed, available) in [
        (json!([]), json!([])),
        (json!([installed, installed]), json!([])),
        (json!([installed]), conflicting_catalog),
    ] {
        assert_eq!(
            apply(&session, &request, listed, available),
            PluginApplyStatus::Error
        );
    }
    let unrelated = fixture.path().join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    let outside = unrelated.join("installed_plugins.json");
    fs::rename(&native_record, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &native_record).unwrap();
    assert_eq!(apply_installed_only(), PluginApplyStatus::Error);
    fs::remove_file(&native_record).unwrap();
    let mut project_row = with_field("scope", json!("project"));
    project_row["projectPath"] = json!(fixture.path().join("project"));
    fs::write(
        &native_record,
        profile(json!([
            project_row,
            with_field("gitCommitSha", json!(sha.to_ascii_uppercase()))
        ]))
        .to_string(),
    )
    .unwrap();
    for (config, plugin_dir, expected) in [
        ("inherited", &plugins, PluginApplyStatus::Applied),
        ("redirected", &unrelated, PluginApplyStatus::Error),
    ] {
        let config = fixture.path().join(config);
        fs::create_dir(&config).unwrap();
        std::os::unix::fs::symlink(plugin_dir, config.join("plugins")).unwrap();
        let alternate = Session::new(env.clone().with("CLAUDE_CONFIG_DIR", &config));
        assert_eq!(
            apply(
                &alternate,
                &confirm(&alternate),
                json!([installed]),
                json!([])
            ),
            expected,
            "{config:?}"
        );
    }

    let market = plugins.join("marketplaces/anthropic-plugin-directory");
    let manifest = market.join(".claude-plugin/marketplace.json");
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(
        &markets,
        json!([{
            "name":"anthropic-plugin-directory", "source":"github",
            "repo":"example/directory", "installLocation":market
        }])
        .to_string(),
    )
    .unwrap();
    fs::write(
        &manifest,
        json!({
            "name":"anthropic-plugin-directory",
            "plugins":[{"name":"superpowers","source":"./superpowers"}]
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(apply_installed_only(), PluginApplyStatus::Error);
    assert_eq!(
        apply(&session, &request, json!([installed]), matching_catalog),
        PluginApplyStatus::Applied
    );
    let result = discover(&session);
    let [installed] = result.plugins.as_slice() else {
        panic!("expected the verified installed entry: {result:?}");
    };
    assert_eq!(installed.id, request.id);
    assert_eq!(installed.installation, Some(PluginInstallation::Installed));
    assert!(installed.actions.is_empty());
    fs::write(&markets, "[]").unwrap();
    fs::write(
        &catalog,
        json!({"installed":[],"available":[available(target, exact, "22f0b46")]}).to_string(),
    )
    .unwrap();
    let result = discover(&session);
    let [unpinned] = result.plugins.as_slice() else {
        panic!("expected the verified source without install confirmation: {result:?}");
    };
    assert_eq!(unpinned.id, request.id);
    assert!(unpinned.actions.is_empty());
    assert!(unpinned.revision.is_none());
    fs::write(&catalog, "unreadable").unwrap();
    assert_eq!(discover(&session).status, PluginListStatus::Error);
}

#[test]
fn claude_corroborates_an_omitted_installed_target_with_its_marketplace_manifest() {
    let fixture = TempDir::new().unwrap();
    let profile = fixture.path().join("custom-claude-profile");
    let market = profile.join("plugins/marketplaces/fixture");
    let manifest = market.join(".claude-plugin/marketplace.json");
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    let env = executable(
        fixture.path(),
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '2.1.332 (Claude Code)\n' ;;
    'plugin marketplace list --json') /bin/cat "$HOME/markets.json" ;;
    'plugin list --json') /bin/cat "$HOME/installed.json" ;;
    'plugin list --json --available') /bin/cat "$HOME/catalog.json" ;;
    'plugin install --json --scope user alpha@fixture')
        /bin/cp "$HOME/after-manifest.json" "$CLAUDE_CONFIG_DIR/plugins/marketplaces/fixture/.claude-plugin/marketplace.json" &&
        /bin/cp "$HOME/after.json" "$HOME/catalog.json" ;;
    *) exit 1 ;;
esac
"#,
    )
    .with("CLAUDE_CONFIG_DIR", &profile);
    fs::write(
        fixture.path().join("markets.json"),
        json!([{
            "name":"fixture","source":"github","repo":"example/fixture","installLocation":market
        }])
        .to_string(),
    )
    .unwrap();
    let installed = json!([{
        "id":"alpha@fixture","scope":"user","version":"1.0.0","enabled":false,
        "installPath":profile.join("plugins/cache/fixture/alpha/1.0.0")
    }]);
    fs::write(fixture.path().join("installed.json"), installed.to_string()).unwrap();
    let exact = json!({"name":"alpha","source":"./alpha"});
    let before_manifest = json!({"name":"fixture","plugins":[exact]}).to_string();
    fs::write(&manifest, &before_manifest).unwrap();
    let elsewhere = json!({"source":"url","url":"https://github.com/other/fixture.git"});
    let catalog = fixture.path().join("catalog.json");
    let before = json!({"installed":[],"available":[{
        "pluginId":"alpha@fixture","marketplaceName":"fixture","name":"alpha","source":"./alpha"
    }]})
    .to_string();
    fs::write(&catalog, &before).unwrap();
    let session = Session::new(env);
    let agent = AgentIdDto(AgentId::Claude);
    let repository = Some("example/fixture".to_owned());
    let discover = || {
        plugins_discover(
            &session,
            PluginsDiscoverReq {
                agent,
                query: String::new(),
                repository: repository.clone(),
            },
        )
    };
    let result = discover();
    let [candidate] = result.plugins.as_slice() else {
        panic!("expected the relative catalog match: {result:?}");
    };
    assert_eq!(candidate.id, "alpha@fixture:user");
    let request = PluginApplyReq {
        agent,
        id: candidate.id.clone(),
        action: PluginAction::Install,
        revision: candidate.revision.clone(),
        repository: repository.clone(),
    };
    for (plugins, catalog_rows, expected) in [
        (
            json!([{"name":"alpha","source":elsewhere},{"name":"sibling","source":"./sibling"}]),
            json!([]),
            PluginApplyStatus::Error,
        ),
        (
            json!([{"name":"sibling","source":"./sibling"}]),
            json!([]),
            PluginApplyStatus::Error,
        ),
        (
            json!([exact, {"name":"alpha","source":elsewhere}]),
            json!([]),
            PluginApplyStatus::Error,
        ),
        (
            json!([exact]),
            json!([{
                "pluginId":"alpha@fixture","marketplaceName":"fixture","name":"alpha","source":elsewhere
            }]),
            PluginApplyStatus::Error,
        ),
        (json!([exact]), json!([]), PluginApplyStatus::Applied),
    ] {
        fs::write(&catalog, &before).unwrap();
        fs::write(&manifest, &before_manifest).unwrap();
        fs::write(
            fixture.path().join("after-manifest.json"),
            json!({"name":"fixture","plugins":plugins}).to_string(),
        )
        .unwrap();
        fs::write(
            fixture.path().join("after.json"),
            json!({"installed":installed,"available":catalog_rows}).to_string(),
        )
        .unwrap();
        let result = plugin_apply(&session, request.clone());
        assert_eq!(result.status, expected, "{plugins}: {result:?}");
        assert_ne!(fs::read_to_string(&catalog).unwrap(), before);
    }
    let result = discover();
    let [installed] = result.plugins.as_slice() else {
        panic!("expected the manifest-verified installed entry: {result:?}");
    };
    assert_eq!(installed.id, request.id);
    assert_eq!(installed.installation, Some(PluginInstallation::Installed));
    assert_eq!(installed.enabled, Some(false));
    assert!(installed.actions.is_empty());

    let outside = fixture.path().join("outside-marketplace.json");
    fs::rename(&manifest, &outside).unwrap();
    std::os::unix::fs::symlink(outside, manifest).unwrap();
    let unverifiable = discover();
    assert_eq!(unverifiable.status, PluginListStatus::Ready);
    assert!(unverifiable.plugins.is_empty());
}

#[test]
fn claude_catalog_withholds_user_installs_and_revalidates_scope_on_apply() {
    let fixture = TempDir::new().unwrap();
    let env = executable(
        fixture.path(),
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '2.1.332 (Claude Code)\n' ;;
    'plugin list --json --available') /bin/cat "$HOME/catalog.json" ;;
    'plugin list --json') /bin/cat "$HOME/installed.json" ;;
    'plugin install --json --scope user candidate@fixture')
        printf '%s\n' '[{"id":"candidate@fixture","scope":"user","enabled":true}]' > "$HOME/installed.json" ;;
    *) exit 1 ;;
esac
"#,
    );
    let session = Session::new(env);
    let agent = AgentIdDto(AgentId::Claude);
    let catalog = fixture.path().join("catalog.json");
    let snapshot = |scope: &str| {
        json!({
            "installed":[
                {"id":"existing@fixture","scope":"user"},
                {"id":"candidate@fixture","scope":scope,"projectPath":"/some/other/project"}
            ],
            "available":[
                {"pluginId":"existing@fixture","marketplaceName":"fixture","name":"Existing","source":"."},
                {"pluginId":"candidate@fixture","marketplaceName":"fixture","name":"Candidate","source":"./candidate"}
            ]
        })
        .to_string()
    };
    fs::write(&catalog, snapshot("project")).unwrap();
    let result = plugins_discover(
        &session,
        PluginsDiscoverReq {
            agent,
            query: String::new(),
            repository: None,
        },
    );
    let [candidate] = result.plugins.as_slice() else {
        panic!("expected only the user-installable candidate: {result:?}");
    };
    assert_eq!(candidate.id, "candidate@fixture:user");
    assert_eq!(candidate.actions, [PluginAction::Install]);
    let request = PluginApplyReq {
        agent,
        id: candidate.id.clone(),
        action: PluginAction::Install,
        revision: candidate.revision.clone(),
        repository: None,
    };
    fs::write(&catalog, snapshot("user")).unwrap();
    assert_eq!(
        plugin_apply(&session, request.clone()).status,
        PluginApplyStatus::Error
    );
    assert!(!fixture.path().join("installed.json").exists());

    fs::write(&catalog, snapshot("local")).unwrap();
    assert_eq!(
        plugin_apply(&session, request).status,
        PluginApplyStatus::Applied
    );
}

#[test]
fn user_plugin_action_explains_when_the_open_project_pin_is_unverifiable() {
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

#[test]
fn claude_config_dir_profiles_isolate_plugin_metadata_keys_labels_and_usage() {
    let fixture = TempDir::new().unwrap();
    let root = fixture.path();
    let oah_home = root.join("oah-home");
    let env_base = executable(
        root,
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '2.1.332 (Claude Code)\n' ;;
    'plugin list --json') /bin/cat "$CLAUDE_CONFIG_DIR/my-list.json" ;;
    *) exit 2 ;;
esac
"#,
    )
    .with("OAH_HOME", &oah_home);

    for (profile, version) in [("profile-a", "1.0.0"), ("profile-b", "2.0.0")] {
        let dir = root.join(profile);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("my-list.json"),
            format!(
                r#"[{{"id":"native@fixture","scope":"user","enabled":true,"version":"{version}"}}]"#
            ),
        )
        .unwrap();
    }

    let agent = AgentIdDto(AgentId::Claude);
    let session_a = Session::new(
        env_base
            .clone()
            .with("CLAUDE_CONFIG_DIR", root.join("profile-a")),
    );
    let list_a = plugins_installed(&session_a, PluginsInstalledReq { agent });
    assert_eq!(list_a.plugins.len(), 1);
    let key_a = list_a.plugins[0]
        .meta_key
        .clone()
        .expect("Claude profile A plugin carries opaque meta_key");
    assert!(key_a.starts_with("plugin:v1:"));
    assert_eq!(list_a.plugins[0].usage.as_ref().unwrap().count, 0);

    let cancel = CancelToken::new();
    let ctx_a = session_a.ctx(&cancel, &NoProgress);
    oah_core::app::skill_plugin_meta_set_labels(
        &ctx_a,
        oah_core::app::SetItemLabelsReq {
            key: key_a.clone(),
            kind: oah_core::app::ItemMetaKind::Plugin,
            labels: vec![oah_core::app::CustomLabelDto {
                text: "A-only".into(),
                color: "blue".into(),
            }],
        },
    )
    .unwrap();
    oah_core::app::skill_plugin_meta_record_usage(
        &ctx_a,
        oah_core::app::RecordItemUsageReq {
            key: key_a.clone(),
            kind: oah_core::app::ItemMetaKind::Plugin,
        },
    )
    .unwrap();

    let reread_a = plugins_installed(&session_a, PluginsInstalledReq { agent });
    assert_eq!(reread_a.plugins[0].labels.len(), 1);
    assert_eq!(reread_a.plugins[0].labels[0].text, "A-only");
    assert_eq!(reread_a.plugins[0].usage.as_ref().unwrap().count, 1);

    // Separate CLAUDE_CONFIG_DIR sharing HOME and OAH_HOME must get a completely distinct key,
    // empty labels, and zero count.
    let session_b = Session::new(env_base.with("CLAUDE_CONFIG_DIR", root.join("profile-b")));
    let list_b = plugins_installed(&session_b, PluginsInstalledReq { agent });
    assert_eq!(list_b.plugins.len(), 1);
    let key_b = list_b.plugins[0]
        .meta_key
        .clone()
        .expect("Claude profile B plugin carries opaque meta_key");
    assert!(key_b.starts_with("plugin:v1:"));
    assert_ne!(key_a, key_b);
    assert!(list_b.plugins[0].labels.is_empty());
    assert_eq!(list_b.plugins[0].usage.as_ref().unwrap().count, 0);
    assert!(
        list_b.plugins[0]
            .usage
            .as_ref()
            .unwrap()
            .last_used_at
            .is_none()
    );
}

#[test]
fn opencode_declaration_keeps_stable_metadata_key_and_reports_unavailable_usage_across_sessions() {
    let fixture = TempDir::new().unwrap();
    let root = fixture.path();
    let oah_home = root.join("oah-home");
    let env = executable(root, "opencode", "#!/bin/sh\nprintf 'opencode v2.4.3\\n'\n")
        .with("OAH_HOME", &oah_home)
        .with(
            "OPENCODE_CONFIG_CONTENT",
            r#"{"plugin":["profile-inline"]}"#,
        );

    let agent = AgentIdDto(AgentId::Opencode);
    let session_1 = Session::new(env.clone());
    let first = plugins_installed(&session_1, PluginsInstalledReq { agent });
    assert_eq!(first.plugins.len(), 1);
    let key_1 = first.plugins[0]
        .meta_key
        .clone()
        .expect("OpenCode declaration carries opaque persistent meta_key");
    assert!(key_1.starts_with("plugin:v1:"));
    // L3-C2: OpenCode runtime is not observable by OAH, so unobserved usage MUST be None
    // (unavailable), never 0 / Unused.
    assert!(
        first.plugins[0].usage.is_none(),
        "unobserved OpenCode plugin must report unavailable usage, got {:?}",
        first.plugins[0].usage
    );

    // Save a custom label under Session 1.
    let cancel = CancelToken::new();
    let ctx_1 = session_1.ctx(&cancel, &NoProgress);
    oah_core::app::skill_plugin_meta_set_labels(
        &ctx_1,
        oah_core::app::SetItemLabelsReq {
            key: key_1.clone(),
            kind: oah_core::app::ItemMetaKind::Plugin,
            labels: vec![oah_core::app::CustomLabelDto {
                text: "SessionStable".into(),
                color: "emerald".into(),
            }],
        },
    )
    .unwrap();

    // Fresh Session 2 gets a new RandomState for agent_update_key, yet MUST produce the exact same
    // persistent meta_key, retain the saved label, and keep unobserved usage unavailable (None).
    let session_2 = Session::new(env.clone());
    let second = plugins_installed(&session_2, PluginsInstalledReq { agent });
    assert_eq!(second.plugins.len(), 1);
    assert_eq!(second.plugins[0].meta_key.as_deref(), Some(key_1.as_str()));
    assert_eq!(second.plugins[0].labels.len(), 1);
    assert_eq!(second.plugins[0].labels[0].text, "SessionStable");
    assert!(second.plugins[0].usage.is_none());

    // When an explicit usage event IS recorded, a fresh Session 3 retains both label and count
    // under the exact same persistent key.
    let ctx_2 = session_2.ctx(&cancel, &NoProgress);
    oah_core::app::skill_plugin_meta_record_usage(
        &ctx_2,
        oah_core::app::RecordItemUsageReq {
            key: key_1.clone(),
            kind: oah_core::app::ItemMetaKind::Plugin,
        },
    )
    .unwrap();
    let session_3 = Session::new(env);
    let third = plugins_installed(&session_3, PluginsInstalledReq { agent });
    assert_eq!(third.plugins.len(), 1);
    assert_eq!(third.plugins[0].meta_key.as_deref(), Some(key_1.as_str()));
    assert_eq!(third.plugins[0].labels.len(), 1);
    assert_eq!(third.plugins[0].labels[0].text, "SessionStable");
    assert_eq!(third.plugins[0].usage.as_ref().unwrap().count, 1);
    assert!(
        third.plugins[0]
            .usage
            .as_ref()
            .unwrap()
            .last_used_at
            .is_some()
    );
}

#[test]
fn claude_plugin_enable_does_not_increment_usage_and_stage_selection_records_real_execution() {
    let fixture = TempDir::new().unwrap();
    let root = oah_core::paths::canonical_folder(fixture.path()).unwrap();
    let claude_dir = root.join("claude-profile");
    let oah_home = root.join("oah-home");
    let repo = root.join("repo");
    let state = repo.join(".git/oah");
    fs::create_dir_all(repo.join(".oah")).unwrap();
    fs::create_dir_all(&state).unwrap();

    // Set up a real Claude plugin install directory with a manifest and a deliverable skill.
    let plugin_install = claude_dir.join("plugins/cache/fixture/demo/1.0.0");
    let plugin_skill = plugin_install.join("skills/tdd");
    fs::create_dir_all(plugin_install.join(".claude-plugin")).unwrap();
    fs::create_dir_all(&plugin_skill).unwrap();
    fs::write(
        plugin_install.join(".claude-plugin/plugin.json"),
        r#"{"name":"demo","skills":["skills"]}"#,
    )
    .unwrap();
    fs::write(
        plugin_skill.join("SKILL.md"),
        "---\nname: tdd\ndescription: Test-first discipline from demo plugin.\n---\nWrite tests first.\n",
    )
    .unwrap();
    fs::write(
        claude_dir.join("plugins/installed_plugins.json"),
        serde_json::json!({
            "version": 2,
            "plugins": {
                "demo@fixture": [{
                    "scope": "user",
                    "installPath": plugin_install,
                    "installedAt": "2026-12-18T00:00:00Z"
                }]
            }
        })
        .to_string(),
    )
    .unwrap();
    // Start disabled in both native CLI list and Claude settings.json.
    fs::write(
        claude_dir.join("settings.json"),
        r#"{"enabledPlugins":{"demo@fixture":false}}"#,
    )
    .unwrap();
    fs::write(
        claude_dir.join("installed.json"),
        r#"[{"id":"demo@fixture","scope":"user","enabled":false,"version":"1.0.0"}]"#,
    )
    .unwrap();
    fs::write(
        repo.join(".oah/config.toml"),
        "[stages]\ninitial = \"claude\"\n\n[skills]\ntelemetry = true\nrules = [{ skill = \"tdd\", kinds = [\"implementation\"], stages = [\"initial\"], reason = \"test-first\" }]\n",
    )
    .unwrap();

    let env = executable(
        &root,
        "claude",
        r#"#!/bin/sh
case "$*" in
    '--version') printf '2.1.332 (Claude Code)\n' ;;
    'plugin list --json') /bin/cat "$CLAUDE_CONFIG_DIR/installed.json" ;;
    'plugin enable --json --scope user demo@fixture')
        printf '%s\n' '[{"id":"demo@fixture","scope":"user","enabled":true,"version":"1.0.0"}]' > "$CLAUDE_CONFIG_DIR/installed.json"
        printf '%s\n' '{"enabledPlugins":{"demo@fixture":true}}' > "$CLAUDE_CONFIG_DIR/settings.json"
        printf '{"command":"enable","outcome":"ok","pluginId":"demo@fixture","scope":"user"}\n'
        ;;
    *) exit 2 ;;
esac
"#,
    )
    .with("CLAUDE_CONFIG_DIR", &claude_dir)
    .with("OAH_HOME", &oah_home);

    let session = Session::new(env);
    let agent = AgentIdDto(AgentId::Claude);

    // 1. Before enable: covered zero (0 calls, enabled = false).
    let before = plugins_installed(&session, PluginsInstalledReq { agent });
    assert_eq!(before.plugins.len(), 1);
    let row = &before.plugins[0];
    assert_eq!(row.enabled, Some(false));
    assert_eq!(row.usage.as_ref().unwrap().count, 0);
    assert!(row.usage.as_ref().unwrap().last_used_at.is_none());

    // 2. Enable via plugin_apply MUST NOT increment usage count (L3-C2).
    let enabled = plugin_apply(
        &session,
        PluginApplyReq {
            agent,
            id: row.id.clone(),
            action: PluginAction::Enable,
            revision: row.revision.clone(),
            repository: None,
        },
    );
    assert_eq!(enabled.status, PluginApplyStatus::Applied, "{enabled:?}");
    let after_enable = plugins_installed(&session, PluginsInstalledReq { agent });
    assert_eq!(after_enable.plugins[0].enabled, Some(true));
    assert_eq!(after_enable.plugins[0].usage.as_ref().unwrap().count, 0);
    assert!(
        after_enable.plugins[0]
            .usage
            .as_ref()
            .unwrap()
            .last_used_at
            .is_none()
    );

    // 3. Real production skill selection via packet_render::stage_plans selects demo:tdd from the
    // enabled Claude plugin and increments the plugin's usage count end-to-end.
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let plan = oah_core::packet_render::stage_plans(
        &ctx,
        &repo,
        &state,
        &["src/lib.rs"],
        oah_core::packet_render::StagePlanOptions {
            kind: Some("implementation"),
            no_rerank: true,
            ..Default::default()
        },
        |_| {},
    )
    .unwrap();
    assert!(
        plan.stages[0].skills.iter().any(|s| s.id == "demo:tdd"),
        "expected stage_plans to select plugin skill demo:tdd, got {:?}",
        plan.stages[0].skills
    );

    let after_exec = plugins_installed(&session, PluginsInstalledReq { agent });
    assert_eq!(after_exec.plugins[0].usage.as_ref().unwrap().count, 1);
    assert!(
        after_exec.plugins[0]
            .usage
            .as_ref()
            .unwrap()
            .last_used_at
            .is_some()
    );
}
