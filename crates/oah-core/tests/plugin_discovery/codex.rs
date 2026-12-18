use oah_core::app::{Session, plugin_apply, plugins_discover, plugins_installed};
use oah_core::config::AgentId;
use oah_core::dto::{
    AgentIdDto, PluginAction, PluginApplyReq, PluginApplyStatus, PluginInstallation, PluginListDto,
    PluginListStatus, PluginsDiscoverReq, PluginsInstalledReq,
};
use oah_core::paths::Env;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use tempfile::TempDir;

const PROVIDER: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
    printf 'codex-cli 0.172.0\n'
elif [ "$1 $2 $3" = 'plugin list --json' ]; then
    /bin/cat "$CODEX_HOME/native.json"
elif [ "$#" = 3 ] && [ "$1 $2 $3" = 'plugin remove ponytail@ponytail' ]; then
    printf '{"installed":[],"available":[]}\n' > "$CODEX_HOME/native.json"
else
    exit 2
fi
"#;
const EMPTY_LIST: &str = r#"{"installed":[],"available":[]}"#;

struct Replica {
    _root: TempDir,
    profile: std::path::PathBuf,
    session: Session,
}

impl Replica {
    fn new(executable: &str) -> Self {
        let root = TempDir::new().unwrap();
        let bin = root.path().join("bin");
        let profile = root.path().join("active-profile");
        let home_key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        fs::create_dir(&bin).unwrap();
        fs::create_dir(&profile).unwrap();
        let program = bin.join("codex");
        fs::write(&program, executable).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        let env = Env::new(root.path())
            .unwrap()
            .with(home_key, root.path())
            .with("CODEX_HOME", &profile)
            .with("PATH", bin);
        Self {
            _root: root,
            profile,
            session: Session::new(env),
        }
    }

    fn native(&self, value: &str) {
        fs::write(self.profile.join("native.json"), value).unwrap();
    }

    fn inventory(&self, id: AgentId) -> PluginListDto {
        plugins_installed(
            &self.session,
            PluginsInstalledReq {
                agent: AgentIdDto(id),
            },
        )
    }
}

fn installed(version: &str, enabled: bool) -> String {
    json!({"installed":[{
        "pluginId":"ponytail@ponytail", "name":"ponytail", "marketplaceName":"ponytail", "version":version,
        "installed":true, "enabled":enabled, "installPolicy":"AVAILABLE", "source":{"source":"git","url":"https://github.com/example/ponytail"}
    }], "available":[]}).to_string()
}

