use oah_core::config::{SourceTable, SourceValue, Value};
use oah_core::skills::selection::{file_kinds, matches, parse_rule};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use oah_core::config::SourceConfig;
use oah_core::skills::inventory::{SkillRoot, SkillSelector};
use oah_core::skills::selection::{Selection, select};
use serde_json::{Value as Json, json};

fn raw<const N: usize>(fields: [(&str, SourceValue); N]) -> SourceValue {
    let mut table = SourceTable::new();
    for (key, value) in fields {
        table.insert(key, value);
    }
    table.into()
}

fn string(text: &str) -> SourceValue {
    Value::from(text).into()
}

fn list(items: &[&str]) -> SourceValue {
    Value::Array(items.iter().copied().map(Value::from).collect()).into()
}

fn tuple(items: &[&str]) -> SourceValue {
    SourceValue::Tuple(items.iter().copied().map(Value::from).collect())
}

#[test]
fn file_kinds_keep_python_suffix_and_folder_rules() {
    let table = [
        (".py", "python"),
        (".pyi", "python"),
        (".tsx", "react"),
        (".md", "markdown"),
    ];
    assert_eq!(
        file_kinds(
            &[
                "a.py",
                r"b\c.TSX",
                "d.md",
                "src",
                "repo",
                "x.unknown",
                "a.pyi"
            ],
            &table,
        ),
        (vec!["markdown", "python", "react"], vec!["src", "repo"])
    );

    let scope = [
        r"C:\src\Report.PY\.",
        "/p/.env",
        "second\\folder\\",
        "/p/..env",
        "dir.name/./",
        "/p/archive.TAR.gz",
        "/p/never.unknown",
        "quarter.",
        ".config.yml",
        "",
        "A/.//",
        "/",
        "\\",
        "repo/",
        ".",
        "/p/..",
        "second\\folder\\",
        "file.ΟΣ",
        "primary.Z",
        "empty.es",
    ];
    let table = [
        (".py", "earlier"),
        (".PY", "Python"),
        (".env", "double-dot"),
        (".tar.gz", "compound"),
        (".GZ", "gzip"),
        (".", "trailing-dot"),
        (".yml", "config"),
        (".ος", "sigma"),
        (".z", "Keep Case"),
        (".es", ""),
    ];
    assert_eq!(
        file_kinds(&scope, &table),
        (
            vec![
                "",
                "Keep Case",
                "Python",
                "config",
                "double-dot",
                "gzip",
                "sigma"
            ],
            vec![
                "/p/.env",
                "second\\folder\\",
                "quarter.",
                "",
                "A/.//",
                "/",
                "\\",
                "repo/",
                ".",
                "/p/..",
                "second\\folder\\",
            ],
        )
    );
    assert_eq!(file_kinds(&[], &table), (vec![], vec![]));
    assert_eq!(file_kinds(&["x.py", "src"], &[]), (vec![], vec!["src"]));
}

#[test]
fn parsing_preserves_names_and_normalizes_only_predicates_and_reason() {
    let single = parse_rule(&raw([("skill", string("Helper:Mixed Case"))])).unwrap();
    assert_eq!(single.skills, ["Helper:Mixed Case"]);
    assert!(single.kinds.is_empty());
    assert!(single.stages.is_empty());
    assert!(single.risks.is_empty());
    assert!(single.file_kinds.is_empty());
    assert_eq!(single.reason, "selected by a rule");

    let names = ["Fallback", "plugin:Primary", "Fallback", " "];
    for skill in [list(&names), tuple(&names)] {
        let parsed = parse_rule(&raw([
            ("skill", skill),
            ("kinds", tuple(&["DOCS", "İ", "ΟΣ", " DOCS ", ""])),
            ("stages", list(&["INITIAL", "Review", "INITIAL"])),
            ("risks", tuple(&[])),
            ("file_kinds", list(&["WeB", "React"])),
            (
                "reason",
                string("\u{1c}\u{3000}Mixed\n  reason\u{1f}\u{a0}"),
            ),
        ]))
        .unwrap();
        assert_eq!(parsed.skills, names);
        assert_eq!(parsed.kinds, ["docs", "i\u{307}", "ος", " docs ", ""]);
        assert_eq!(parsed.stages, ["initial", "review", "initial"]);
        assert!(parsed.risks.is_empty());
        assert_eq!(parsed.file_kinds, ["web", "react"]);
        assert_eq!(parsed.reason, "Mixed\n  reason");
    }
    for reason in ["", "\u{1c}\u{3000}\u{1f}"] {
        let parsed =
            parse_rule(&raw([("skill", string(" ")), ("reason", string(reason))])).unwrap();
        assert_eq!(parsed.skills, [" "]);
        assert_eq!(parsed.reason, "selected by a rule");
    }
}

