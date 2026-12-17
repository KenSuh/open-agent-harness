use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use oah_core::config::{SourceConfig, SourceTable};
use oah_core::paths::{Env, canonical_folder};
use oah_core::skills::inventory::{SkillRoot, SkillSelector, installed};
use oah_core::skills::roots::{
    DefaultRootOptions, KitCache, KitCatalogEntry, default_roots, kit_roots,
};
use oah_core::skills::selection::select;
use serde_json::{Value, json};

const RULES: &str = r#"
[skills]
rules = [
    { skill = "project" },
    { skill = "orca-cli" },
    { skill = "claude:addon" },
    { skill = "codex:keep" },
    { skill = "codex:muted" },
    { skill = "off:disabled" },
]
"#;

fn write(base: &Path, file: &str, content: impl AsRef<[u8]>) {
    let file = base.join(file);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

fn fixture(base: &Path) {
    for (path, name) in [
        ("repo/.claude/skills/main", "project"),
        ("repo/.agents/skills/shadow", "project"),
        ("home/.agents/skills/shared", "shared"),
        ("home/profiles/first/skills/user", "user-claude"),
        ("home/profiles/second/skills/user", "user-codex"),
        ("repo/plugin/extra/addon/nested", "addon"),
        ("repo/plugin/extra/outer", "out"),
        ("repo/plugin/extra/outer/skipped", "nested"),
        ("repo/plugin/extra/.internal/hidden", "hidden"),
        ("home/old/skills/legacy", "legacy"),
        ("home/disabled/skills/no", "claude-disabled"),
        (
            "home/profiles/second/plugins/cache/market/codex/1/skills/first",
            "keep",
        ),
        (
            "home/profiles/second/plugins/cache/market/codex/1/skills/second",
            "muted",
        ),
        (
            "home/profiles/second/plugins/cache/market/off/1/skills/one",
            "disabled",
        ),
        (
            "home/profiles/second/plugins/cache/M/Extra/1/skills/one",
            "external",
        ),
        ("home/profiles/second/plugins/cache/flat/skills/one", "flat"),
        (
            "home/profiles/second/plugins/cache/market/deep/a/b/skills/one",
            "deep",
        ),
        (
            "home/profiles/second/plugins/cache/.hidden/skills/one",
            "hidden",
        ),
        ("state/toolkit/cache/orca-cli", "orca-cli"),
        ("state/toolkit/cache/unknown", "unknown"),
        (
            "state/toolkit/cache/mattpocock-skills/engineering/ask-matt",
            "ask-matt",
        ),
        (
            "state/toolkit/cache/mattpocock-skills/engineering/undeclared",
            "undeclared",
        ),
        (
            "state/toolkit/cache/humanize-korean/skills/humanize",
            "humanize",
        ),
    ] {
        write(
            base,
            &format!("{path}/SKILL.md"),
            format!("---\nname: {name}\n---\n"),
        );
    }
    for item in ["orca-cli", "unknown", "mattpocock-skills"] {
        write(
            base,
            &format!("state/toolkit/cache/{item}/UPSTREAM.json"),
            b"{}",
        );
    }
    let (project, old, off, repo, other) = (
        base.join("repo/plugin"),
        base.join("home/old"),
        base.join("home/disabled"),
        base.join("repo"),
        base.join("other"),
    );
    let installs = format!(
        r#"{{"plugins":{{"z-last@m":[{{"scope":"user","installPath":{old}}}],
        "claude@m":[{{"scope":"user","installPath":{old}}},{{"scope":"project","installPath":{p},"projectPath":{r}}},
        {{"scope":"local","installPath":{off},"projectPath":{other}}}],
        "disabled@m":[{{"scope":"user","installPath":{off}}}],
        "ambiguous@m":[{{"scope":"user","installPath":{old}}},{{"scope":"user","installPath":{off}}}],
        "remote@m":[{{"scope":"project","installPath":{old},"projectPath":{other}}}],
        "broken@m":[{{"scope":"user","installPath":42}}]}}}}"#,
        old = json!(old),
        p = json!(project),
        off = json!(off),
        r = json!(repo),
        other = json!(other),
    );
    for profile in ["first", "bad-claude"] {
        write(
            base,
            &format!("home/profiles/{profile}/plugins/installed_plugins.json"),
            &installs,
        );
    }
    write(
        base,
        "profiles/relative/plugins/installed_plugins.json",
        &installs,
    );
    write(
        base,
        "home/profiles/first/settings.json",
        r#"{"enabledPlugins":{"claude@m":false,"z-last@m":false,"ambiguous@m":true,"remote@m":true}}"#,
    );
    write(
        base,
        "repo/.claude/settings.json",
        r#"{"enabledPlugins":{"claude@m":true,"disabled@m":true}}"#,
    );
    write(
        base,
        "repo/.claude/settings.local.json",
        r#"{"enabledPlugins":{"disabled@m":false,"claude@m":"ignored"}}"#,
    );
    write(base, "home/profiles/bad-claude/settings.json", "{");
    write(
        base,
        "repo/plugin/.claude-plugin/plugin.json",
        r#"{"skills":["extra","extra","../other","missing"]}"#,
    );
    write(
        base,
        "home/profiles/second/plugins/cache/market/codex/1/.claude-plugin/plugin.json",
        r#"{"name":"codex"}"#,
    );
    write(
        base,
        "home/profiles/second/plugins/cache/market/off/1/.codex-plugin/plugin.json",
        r#"{"name":"off"}"#,
    );
    write(
        base,
        "home/profiles/second/config.toml",
        r#"
[plugins]
"codex@market" = { enabled = true }
"off@market" = { enabled = false }
"Extra@M" = { enabled = true }
[skills]
config = [
    { name = " project ", enabled = false },
    { path = "~/../repo/.agents/skills/shadow/SKILL.md", enabled = true },
    { name = "codex:keep", enabled = false },
    { path = "plugins/cache/market/codex/1/skills/first/SKILL.md", enabled = true },
    { name = "codex:muted", enabled = false },
    { name = "shared", path = "no", enabled = false },
]
"#,
    );
    write(base, "home/profiles/bad-codex/config.toml", "[plugins");
    fs::create_dir_all(base.join("home/profiles/non-file/config.toml")).unwrap();
    write(
        base,
        "home/profiles/bad-manifest/plugins/installed_plugins.json",
        "[{}]",
    );
}