#[test]
fn codex_native_state_uses_the_active_profile_and_distinguishes_empty_read_failure_and_missing() {
    let replica = Replica::new(PROVIDER);
    fs::create_dir_all(
        replica
            .profile
            .join("plugins/cache/ponytail/ponytail/5.3.3"),
    )
    .unwrap();
    replica.native(&installed("5.3.3", false));
    let result = replica.inventory(AgentId::Codex);
    assert_eq!(result.status, PluginListStatus::Ready);
    let row = &result.plugins[0];
    assert_eq!(row.version.as_deref(), Some("5.3.3"));
    assert_eq!(row.enabled, Some(false));
    assert_eq!(row.scope.as_deref(), Some("user"));

    replica.native(EMPTY_LIST);
    let empty = replica.inventory(AgentId::Codex);
    assert_eq!(empty.status, PluginListStatus::Ready);
    assert!(empty.plugins.is_empty());

    replica.native(r#"{"installed":[]}"#);
    assert_eq!(
        replica.inventory(AgentId::Codex).status,
        PluginListStatus::Error
    );
    assert_eq!(
        replica.inventory(AgentId::Copilot).status,
        PluginListStatus::Unavailable
    );
}

#[test]
fn older_codex_cli_is_unsupported_even_when_cache_exists() {
    let replica = Replica::new("#!/bin/sh\nprintf 'codex-cli 0.110.0\\n'\n");
    fs::create_dir_all(
        replica
            .profile
            .join("plugins/cache/ponytail/ponytail/5.3.3"),
    )
    .unwrap();
    replica.native(&installed("5.3.3", true));
    assert_eq!(
        replica.inventory(AgentId::Codex).status,
        PluginListStatus::Unsupported
    );
}

#[test]
fn codex_catalog_keeps_unique_plugins_actionable_when_remote_ids_are_ambiguous() {
    let replica = Replica::new(PROVIDER);
    let plugin = |name: &str, version: &str| {
        json!({
            "pluginId": format!("{name}@remote"), "name": name, "marketplaceName": "remote",
            "version": version, "installed": false, "enabled": false,
            "installPolicy": "AVAILABLE", "source": {"source": "remote", "id": format!("{name}-{version}")}
        })
    };
    replica.native(
        &json!({"installed": [], "available": [
            plugin("ambiguous", "1.0.0"), plugin("useful", "1.0.0"), plugin("ambiguous", "2.0.0")
        ]})
        .to_string(),
    );

    let catalog = plugins_discover(
        &replica.session,
        PluginsDiscoverReq {
            agent: AgentIdDto(AgentId::Codex),
            query: String::new(),
            repository: None,
        },
    );
    assert_eq!(catalog.status, PluginListStatus::Ready);
    let [ambiguous, unique] = catalog.plugins.as_slice() else {
        panic!("expected two distinct results");
    };
    assert_eq!(ambiguous.id, "ambiguous@remote");
    assert!(
        ambiguous.actions.is_empty() && ambiguous.revision.is_none() && ambiguous.version.is_none()
    );
    assert_eq!(unique.id, "useful@remote");
    assert_eq!(unique.actions, [PluginAction::Install]);
    assert!(unique.revision.is_some());
}

#[test]
fn native_remove_refuses_unsafe_unconfirmed_and_stale_targets_then_verifies_the_confirmed_removal()
{
    let replica = Replica::new(PROVIDER);
    replica.native(&installed("5.3.3", true));
    let inventory = replica.inventory(AgentId::Codex);
    let row = &inventory.plugins[0];
    let req = PluginApplyReq {
        agent: AgentIdDto(AgentId::Codex),
        id: row.id.clone(),
        action: PluginAction::Remove,
        revision: row.revision.clone(),
        repository: None,
    };
    for request in [
        PluginApplyReq {
            id: "--all".to_owned(),
            ..req.clone()
        },
        PluginApplyReq {
            id: "ponytail@ponytail;touch bad".to_owned(),
            ..req.clone()
        },
        PluginApplyReq {
            id: "https://github.com/example/ponytail".to_owned(),
            ..req.clone()
        },
        PluginApplyReq {
            revision: None,
            ..req.clone()
        },
    ] {
        assert_eq!(
            plugin_apply(&replica.session, request).status,
            PluginApplyStatus::Error
        );
        assert_eq!(replica.inventory(AgentId::Codex), inventory);
    }

    replica.native(&installed("5.4.0", true));
    assert_eq!(
        plugin_apply(&replica.session, req.clone()).status,
        PluginApplyStatus::Error
    );
    let changed = replica.inventory(AgentId::Codex);
    assert_eq!(changed.plugins[0].version.as_deref(), Some("5.4.0"));
    let confirmed = PluginApplyReq {
        revision: changed.plugins[0].revision.clone(),
        ..req
    };
    assert_eq!(
        plugin_apply(&replica.session, confirmed).status,
        PluginApplyStatus::Applied
    );
    let removed = replica.inventory(AgentId::Codex);
    assert_eq!(removed.status, PluginListStatus::Ready);
    assert!(removed.plugins.is_empty());
}

#[test]
fn repository_links_use_codex_git_sources_and_revalidate_before_install() {
    let replica = Replica::new(
        r#"#!/bin/sh
case "$*" in
    '--version') printf 'codex-cli 0.172.0\n' ;;
    'plugin list --json'|'plugin list --json --available')
        printf '%s\n' "$*" >> "$CODEX_HOME/reads"
        /bin/cat "$CODEX_HOME/native.json" ;;
    'plugin add ponytail@ponytail')
        printf 'added' > "$CODEX_HOME/applied"
        /bin/cp "$CODEX_HOME/after.json" "$CODEX_HOME/native.json" ;;
    *) exit 1 ;;
