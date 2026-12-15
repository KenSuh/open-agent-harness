use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use oah_core::skills::inventory::{
    InstalledSkill, SkillRoot, SkillSelector, installed, parse_frontmatter, plugin_fingerprints,
};
use serde_json::{Value, json};

const FRONTMATTER: &[&str] = &[
    "\u{feff}\u{feff} --- \r\n# first\r'name': 'c''est'\r\nplain: a\n  b\n\n  c\nfolded: >-\n  one\n\n  two\nliteral: |+\n  hi\n\n  there\n\nnested:\n  a: b\nname: \"a\\n\\t\\u\\\"\\\\\"\n\u{3000}...\nname: body",
    "---\nname: unclosed\n",
    "\n---\nname: misplaced\n---\n",
    "---\n\u{1c}name\u{1f}: ' \u{3000} '\n\u{3000}#ignored: x\nkey: \"one\n  two\"\n---\n",
];

fn skill(root: &Path, folder: &str, contents: impl AsRef<[u8]>) -> PathBuf {
    let dir = root.join(folder);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("SKILL.md");
    fs::write(&path, contents).unwrap();
    path
}

fn root(path: &Path, origin: &str, label: &str) -> SkillRoot {
    SkillRoot {
        path: path.into(),
        origin: origin.into(),
        label: label.into(),
        ..SkillRoot::default()
    }
}

fn fixture(base: &Path) -> Vec<SkillRoot> {
    let cache = base.join("cache");
    let mut cached = root(&cache, "plugin-cache", "CACHE");
    cached.plugin = "addon".into();
    skill(&cache, "old", "---\nname: Utility😀\n---\n");
    skill(&cache, "bad", [0xff]);

    let visitor = base.join("user");
    skill(&visitor, "a-main", "---\nname: STRASSE\n---\n");
    skill(&visitor, "z-other", "---\nname: ος\n---\n");

    let plugin = base.join("plug");
    let mut addon = root(&base.join(".").join("plug"), "plugin", "P/");
    addon.plugin = "Addon".into();
    let kept = skill(&plugin, "a-한😀", "---\nname: Utility😀\n---\n");
    #[cfg(unix)]
    {
        let folder = kept.parent().unwrap();
        fs::rename(folder, base.join("linked-copy")).unwrap();
        std::os::unix::fs::symlink("../linked-copy", folder).unwrap();
    }
    let later = skill(
        &plugin,
        "b-kept",
        "---\nname: \"Tabs\\tand DEL\u{7f}\"\n---\n",
    );
    skill(&plugin, "c-id", "---\nname: Off\n---\n");
    let invalid = skill(&plugin, "d-bad", [0xef, 0xbb, 0xbf, 0xff]);
    let denied = skill(&plugin, "e-path", "ordinary markdown\n");
    skill(&plugin, "f-failed-only", "ordinary markdown\n");
    addon.only = [
        "a-한😀",
        "b-kept",
        "c-id",
        "d-bad",
        "e-path",
        "F-FAILED-ONLY",
    ]
    .map(str::to_owned)
    .to_vec();
    let real = |path: PathBuf| oah_core::paths::canonical_folder(&path).unwrap();
    let name = |id: &str| SkillSelector::Name(id.into());
    let path = |value: PathBuf| SkillSelector::Path(real(value));
    let denied = real(denied);
    #[cfg(windows)]
    let denied = denied.with_file_name("skill.MD");
    addon.switches = vec![
        (name("Off"), true),
        (path(kept), false),
        (name("Addon:Utility😀"), true),
        (name("addon:utility😀"), false),
        (name("Addon:Tabs\tand DEL\u{7f}"), false),
        (path(later), true),
        (name("Addon:Off"), false),
        (path(invalid), false),
        (SkillSelector::Path(denied), false),
    ];

    let project = base.join("project");
    skill(&project, "a-bad", [0xc0, 0x80]);
    skill(&project, ".hidden", [0xfe]);
    fs::write(project.join("regular-child"), b"test").unwrap();
    fs::create_dir_all(project.join("folder-as-skill/SKILL.md")).unwrap();
    skill(
        &project,
        "b-main",
        "\u{feff}\u{feff}---\r\nname: Straße\r\ndescription: |\r\n  red\r\n\r\n  blue\r\n...\r\nbody\r\n",
    );
    skill(&project, "c-fallback", "---\nname: ''\n---\n");
    skill(&project, "D-blank", "---\nname: ' \u{3000} '\n---\n");
    skill(&project, "e-sigma", "---\nname: ΟΣ\n---\n");
    skill(&project, "f-composed", "---\nname: é\n---\n");
    skill(&project, "g-decomposed", "---\nname: e\u{301}\n---\n");
    skill(&project, "h-new-upper", "---\nname: \u{1c89}\n---\n");
    skill(&project, "i-new-lower", "---\nname: \u{1c8a}\n---\n");
    skill(&project, "y-at-limit", vec![b'#'; 1024 * 1024]);
    skill(&project, "Z-too-big", vec![b'#'; 1024 * 1024 + 1]);

    let second = base.join("project-next");
    skill(&second, "a-tie", "---\nname: strasse\n---\n");
    skill(&second, "b-tie", "---\nname: Straße\n---\n");
    let kit = base.join("kit");
    skill(&kit, "nice", "---\nname: STRASSE\n---\n");
    let other = base.join("unknown");
    skill(&other, "last", "---\nname: στράφη\n---\n");
    skill(&other, "copy", "---\nname: Straße\n---\n");
    vec![
        cached,
        root(&visitor, "user", "USER"),
        addon,
        root(&other, "unrecognized", "?"),
        root(&project, "project", "PROJECT"),
        root(&kit, "kit", "KIT"),
        root(&second, "project", "SECOND"),
        root(&base.join("missing"), "project", "MISSING"),
        root(&project.join("regular-child"), "project", "FILE"),
    ]
}