#[test]
fn malformed_rules_are_rejected() {
    for input in [
        SourceValue::None,
        string("tdd"),
        list(&["tdd"]),
        tuple(&["tdd"]),
        raw([]),
    ] {
        assert_eq!(parse_rule(&input), None, "{input:?}");
    }
    for skill in [
        SourceValue::None,
        Value::from(3_i64).into(),
        string(""),
        list(&[]),
        tuple(&[]),
        list(&["ok", ""]),
        Value::Array(vec![Value::from("ok"), Value::from(3_i64)]).into(),
        SourceValue::Tuple(vec![Value::from("ok"), Value::from(true)]),
    ] {
        let input = raw([("skill", skill)]);
        assert_eq!(parse_rule(&input), None, "{input:?}");
    }
    for field in ["kinds", "stages", "risks", "file_kinds"] {
        for value in [
            string("docs"),
            SourceValue::None,
            raw([]),
            Value::Array(vec![Value::from("ok"), Value::from(true)]).into(),
            SourceValue::Tuple(vec![Value::from(3_i64)]),
        ] {
            let input = raw([("skill", string("ok")), (field, value)]);
            assert_eq!(parse_rule(&input), None, "{input:?}");
        }
    }
    for (field, value) in [
        ("reason", SourceValue::None),
        ("reason", list(&["text"])),
        ("reason", Value::from(3_i64).into()),
        ("Kinds", list(&[])),
        ("unknown", string("ignored?")),
    ] {
        let input = raw([("skill", string("ok")), (field, value)]);
        assert_eq!(parse_rule(&input), None, "{input:?}");
    }
}

#[test]
fn matching_compares_actual_labels_verbatim_and_orders_criteria() {
    let rule = parse_rule(&raw([
        ("file_kinds", list(&["WEB", "react", "WEB", "config"])),
        ("risks", list(&["HIGH"])),
        ("stages", tuple(&["INITIAL"])),
        ("kinds", list(&["DOCS"])),
        ("reason", string("prefer the relevant skill")),
        ("skill", string("helper")),
    ]))
    .unwrap();
    let kinds = ["web", "REACT", "react", "web", "other"];
    assert_eq!(
        matches(&rule, "docs", "initial", "high", &kinds).as_deref(),
        Some("kind docs, stage initial, risk high, file kinds react, web")
    );
    assert_eq!(
        matches(&rule, "docs", "initial", "high", &["web"]).as_deref(),
        Some("kind docs, stage initial, risk high, file kinds web")
    );
    for (kind, stage, risk, kinds) in [
        ("DOCS", "initial", "high", kinds.as_slice()),
        ("docs", "review", "high", kinds.as_slice()),
        ("docs", "initial", "low", kinds.as_slice()),
        ("docs", "initial", "high", ["REACT", "other"].as_slice()),
        ("docs", "initial", "high", [].as_slice()),
    ] {
        assert_eq!(matches(&rule, kind, stage, risk, kinds), None);
    }

    let any = parse_rule(&raw([("skill", string("helper")), ("kinds", list(&[]))])).unwrap();
    assert_eq!(matches(&any, "", "", "", &[]).as_deref(), Some("always"));

    let empty = parse_rule(&raw([("skill", string("helper")), ("kinds", list(&[""]))])).unwrap();
    assert_eq!(matches(&empty, "", "", "", &[]).as_deref(), Some("kind "));
    assert_eq!(matches(&empty, "docs", "", "", &[]), None);
}

fn write_skill(root: &SkillRoot, folder: &str, text: impl AsRef<[u8]>) {
    let dir = root.path.join(folder);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), text).unwrap();
}

