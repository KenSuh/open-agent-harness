use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::NaiveDate;
use oah_core::Coded;
use oah_core::fsx::links::{NativeLinker, SystemLinker};
use oah_core::init::{AgentFile, FilePlanOptions, plan_files};
use serde_json::{Value, json};

fn case(files: Value) -> Value {
    json!({
        "op": "plan_files", "wiki_dir": "docs/wiki", "date": "2024-02-29",
        "config": "[wiki]\ndir = 'docs/wiki'\n", "force": false, "graph": true,
        "unlazy": false, "repeat": false, "files": files, "aliases": [], "directories": [],
        "agents": [
            [".claude/agents/oah-low.md", "# Generated low\n"],
            [".claude/agents/oah-medium.md", "# Generated medium\n"],
            [".claude/agents/oah-high.md", "# Generated high\n"],
            [".claude/agents/oah-max.md", "# Generated max\n"],
        ]
    })
}

fn edited() -> Value {
    case(json!({
        ".oah/config.toml": "# User config\r\n",
        ".oah/templates/README.md": "My instructions\n",
        "docs/wiki/index.md": "# User index\r\n\r\n```\r\nNotes:\r\n```\r\nNotes:  \r\n- [[mine]]\r\n  + [[also-mine]]\r\n\r\nTail",
        "docs/wiki/log.md": "my unstructured log\n",
        "docs/wiki/.obsidian/app.json": "{}",
        ".claude/agents/oah-low.md": "custom agent\n",
        ".claude/agents/oah-high.md": "# Generated high\n",
        ".graphifyignore": "own graph exclusions\n",
        ".gitignore": "# own rules\r\n.env \r\n!important.key",
    }))
}

pub(super) fn cases() -> Vec<Value> {
    let fresh = case(json!({}));
    let mut repeat = fresh.clone();
    repeat["repeat"] = json!(true);
    repeat["unlazy"] = json!(true);
    let mut disabled = fresh.clone();
    disabled["graph"] = json!(false);
    disabled["agents"] = json!([]);
    disabled["wiki_dir"] = json!("custom\\작업 wiki//./notes/");
    disabled["date"] = json!("0009-01-02");
    let edited = edited();
    let mut forced = edited.clone();
    forced["force"] = json!(true);
    let mut with_guide = forced.clone();
    with_guide["files"]["docs/wiki/wiki-guide.md"] = json!("My guide\n");
    with_guide["files"]["docs/wiki/log.md"] =
        json!("# Log\n\n<!-- OAH:LOG_INSERT_BELOW -->\n\n## 2025-02-06 Mine\n\nMy entry\n");
    let linked_guide =
        case(json!({"docs/wiki/index.md": "Notes:\n- [[wiki-guide#Tasks|Guide]]\n"}));
    let mut malformed = case(json!({
        "docs/wiki/index.md": [0xff, b'\n'],
        "docs/wiki/log.md": [0xfe],
        ".gitignore": [0xff],
    }));
    malformed["unlazy"] = json!(true);
    let splitlines = case(json!({
        "docs/wiki/index.md": "Start",
        ".gitignore": "# own rules\r.env\u{85}.env.*\u{2028}*.pem\u{1c}*.key\n",
    }));
    let mut aliases = case(json!({
        "wiki data/.obsidian/app.json": "{}",
        ".gitignore": "# existing\r\n",
    }));
    aliases["aliases"] = json!([
        ["wiki data", "docs/wiki"],
        ["settings", ".oah"],
        ["tools/unlazy [local] # copy", ".agents/skills/unlazy"]
    ]);
    aliases["unlazy"] = json!(true);
    aliases["repeat"] = json!(true);
    let mut unreadable = fresh.clone();
    unreadable["directories"] = json!([".oah/templates/PACKET.md"]);
    let mut blocked = fresh.clone();
    blocked["aliases"] = json!([["old graph rules", ".graphifyignore", "dangling"]]);
    let mut cases = vec![
        fresh,
        repeat,
        disabled,
        edited,
        forced,
        with_guide,
        linked_guide,
        malformed,
        splitlines,
        aliases,
        unreadable,
        blocked,
    ];
    for wiki_dir in [".", "notes\\COM²", "C:notes", "notes/trailing."] {
        let mut invalid = case(json!({}));
        invalid["wiki_dir"] = json!(wiki_dir);
        cases.push(invalid);
    }
    cases
}