esac
"#,
    );
    let exact = "https://github.com/DietrichGebert/ponytail.git";
    let other = "https://github.com/elsewhere/ponytail.git";
    let plugin = |name: &str, url: &str, installed: bool| {
        json!({
            "pluginId": format!("{name}@ponytail"), "name": name, "marketplaceName": "ponytail",
            "version": "5.3.3", "installed": installed, "enabled": installed,
            "installPolicy": "AVAILABLE", "source": {"source": "git", "url": url},
            "marketplaceSource": {"source": exact}
        })
    };
    let snapshot = |url| {
        json!({ "installed": [], "available": [
        plugin("ponytail", url, false), plugin("lookalike", other, false),
        plugin("ambiguous", exact, false), plugin("ambiguous", other, false),
    ] })
        .to_string()
    };
    replica.native(&snapshot(exact));
    let discover = |repository: &str| {
        plugins_discover(
            &replica.session,
            PluginsDiscoverReq {
                agent: AgentIdDto(AgentId::Codex),
                query: String::new(),
                repository: Some(repository.to_owned()),
            },
        )
    };
    let found = discover("dietrichgebert/ponytail");
    assert_eq!(found.status, PluginListStatus::Ready);
    assert_eq!(found.plugins.len(), 1);
    assert_eq!(found.plugins[0].id, "ponytail@ponytail");
    assert_eq!(found.plugins[0].actions, [PluginAction::Install]);
    assert_eq!(
        fs::read_to_string(replica.profile.join("reads")).unwrap(),
        "plugin list --json --available\n"
    );

    let request = PluginApplyReq {
        agent: AgentIdDto(AgentId::Codex),
        id: found.plugins[0].id.clone(),
        action: PluginAction::Install,
        revision: found.plugins[0].revision.clone(),
        repository: Some("DietrichGebert/Ponytail".to_owned()),
    };
    for forged in [
        PluginApplyReq {
            repository: None,
            ..request.clone()
        },
        PluginApplyReq {
            id: "lookalike@ponytail".to_owned(),
            ..request.clone()
        },
        PluginApplyReq {
            repository: Some("elsewhere/ponytail".to_owned()),
            ..request.clone()
        },
    ] {
        assert_eq!(
            plugin_apply(&replica.session, forged).status,
            PluginApplyStatus::Error
        );
    }
    replica.native(&snapshot(other));
    assert_eq!(
        plugin_apply(&replica.session, request.clone()).status,
        PluginApplyStatus::Error
    );
    assert!(!replica.profile.join("applied").exists());

    replica.native(&snapshot(exact));
    fs::write(replica.profile.join("after.json"), json!({
        "installed": [plugin("ponytail", exact, true), plugin("lookalike", other, true)], "available": []
    }).to_string()).unwrap();
    assert_eq!(
        plugin_apply(&replica.session, request).status,
        PluginApplyStatus::Applied
    );
    let found = discover("dietrichgebert/ponytail");
    assert_eq!(found.plugins.len(), 1);
    assert_eq!(found.plugins[0].id, "ponytail@ponytail");
    assert_eq!(
        found.plugins[0].installation,
        Some(PluginInstallation::Installed)
    );
    assert!(found.plugins[0].actions.is_empty());
    assert!(found.plugins[0].revision.is_none());
}

fn codex_scoped_install_with_stalled_registry(
    local_plugin: Value,
    marketplace: &str,
    incomplete: bool,
) -> PluginApplyStatus {
    let replica = Replica::new(
        r#"#!/bin/sh
case "$*" in
    '--version') printf 'codex-cli 0.172.0\n' ;;
    'plugin list --json --available') /bin/cat "$CODEX_HOME/native.json" ;;
    'plugin add ponytail@ponytail') /bin/cp "$CODEX_HOME/after.json" "$CODEX_HOME/local.json" ;;
    'plugin list --json') exec /bin/sleep 60 ;;
    'plugin marketplace list --json') /bin/cat "$CODEX_HOME/markets.json" ;;
    'plugin list --json --marketplace '*)
        if [ -f "$CODEX_HOME/incomplete" ]; then
            printf 'Warning: failed to list remote marketplace plugins\n' >&2
        fi
        /bin/cat "$CODEX_HOME/local.json" ;;
    *) exit 1 ;;
esac
"#,
    );
    let mut candidate = codex_local_plugin("ponytail", "https://github.com/example/ponytail");
    candidate["installed"] = json!(false);
    replica.native(&json!({"installed":[],"available":[candidate]}).to_string());
    fs::write(
        replica.profile.join("markets.json"),
        json!({"marketplaces":[{"name":marketplace}]}).to_string(),
    )
    .unwrap();
    fs::write(
        replica.profile.join("after.json"),
        json!({"installed":[local_plugin],"available":[]}).to_string(),
    )
    .unwrap();
    if incomplete {
        fs::write(replica.profile.join("incomplete"), "").unwrap();
    }
    let agent = AgentIdDto(AgentId::Codex);
    let repository = Some("example/ponytail".to_owned());
    let result = plugins_discover(
        &replica.session,
        PluginsDiscoverReq {
            agent,
            query: String::new(),
            repository: repository.clone(),
        },
    );
    let [candidate] = result.plugins.as_slice() else {
        panic!("expected the scoped candidate before the timeout: {result:?}");
    };
    let result = plugin_apply(
        &replica.session,
        PluginApplyReq {
            agent,
            id: candidate.id.clone(),
            action: PluginAction::Install,
            revision: candidate.revision.clone(),
            repository,
        },
    );
    assert!(replica.profile.join("local.json").exists());
    result.status
}