fn skill_root(base: &Path, folder: &str, origin: &str, plugin: &str) -> SkillRoot {
    SkillRoot {
        path: base.join(folder),
        origin: origin.into(),
        label: folder.into(),
        plugin: plugin.into(),
        ..SkillRoot::default()
    }
}

const OVERRIDES: &str = r#"
[skills]
mode = "attach"
attach_max_bytes = 64
exclude = ["금지", "KiT:omit"]
rules = [
  {skill = ["missing alias", "STRASSE"], kinds = ["FIX"], stages = ["CORRECTION"], risks = ["HIGH"], file_kinds = ["web", "custom"], reason = "  first  "},
  {skill = "addon:도구", reason = "qualified name"},
  {skill = ["Blocked", "도구"], reason = "try another alias"},
  {skill = "Blocked", reason = "first disabled match stops lookup"},
  {skill = "Addon:Invisible"},
  {skill = "금지"},
  {skill = ["omit", "도구"]},
  {skill = "Ghost"},
  {skill = "Ghost", reason = "later reason discarded"},
  {skill = "ghost"},
  {skill = "bad", risk = ["high"]},
  {skill = "long", reason = "long content"},
]
extra_rules = [
  {skill = "STRASSE", kinds = ["fix"], stages = ["correction"], risks = ["high"], file_kinds = ["custom"], reason = "first"},
  {skill = "Straße", reason = "extra reason"},
  {skill = "ΟΣ", reason = "Greek casefold"},
  {skill = [""]},
]
[skills.file_kinds]
".X" = "overridden"
".x" = "custom"
".ES" = ""
"#;

struct Case<'a> {
    name: &'a str,
    kind: &'a str,
    stage: &'a str,
    risk: &'a str,
    scope: &'a [&'a str],
    toml: Option<&'a str>,
    repo: Option<&'a Path>,
}

fn replay_case(roots: &[SkillRoot], case: &Case<'_>, reports: &mut Vec<Json>) -> Selection {
    let settings = case.toml.map(|toml| {
        let config = SourceConfig::parse(toml.as_bytes().to_vec(), None, None).unwrap();
        SourceTable::from(
            config
                .file()
                .values()
                .get("skills")
                .unwrap()
                .as_table()
                .unwrap()
                .clone(),
        )
    });
    let selected = select(
        case.kind,
        case.stage,
        case.risk,
        case.scope,
        roots,
        settings.as_ref(),
        case.repo,
    );
    reports.push(json!({
        "name": case.name, "kind": case.kind, "stage": case.stage, "risk": case.risk,
        "scope": case.scope, "settings_toml": case.toml, "repo_root": case.repo,
        "full": selected, "record": selected.to_record(),
    }));
    selected
}

fn compare_reports(roots: &[SkillRoot], cases: &[Json]) {
    let Some(python) = std::env::var_os("OAH_SKILL_SELECTION_PYTHON") else {
        return;
    };
    let mut child = Command::new(python)
        .args(["-I", "-B", "-c", include_str!("skill_selection/replay.py")])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let roots: Vec<_> = roots.iter().map(|root| json!({
        "path": root.path, "origin": root.origin, "label": root.label, "plugin": root.plugin,
        "only": root.only,
        "switches": root.switches.iter().map(|(selector, on)| match selector {
            SkillSelector::Name(name) => json!([name, on]),
            SkillSelector::Path(path) => json!([path, on]),
        }).collect::<Vec<_>>()
    })).collect();
    serde_json::to_writer(
        child.stdin.take().unwrap(),
        &json!({"roots": roots, "cases": cases}),
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "pinned replay failed: {}",
        output.status
    );
    let pinned: Vec<Json> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(pinned.len(), cases.len());
    for (native, oracle) in cases.iter().zip(pinned) {
        assert_eq!(native["name"], oracle["name"]);
        assert_eq!(
            native["full"], oracle["full"],
            "{} full result",
            native["name"]
        );
        assert_eq!(
            native["record"], oracle["record"],
            "{} compact record",
            native["name"]
        );
    }
    println!("pinned selection reports matched ({})", cases.len());
}

fn ids(selected: &Selection) -> Vec<&str> {
    selected
        .skills
        .iter()
        .map(|skill| skill.id.as_str())
        .collect()
}