fn describe(roots: &[SkillRoot]) -> Value {
    Value::Array(
        roots
            .iter()
            .map(|root| {
                let switches: Vec<_> = root
                    .switches
                    .iter()
                    .map(|(selector, enabled)| match selector {
                        SkillSelector::Name(name) => json!(["name", name, enabled]),
                        SkillSelector::Path(path) => json!(["path", path, enabled]),
                    })
                    .collect();
                json!({"path": root.path, "origin": root.origin, "label": root.label,
            "plugin": root.plugin, "only": root.only, "switches": switches})
            })
            .collect(),
    )
}

fn selection(
    roots: &[SkillRoot],
    repo: &Path,
    settings: &SourceTable,
) -> (Vec<String>, Vec<String>) {
    let selected = select(
        "docs",
        "plan",
        "low",
        &["README.md"],
        roots,
        Some(settings),
        Some(repo),
    );
    (
        selected.skills.into_iter().map(|item| item.id).collect(),
        selected
            .unavailable
            .into_iter()
            .map(|item| item.skill)
            .collect(),
    )
}

#[test]
fn native_roots_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let base = canonical_folder(tmp.path()).unwrap();
    fixture(&base);
    let repo = base.join("repo");
    let home = base.join("home");
    let state = base.join("state");
    let kit = kit_roots(&state, &[], None);
    let pinned = kit_roots(&state, &["ORCA-CLI"], None);
    assert_eq!(kit.len(), 3);
    assert_eq!(pinned.len(), 2);
    assert_eq!(kit[0].only, ["orca-cli"]);
    assert_eq!(kit[1].only.first().unwrap(), "ask-matt");
    assert_eq!(kit[2].only.last().unwrap(), "writing-for-agents");
    let nil = SourceTable::new();
    let config = SourceConfig::parse(RULES.into(), None, None).unwrap();
    let settings = config.section("skills", &nil).unwrap();

    let mut cases = Vec::new();
    for (name, engine, c, x, cache, kit_mode) in [
        ("defaults", None, "", "", false, "none"),
        ("unscoped", None, "first", "second", false, "folder"),
        ("cache", None, "first", "second", true, "all"),
        ("claude", Some("claude"), "first", "second", true, "all"),
        ("codex", Some("codex"), "first", "second", true, "all"),
        (
            "malformed claude",
            Some("claude"),
            "bad-claude",
            "second",
            false,
            "pins",
        ),
        (
            "malformed codex",
            Some("codex"),
            "first",
            "bad-codex",
            true,
            "pins",
        ),
        (
            "invalid manifest",
            None,
            "bad-manifest",
            "second",
            false,
            "none",
        ),
        (
            "non-file codex",
            Some("codex"),
            "first",
            "non-file",
            false,
            "none",
        ),
        (
            "other engine",
            Some("gemini"),
            "first",
            "second",
            true,
            "none",
        ),
        (
            "relative unscoped",
            None,
            "relative",
            "relative",
            false,
            "none",
        ),
        (
            "relative managed",
            Some("claude"),
            "relative",
            "relative",
            false,
            "none",
        ),
    ] {
        let profile = |name: &str| match name {
            "" => Default::default(),
            "relative" => Path::new("profiles").join("relative"),
            _ => home.join("profiles").join(name),
        };
        let env = Env::new(&base)
            .unwrap()
            .with("CLAUDE_CONFIG_DIR", profile(c))
            .with("CODEX_HOME", profile(x));
        let kit_path = base.join("legacy-kit");
        let roots = default_roots(
            &repo,
            &home,
            &env,
            DefaultRootOptions {
                kit_cache: match kit_mode {
                    "folder" => Some(KitCache::Directory(&kit_path)),
                    "all" => Some(KitCache::Roots(&kit)),
                    "pins" => Some(KitCache::Roots(&pinned)),
                    _ => None,
                },
                codex_plugin_cache: cache,
                engine,
            },
        );
        let mut resolved = roots.clone();
        for root in &mut resolved {
            if root.path.is_relative() {
                root.path = base.join(&root.path);
            }
        }
        let found = installed(&resolved);
        let ids: Vec<_> = found.skills.iter().map(|item| item.id.as_str()).collect();
        let (selected, unavailable) = selection(&resolved, &repo, &settings);
        assert_eq!(
            &roots[..2]
                .iter()
                .map(|root| root.label.as_str())
                .collect::<Vec<_>>(),
            &[".claude/skills", ".agents/skills"]
        );
        match name {
            "cache" => {
                assert_eq!(
                    roots
                        .iter()
                        .filter(|root| root.origin == "plugin-cache")
                        .map(|root| root.plugin.as_str())
                        .collect::<Vec<_>>(),
                    ["flat", "Extra", "codex", "off"]
                );
                assert!(ids.contains(&"disabled:claude-disabled"));
            }
            "claude" => {
                let enabled: Vec<_> = roots
                    .iter()
                    .filter(|root| root.origin == "plugin")
                    .collect();
                assert_eq!(
                    enabled
                        .iter()
                        .map(|root| root.label.as_str())
                        .collect::<Vec<_>>(),
                    ["plugin/extra/addon", "plugin/extra"]
                );
                assert_eq!(selected, ["project", "orca-cli", "claude:addon"]);
                assert!(!ids.contains(&"disabled:claude-disabled"));
                assert!(!ids.contains(&"claude:nested"));
            }
            "codex" => {
                assert_eq!(selected, ["project", "orca-cli", "codex:keep"]);
                assert_eq!(found.skills[0].label, ".agents/skills/shadow/SKILL.md");
                assert_eq!(unavailable, ["claude:addon", "codex:muted", "off:disabled"]);
                assert!(!ids.contains(&"off:disabled"));
                assert!(roots.iter().all(|root| root.switches.len() == 5));
            }
            "defaults" | "malformed claude" | "malformed codex" | "invalid manifest"
            | "non-file codex" | "other engine" | "relative managed" => {
                assert!(
                    roots
                        .iter()
                        .all(|root| root.origin != "plugin" && root.switches.is_empty())
                );
            }
            "relative unscoped" => {
                assert!(roots[2].path.is_relative());
                assert_eq!(
                    roots[2].label,
                    Path::new("profiles")
                        .join("relative")
                        .join("skills")
                        .to_str()
                        .unwrap()
                );
                assert!(ids.contains(&"z-last:legacy"));
            }
            _ => (),
        }
        if kit_mode == "all" {
            assert!(ids.contains(&"ask-matt"));
            assert!(!ids.contains(&"undeclared") && !ids.contains(&"humanize"));
        }
        cases.push(json!({
            "name": name, "engine": engine, "cache": cache, "kit": kit_mode,
            "env": {"CLAUDE_CONFIG_DIR": profile(c), "CODEX_HOME": profile(x)},
            "actual": {"roots": describe(&roots), "ids": ids, "selection": [selected, unavailable]},
        }));
    }
    let custom = [KitCatalogEntry {
        name: "mattpocock-skills".into(),
        skills: vec![
            "engineering/z".into(),
            "other/x".into(),
            "engineering/ask-matt".into(),
        ],
    }];
    let custom_roots = kit_roots(&state, &[], Some(&custom));
    assert_eq!(custom_roots.len(), 2);
    assert_eq!(custom_roots[0].only, ["z", "ask-matt"]);
    assert_eq!(custom_roots[1].only, ["x"]);

    let Some(python) = std::env::var_os("OAH_SKILL_ROOTS_PYTHON") else {
        return;
    };
    let request = json!({"base": base, "rules": RULES, "cases": cases});
    let mut child = Command::new(python)
        .args([
            "-I",
            "-S",
            "-B",
            "-c",
            include_str!("skill_roots_oracle.py"),
        ])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("OAH_HOME", base.join("not-used"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "12 pinned root replays passed"
    );
}