fn report_row(value: &InstalledSkill) -> Value {
    json!({
        "id": value.id, "name": value.name, "description": value.description, "path": value.path,
        "label": value.label, "origin": value.origin, "digest": value.digest, "text": value.text,
    })
}

#[test]
fn explicit_inventory_replay() {
    let base = tempfile::tempdir().unwrap();
    let roots = fixture(base.path());
    let found = installed(&roots);
    let ids: Vec<_> = found.skills.iter().map(|skill| skill.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "Straße",
            "c-fallback",
            "",
            "ΟΣ",
            "é",
            "e\u{301}",
            "\u{1c89}",
            "\u{1c8a}",
            "y-at-limit",
            "Addon:Utility😀",
            "Addon:Tabs\tand DEL\u{7f}",
            "στράφη",
        ]
    );
    assert_eq!(found.skills[0].description, "red\n\nblue");
    assert!(found.skills[0].text.starts_with("\u{feff}---\r\n"));
    assert_eq!(found.skills[8].text.len(), 1024 * 1024);
    assert_eq!(found.skills[9].label, "P//a-한😀/SKILL.md");
    assert_eq!(
        found
            .shadowed
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        ["Straße", "ΟΣ", "Addon:Utility😀"]
    );
    assert_eq!(
        found.shadowed[0]
            .1
            .iter()
            .map(|skill| skill.label.as_str())
            .collect::<Vec<_>>(),
        [
            "SECOND/a-tie/SKILL.md",
            "SECOND/b-tie/SKILL.md",
            "KIT/nice/SKILL.md",
            "USER/a-main/SKILL.md",
            "?/copy/SKILL.md",
        ]
    );
    assert_eq!(
        found.issues,
        [
            "OAH_SKILL_UNREADABLE: CACHE/bad/SKILL.md is not UTF-8; save it as UTF-8 to use it",
            "OAH_SKILL_UNREADABLE: P//d-bad/SKILL.md is not UTF-8; save it as UTF-8 to use it",
            "OAH_SKILL_UNREADABLE: PROJECT/a-bad/SKILL.md is not UTF-8; save it as UTF-8 to use it",
            "OAH_SKILL_UNREADABLE: PROJECT/Z-too-big/SKILL.md is larger than 1 MiB; it was skipped",
        ]
    );

    let fingerprints = plugin_fingerprints(found.skills.iter().chain(&found.shadowed[2].1));
    assert_eq!(fingerprints.len(), 2);
    assert_ne!(fingerprints[0], fingerprints[1]);
    assert!(fingerprints.iter().all(|value| value.len() == 64));
    let frontmatter: Vec<_> = FRONTMATTER
        .iter()
        .map(|text| parse_frontmatter(text))
        .collect();
    assert_eq!(
        frontmatter[0],
        [
            ("name".into(), "a\n\tu\"\\".into()),
            ("plain".into(), "a b c".into()),
            ("folded".into(), "one two".into()),
            ("literal".into(), "hi\n\nthere".into()),
            ("nested".into(), "".into()),
        ]
    );
    assert!(frontmatter[1].is_empty());
    assert!(frontmatter[2].is_empty());
    assert_eq!(
        frontmatter[3],
        [
            ("name".into(), " \u{3000} ".into()),
            ("key".into(), "one two".into())
        ]
    );

    if let Some(python) = std::env::var_os("OAH_SKILL_INVENTORY_PYTHON") {
        let request = json!({
            "frontmatter": FRONTMATTER,
            "roots": roots.iter().map(|root| json!({
                "path": root.path, "origin": root.origin, "label": root.label, "plugin": root.plugin,
                "only": root.only, "switches": root.switches.iter().map(|(selector, enabled)| match selector {
                    SkillSelector::Name(name) => json!(["name", name, enabled]),
                    SkillSelector::Path(path) => json!(["path", path, enabled]),
                }).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        });
        let native = json!({
            "frontmatter": frontmatter,
            "skills": found.skills.iter().map(report_row).collect::<Vec<_>>(),
            "shadowed": found.shadowed.iter().map(|(id, skills)|
                json!([id, skills.iter().map(report_row).collect::<Vec<_>>()])).collect::<Vec<_>>(),
            "issues": found.issues,
            "fingerprints": fingerprints,
        });
        compare_with_release(python, &request, &native);
    }

    let original = &found.skills[0];
    assert_eq!(
        fs::read(&original.path).unwrap(),
        [b"\xef\xbb\xbf".as_slice(), original.text.as_bytes()].concat()
    );
    fs::write(&original.path, b"---\nname: New copy\n---\n").unwrap();
    let reread = installed(&roots);
    assert_eq!(reread.skills[0].id, "New copy");
    assert_ne!(reread.skills[0].digest, original.digest);
}

fn compare_with_release(python: std::ffi::OsString, request: &Value, native: &Value) {
    let mut child = Command::new(python)
        .args(["-I", "-B", "-c", include_str!("skill_inventory/replay.py")])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(request).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "pinned replay failed: {}",
        output.status
    );
    let native = serde_json::to_vec(native).unwrap();
    if native != output.stdout {
        let at = native
            .iter()
            .zip(&output.stdout)
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| native.len().min(output.stdout.len()));
        let nearby = |bytes: &[u8]| {
            String::from_utf8_lossy(&bytes[at.saturating_sub(40)..bytes.len().min(at + 110)])
                .into_owned()
        };
        panic!(
            "pinned replay differs at byte {at}\nRust: {}\nPython: {}",
            nearby(&native),
            nearby(&output.stdout)
        );
    }
}