#[test]
fn explicit_selection_replay() {
    let sandbox = tempfile::tempdir().unwrap();
    let base = sandbox.path();
    let project = skill_root(base, "project", "project", "");
    let visitor = skill_root(base, "visitor", "user", "");
    let mut plugin = skill_root(base, "plugin", "plugin", "Addon");
    let cache = skill_root(base, "cache", "plugin-cache", "addon");
    let toolkit = skill_root(base, "kit", "kit", "Kit");
    for name in [
        "test-driven-development",
        "diagnosing-bugs",
        "receiving-code-review",
        "requesting-code-review",
        "verification-before-completion",
        "writing-plans",
        "unlazy",
        "react-best-practices",
        "frontend",
        "visual-qa",
    ] {
        write_skill(&project, name, b"Synthetic selection fixture.\n");
    }
    let helper = "---\nname: 도구\ndescription: fixture\n---\n가나다\n";
    write_skill(&project, "first", "---\nname: Straße\n---\n");
    write_skill(&visitor, "copy", "---\nname: STRASSE\n---\n");
    write_skill(
        &visitor,
        "blocked-first",
        "---\nname: Blocked\ndisable-model-invocation: TRUE\n---\n",
    );
    write_skill(&visitor, "greek", "---\nname: ος\n---\n");
    write_skill(&plugin, "blocked-second", "---\nname: Blocked\n---\n");
    write_skill(&plugin, "current", format!("\u{feff}{helper}"));
    write_skill(&plugin, "excluded", "---\nname: 금지\n---\n");
    write_skill(&plugin, "long", "긴".repeat(100));
    write_skill(&plugin, "switch", "---\nname: Invisible\n---\n");
    plugin
        .switches
        .push((SkillSelector::Name("Addon:Invisible".into()), false));
    write_skill(&cache, "same", format!("\u{feff}{helper}"));
    write_skill(&cache, "old", "---\nname: 도구\n---\nOld.\n");
    write_skill(&cache, "unreadable", [0xff]);
    write_skill(&toolkit, "omit", "An excluded alternate.\n");
    let roots = [cache, visitor, plugin, toolkit, project];
    let mut reports = Vec::new();

    let cases = [
        (
            "initial risky",
            "IMPLEMENTATION",
            "INITIAL",
            "HIGH",
            &["ui\\View.TSX", "a.HTML"][..],
            &[
                "test-driven-development",
                "verification-before-completion",
                "writing-plans",
                "unlazy",
                "react-best-practices",
                "frontend",
                "visual-qa",
            ][..],
        ),
        (
            "empty correction",
            "FIX",
            "CORRECTION",
            "CRITICAL",
            &[][..],
            &[
                "test-driven-development",
                "diagnosing-bugs",
                "receiving-code-review",
                "verification-before-completion",
                "unlazy",
            ][..],
        ),
        (
            "double review reason",
            "ADVERSARIAL-REVIEW",
            "REVIEW",
            "NORMAL",
            &["a.js"][..],
            &["requesting-code-review"][..],
        ),
        (
            "broad audit",
            "BROAD-AUDIT",
            "PLAN",
            "NORMAL",
            &["repo", "src"][..],
            &["unlazy"][..],
        ),
        (
            "none",
            "DOCS",
            "PLAN",
            "LOW",
            &["readme.Md", "src"][..],
            &[][..],
        ),
        (
            "all suffixes",
            "DOCS",
            "PLAN",
            "NORMAL",
            &[
                "f.PY", "f.pyi", "f.js", "f.mjs", "f.cjs", "f.ts", "f.mts", "f.cts", "f.tsx",
                "f.jsx", "f.md", "f.mdx", "f.sql", "f.sh", "f.bash", "f.zsh", "f.ps1", "f.psm1",
                "f.toml", "f.json", "f.yml", "f.yaml", "f.go", "f.rs", "f.java", "f.kt", "f.swift",
                "f.c", "f.h", "f.cpp", "f.cc", "f.hpp", "f.cs", "f.rb", "f.php", "f.html", "f.css",
                "f.scss", "f.vue", "f.svelte",
            ][..],
            &["react-best-practices"][..],
        ),
    ];
    for (name, kind, stage, risk, scope, expected) in cases {
        let result = replay_case(
            &roots,
            &Case {
                name,
                kind,
                stage,
                risk,
                scope,
                toml: None,
                repo: None,
            },
            &mut reports,
        );
        assert_eq!(ids(&result), expected, "{name}");
        match name {
            "empty correction" => {
                assert_eq!(result.scope_count, 0);
                assert!(result.warnings[0].starts_with("OAH_SCOPE_EMPTY:"));
                assert_eq!(result.skills[1].reasons.len(), 2);
            }
            "double review reason" => assert_eq!(result.skills[0].reasons.len(), 2),
            "broad audit" => assert!(result.notes[0].starts_with("2 Scope entries are folders;")),
            "none" => {
                assert!(result.notes[0].starts_with("1 Scope entry is a folder;"));
                assert!(
                    result
                        .warnings
                        .last()
                        .unwrap()
                        .starts_with("OAH_SKILLS_NONE_SELECTED:")
                );
            }
            _ => (),
        }
    }

    let result = replay_case(
        &roots,
        &Case {
            name: "rule overrides",
            kind: "Fix",
            stage: "Correction",
            risk: "High",
            scope: &["a.X", "b.es", "c.tsx", "missing-folder"],
            toml: Some(OVERRIDES),
            repo: None,
        },
        &mut reports,
    );
    assert_eq!(ids(&result), ["Straße", "Addon:도구", "Addon:long", "ος"]);
    assert_eq!(result.file_kinds, ["", "custom"]);
    assert_eq!(
        result.skills[0].reasons,
        [
            "first (kind fix, stage correction, risk high, file kinds custom)",
            "extra reason (always)",
        ]
    );
    assert_eq!(result.skills[1].text.as_deref(), Some(helper));
    assert!(result.skills[2].text.is_none());
    assert_eq!(
        result
            .unavailable
            .iter()
            .map(|item| item.skill.as_str())
            .collect::<Vec<_>>(),
        [
            "Blocked",
            "Addon:Invisible",
            "Addon:금지",
            "Kit:omit",
            "Ghost",
            "ghost"
        ]
    );
    assert!(result.unavailable[2].reason.starts_with("excluded"));
    assert_eq!(result.warnings.len(), 3);
    assert!(result.warnings[0].starts_with("OAH_SKILL_UNREADABLE:"));
    assert!(result.warnings[1].starts_with("OAH_SKILLS_RULE_INVALID: [skills] rules[10]"));
    assert!(result.warnings[2].starts_with("OAH_SKILLS_RULE_INVALID: [skills] extra_rules[3]"));
    assert_eq!(result.notes.len(), 4);
    assert!(result.notes[1].contains("`visitor/copy/SKILL.md`"));
    assert!(result.notes[2].contains("`cache/old/SKILL.md` (plugin-cache (not proof of enabled)"));
    assert!(!result.notes[2].contains("cache/same"));
    assert!(result.notes[3].contains("300 bytes, limit 64"));

    for (name, mode, cap, attached) in [
        ("exact bytes", "attach", helper.len() as i64, true),
        ("one byte short", "attach", helper.len() as i64 - 1, false),
        ("negative cap", "attach", -1, false),
        ("invalid mode", "ATTACH", 10_000, false),
    ] {
        let toml = format!(
            "[skills]\nmode = {mode:?}\nattach_max_bytes = {cap}\nrules = []\nextra_rules = [{{skill = \"도구\"}}]\n"
        );
        let result = replay_case(
            &roots,
            &Case {
                name,
                kind: "docs",
                stage: "plan",
                risk: "low",
                scope: &[],
                toml: Some(&toml),
                repo: None,
            },
            &mut reports,
        );
        assert_eq!(ids(&result), ["Addon:도구"]);
        assert_eq!(result.skills[0].text.is_some(), attached, "{name}");
        assert_eq!(
            result.mode,
            if mode == "attach" {
                "attach"
            } else {
                "reference"
            }
        );
    }
    compare_reports(&roots, &reports);
}