fn codex_local_plugin(name: &str, url: &str) -> Value {
    json!({
        "pluginId":format!("{name}@ponytail"), "name":name, "marketplaceName":"ponytail",
        "installed":true, "enabled":true, "installPolicy":"AVAILABLE",
        "source":{"source":"git","url":url}
    })
}

#[test]
fn codex_repository_install_uses_local_read_back_after_registry_timeout() {
    let installed = codex_local_plugin("ponytail", "https://github.com/example/ponytail.git");
    let status = codex_scoped_install_with_stalled_registry(installed, "ponytail", false);
    assert_eq!(status, PluginApplyStatus::Applied);
}

#[test]
fn codex_repository_install_rejects_incomplete_or_unrelated_local_read_back() {
    let exact = "https://github.com/example/ponytail.git";
    for (name, url, market, incomplete) in [
        (
            "ponytail",
            "https://github.com/other/ponytail.git",
            "ponytail",
            false,
        ),
        (
            "ponytail",
            "https://github.com/example/ponytail/tree/main",
            "ponytail",
            false,
        ),
        ("unrelated", exact, "ponytail", false),
        ("ponytail", exact, "unrelated", false),
        ("ponytail", exact, "ponytail", true),
    ] {
        let status = codex_scoped_install_with_stalled_registry(
            codex_local_plugin(name, url),
            market,
            incomplete,
        );
        assert_eq!(
            status,
            PluginApplyStatus::Error,
            "{name}, {url}, {market}, {incomplete}"
        );
    }
}

#[test]
fn plugin_maintenance_actions_keep_usage_at_zero_until_observed_execution() {
    let replica = Replica::new(
        r#"#!/bin/sh
case "$*" in
    '--version') printf 'codex-cli 0.172.0\n' ;;
    'plugin list --json'|'plugin list --json --available')
        /bin/cat "$CODEX_HOME/native.json" ;;
    'plugin add ponytail@ponytail'|'plugin enable ponytail@ponytail'|'plugin update ponytail@ponytail')
        /bin/cp "$CODEX_HOME/after.json" "$CODEX_HOME/native.json" ;;
    *) exit 1 ;;
esac
"#,
    );
    let make_doc = |installed: bool, enabled: bool, version: &str| {
        let entry = json!({
            "pluginId": "ponytail@ponytail",
            "name": "ponytail",
            "marketplaceName": "ponytail",
            "version": version,
            "installed": installed,
            "enabled": enabled,
            "installPolicy": "AVAILABLE",
            "source": {"source": "git", "url": "https://github.com/example/ponytail.git"},
            "marketplaceSource": {"source": "https://github.com/example/ponytail.git"}
        });
        if installed {
            json!({ "installed": [entry], "available": [] }).to_string()
        } else {
            json!({ "installed": [], "available": [entry] }).to_string()
        }
    };

    // 1. Install
    replica.native(&make_doc(false, false, "1.0.0"));
    fs::write(
        replica.profile.join("after.json"),
        make_doc(true, false, "1.0.0"),
    )
    .unwrap();
    let catalog = plugins_discover(
        &replica.session,
        PluginsDiscoverReq {
            agent: AgentIdDto(AgentId::Codex),
            query: "ponytail".into(),
            repository: None,
        },
    );
    let install_rev = catalog.plugins[0].revision.clone();
    assert_eq!(
        plugin_apply(
            &replica.session,
            PluginApplyReq {
                agent: AgentIdDto(AgentId::Codex),
                id: "ponytail@ponytail".into(),
                action: PluginAction::Install,
                revision: install_rev,
                repository: None,
            },
        )
        .status,
        PluginApplyStatus::Applied
    );

    // After install, usage must STILL be 0 (Unused) with opaque meta_key.
    let after_install = replica.inventory(AgentId::Codex);
    let plugin = &after_install.plugins[0];
    let meta_key = plugin
        .meta_key
        .as_deref()
        .expect("installed plugin carries opaque meta_key");
    assert!(meta_key.starts_with("plugin:v1:"));
    assert_eq!(plugin.usage.as_ref().unwrap().count, 0);
    assert!(plugin.usage.as_ref().unwrap().last_used_at.is_none());

    // Recording one observed execution increments count to 1.
    let cancel = oah_core::tasks::CancelToken::new();
    let ctx = replica.session.ctx(&cancel, &oah_core::tasks::NoProgress);
    oah_core::app::skill_plugin_meta_record_usage(
        &ctx,
        oah_core::app::RecordItemUsageReq {
            key: meta_key.to_owned(),
            kind: oah_core::app::ItemMetaKind::Plugin,
        },
    )
    .unwrap();

    let after_exec = replica.inventory(AgentId::Codex);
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