fn bytes(value: &Value) -> Vec<u8> {
    match value.as_str() {
        Some(text) => text.as_bytes().to_vec(),
        None => serde_json::from_value(value.clone()).unwrap(),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Alias(PathBuf),
    Directory(SystemTime),
    File(Vec<u8>, SystemTime),
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Entry> {
    fn scan(path: &Path, root: &Path, entries: &mut BTreeMap<PathBuf, Entry>) {
        let info = fs::symlink_metadata(path).unwrap();
        let entry = if info.is_symlink() {
            Entry::Alias(fs::read_link(path).unwrap())
        } else if info.is_dir() {
            for child in fs::read_dir(path).unwrap() {
                scan(&child.unwrap().path(), root, entries);
            }
            Entry::Directory(info.modified().unwrap())
        } else {
            Entry::File(fs::read(path).unwrap(), info.modified().unwrap())
        };
        entries.insert(path.strip_prefix(root).unwrap().into(), entry);
    }
    let mut entries = BTreeMap::new();
    scan(root, root, &mut entries);
    entries
}

fn put(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

pub(super) fn run_case(case: &Value) -> Value {
    use oah_core::init::FileAction::{Create, Replace, Update};

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    for (path, data) in case["files"].as_object().unwrap() {
        put(&root.join(path), &bytes(data));
    }
    for path in case["directories"].as_array().unwrap() {
        fs::create_dir_all(root.join(path.as_str().unwrap())).unwrap();
    }
    for alias in case["aliases"].as_array().unwrap() {
        let source = root.join(alias[0].as_str().unwrap());
        let destination = root.join(alias[1].as_str().unwrap());
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        SystemLinker.link(&source, &destination, &source).unwrap();
        if alias[2].as_str() == Some("dangling") {
            fs::remove_dir(&source).unwrap();
        }
    }
    let agents = case["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| AgentFile {
            path: pair[0].as_str().unwrap().into(),
            bytes: bytes(&pair[1]),
        })
        .collect::<Vec<_>>();
    let plan = || {
        let before = snapshot(root);
        let result = plan_files(
            root,
            FilePlanOptions {
                config: case["config"].as_str().unwrap().as_bytes(),
                wiki_dir: case["wiki_dir"].as_str().unwrap(),
                agents: &agents,
                graph: case["graph"].as_bool().unwrap(),
                unlazy_copy: case["unlazy"].as_bool().unwrap(),
                force: case["force"].as_bool().unwrap(),
                today: NaiveDate::parse_from_str(case["date"].as_str().unwrap(), "%Y-%m-%d")
                    .unwrap(),
            },
        );
        assert_eq!(snapshot(root), before, "planning changed the fixture");
        result
    };
    let first = match plan() {
        Ok(changes) => changes,
        Err(error) => return json!({"error": [error.code(), error.exit_code(), error.to_string()]}),
    };
    if case["repeat"].as_bool().unwrap() {
        for change in &first {
            if matches!(change.action, Create | Replace | Update) {
                put(&root.join(&change.target), change.data.as_ref().unwrap());
            }
        }
        json!([first, plan().unwrap()])
    } else {
        json!([first])
    }
}

#[test]
fn init_file_plans_preserve_user_content_and_repeat_without_writes() {
    let edited = run_case(&edited());
    let changes = edited[0].as_array().unwrap();
    let entry = |path| changes.iter().find(|row| row["path"] == path).unwrap();
    let index = entry("docs/wiki/index.md");
    assert_eq!(index["action"], "update");
    assert!(
        String::from_utf8(bytes(&index["data"]))
            .unwrap()
            .contains("  + [[also-mine]]\r\n- [[wiki-guide|How this wiki works]]\r\n\r\nTail")
    );
    let log = entry("docs/wiki/log.md");
    assert_eq!(log["action"], "keep");
    assert!(log["data"].is_null());
    assert_eq!(bytes(&log["before"]), b"my unstructured log\n");
    assert_eq!(entry(".claude/agents/oah-low.md")["action"], "keep");

    let mut repeat = case(json!({}));
    repeat["repeat"] = json!(true);
    let result = run_case(&repeat);
    assert_eq!(result[0].as_array().unwrap().len(), 18);
    assert!(
        result[0]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["action"] == "create")
    );
    assert!(
        result[1]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["action"] == "unchanged")
    );
}