#[test]
fn folder_selection_limits_replay() {
    let sandbox = tempfile::tempdir().unwrap();
    let base = sandbox.path();
    let repo = base.join("repo");
    for path in [
        "bound/a-first",
        "bound/a-first/a-tsx",
        "bound/a-first/z-unknown",
        "bound/z-later",
        "visible/.hidden",
        "visible/node_modules",
        "visible/__pycache__",
    ] {
        fs::create_dir_all(repo.join(path)).unwrap();
    }
    fs::write(repo.join("bound/z-later/late.rs"), b"").unwrap();
    fs::write(repo.join("bound/a-first/a-tsx/Early.TSX"), b"").unwrap();
    for index in 0..9_999 {
        fs::File::create(repo.join(format!("bound/a-first/z-unknown/{index:04}.unknown")))
            .unwrap();
    }
    for path in [
        "visible/one.x",
        "visible/empty.es",
        "visible/.dotted.X",
        "visible/.hidden/a.go",
        "visible/node_modules/a.go",
        "visible/__pycache__/a.go",
        "root.HTML",
    ] {
        fs::write(repo.join(path), b"").unwrap();
    }
    #[cfg(unix)]
    {
        fs::create_dir(base.join("linked")).unwrap();
        fs::write(base.join("linked/file.java"), b"").unwrap();
        std::os::unix::fs::symlink(base.join("linked"), repo.join("visible/linked")).unwrap();
        fs::write(repo.join("visible/not-markdown.md\\"), b"").unwrap();
    }
    let mut reports = Vec::new();
    let empty = replay_case(
        &[],
        &Case {
            name: "no inventory and empty scope",
            kind: "Fix",
            stage: "Correction",
            risk: "High",
            scope: &[],
            toml: None,
            repo: None,
        },
        &mut reports,
    );
    assert!(empty.skills.is_empty());
    assert_eq!(empty.unavailable[0].skill, "test-driven-development");
    assert_eq!(empty.unavailable[1].skill, "systematic-debugging");
    assert_eq!(empty.warnings.len(), 2);
    let cases = [
        (
            "exact walk limit",
            &["bound\\a-first"][..],
            &["react"][..],
            false,
        ),
        (
            "directory order and limit",
            &["bound"][..],
            &["react"][..],
            true,
        ),
        (
            "shared limit across folders",
            &["bound/a-first", "bound/z-later"][..],
            &["react"][..],
            true,
        ),
        (
            "repo alias and excluded directories",
            &["repo/"][..],
            &["react", "web"][..],
            true,
        ),
        (
            "missing and repeated scope",
            &["missing", "visible", "visible"][..],
            &[][..],
            false,
        ),
    ];
    for (name, scope, expected, truncated) in cases {
        let result = replay_case(
            &[],
            &Case {
                name,
                kind: "quick",
                stage: "PLAN",
                risk: "LOW",
                scope,
                repo: Some(&repo),
                toml: None,
            },
            &mut reports,
        );
        assert_eq!(result.file_kinds, expected, "{name}");
        assert_eq!(result.notes.len(), usize::from(truncated), "{name}");
        assert_eq!(result.scope_count, scope.len());
    }
    let result = replay_case(
        &[],
        &Case {
            name: "empty kind ignored during a walk",
            kind: "fix",
            stage: "correction",
            risk: "high",
            scope: &["visible"],
            toml: Some(OVERRIDES),
            repo: Some(&repo),
        },
        &mut reports,
    );
    assert_eq!(result.file_kinds, ["custom"]);
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};

        if let Some(Component::Prefix(prefix)) = repo.components().next()
            && let Prefix::Disk(drive) = prefix.kind()
        {
            let folder = format!("{}:/visible", char::from(drive));
            let result = replay_case(
                &[],
                &Case {
                    name: "same drive scope folder",
                    kind: "fix",
                    stage: "correction",
                    risk: "high",
                    scope: &[&folder],
                    toml: Some(OVERRIDES),
                    repo: Some(&repo),
                },
                &mut reports,
            );
            assert_eq!(result.file_kinds, ["custom"]);
        }
    }
    #[cfg(unix)]
    {
        let result = replay_case(
            &[],
            &Case {
                name: "explicit symlink start",
                kind: "quick",
                stage: "plan",
                risk: "low",
                scope: &["visible/linked"],
                toml: None,
                repo: Some(&repo),
            },
            &mut reports,
        );
        assert_eq!(result.file_kinds, ["java"]);
    }
    compare_reports(&[], &reports);
}
