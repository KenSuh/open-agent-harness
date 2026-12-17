use oah_core::error::Coded;
use oah_core::fsx::skill_publish::Engine;
use oah_core::skills::toolkit::{
    CopyAction, InstallConsent, InstallLevel, InstallPlan, InstallRequest, InstallTarget,
    plan_install,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const PINNED_COMMIT: &str = "302eea662c54bca6730873fe245bec1d69ebc23d";
const CACHE_COMMIT: &str = "1111111111111111111111111111111111111111";
const KIT_COMMIT: &str = "2222222222222222222222222222222222222222";
const KIT: &str = "open-agent-harness";
const FOREIGN: &str = "a folder oah did not install is already there; rename or remove it first";

struct Fixture {
    temp: TempDir,
    project: PathBuf,
    home: PathBuf,
    cache: PathBuf,
    kit: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("repo with spaces");
        let home = temp.path().join("home");
        let cache = temp.path().join("state").join("toolkit").join("cache");
        let kit = temp.path().join("kit").join("skills");
        for dir in [&project, &home, &cache, &kit] {
            fs::create_dir_all(dir).unwrap();
        }
        Self {
            temp,
            project,
            home,
            cache,
            kit,
        }
    }

    fn request<'a>(&'a self, names: &'a [&'a str], roots: &'a [&'a Path]) -> InstallRequest<'a> {
        InstallRequest {
            names,
            all: false,
            source_dirs: roots,
            target: InstallTarget::default(),
            level: InstallLevel::default(),
            project_root: &self.project,
            home: &self.home,
        }
    }
}

fn refusal_text(plan: &InstallPlan, dry_run: bool, consent: InstallConsent) -> Option<String> {
    plan.check_refusals(dry_run, consent)
        .err()
        .map(|error| error.to_string())
}

fn skill_dest(base: &Path, config: &str, skill: &str) -> PathBuf {
    base.join(config).join("skills").join(skill)
}

fn contents(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            entries.push((path.clone(), None));
            entries.extend(contents(&path));
        } else {
            entries.push((path.clone(), Some(fs::read(&path).unwrap())));
        }
    }
    entries.sort();
    entries
}

fn source(root: &Path, commit: &str) -> PathBuf {
    let item = root.join("typesafe-ai");
    fs::create_dir(&item).unwrap();
    fs::write(
        item.join("UPSTREAM.json"),
        json!({
            "name": "typesafe-ai",
            "repository": "https://example.invalid/fixture",
            "subpath": "",
            "ref": "fixture",
            "commit": commit,
            "spdx": "MIT",
            "license_path": "LICENSE",
            "license_file": "LICENSE",
            "license_sha256": "unused in planning",
            "files": {},
            "fetched": "2026-12-16"
        })
        .to_string(),
    )
    .unwrap();
    item
}

fn marker(kit: &str, owner: &str, commit: &str) -> String {
    json!({"kit": kit, "item": owner, "commit": commit}).to_string()
}

#[test]
fn project_and_user_descriptions_match_pinned_order_and_consent() {
    let f = Fixture::new();
    let cached = source(&f.cache, CACHE_COMMIT);
    let bundled = source(&f.kit, KIT_COMMIT);
    let roots = [f.cache.as_path(), f.kit.as_path()];
    let before = contents(f.temp.path());
    let plan = plan_install(f.request(
        &["superpowers", "typesafe-ai", "ponytail", "graphify"],
        &roots,
    ))
    .unwrap();
    assert_eq!(plan.publication_home, f.home);
    assert_eq!(plan.copies.len(), 14);
    assert_eq!(plan.copies[0].engine, Engine::Claude);
    assert_eq!(plan.copies[1].engine, Engine::Codex);
    assert_eq!(
        plan.sources,
        [
            ("typesafe-ai".into(), Some(cached.clone())),
            ("ponytail".into(), None)
        ]
    );
    let lines = plan.describe();
    assert_eq!(
        lines[..4],
        [
            format!(
                "install  typesafe-ai/typesafe-ai -> {} [claude, in the project]",
                skill_dest(&f.project, ".claude", "typesafe-ai").display()
            ),
            format!(
                "install  typesafe-ai/typesafe-ai -> {} [codex, in the project]",
                skill_dest(&f.project, ".agents", "typesafe-ai").display()
            ),
            format!(
                "install  ponytail/ponytail -> {} [claude, in the project]",
                skill_dest(&f.project, ".claude", "ponytail").display()
            ),
            format!(
                "install  ponytail/ponytail-audit -> {} [claude, in the project]",
                skill_dest(&f.project, ".claude", "ponytail-audit").display()
            ),
        ]
    );
    assert_eq!(lines[14..], [
        format!("source   typesafe-ai: {}", cached.display()),
        "source   ponytail: fetched from its upstream at the pinned commit".into(),
        "manual   superpowers: (type in the tool) /plugin install superpowers@claude-plugins-official".into(),
        "run      graphify: pipx install graphifyy".into(),
        "run      graphify: graphify install".into(),
    ]);
    assert!(plan.needs_consent());
    assert_eq!(
        refusal_text(&plan, false, InstallConsent::Unconfirmed).as_deref(),
        Some(
            "OAH_SKILLS_CONSENT_REQUIRED: This writes outside the project (user-level skill folders or a linked installer). Run the same command with --yes to agree."
        )
    );
    assert_eq!(
        refusal_text(&plan, false, InstallConsent::Declined).as_deref(),
        Some("OAH_SKILLS_DECLINED: nothing was written")
    );
    assert_eq!(refusal_text(&plan, false, InstallConsent::Granted), None);
    assert_eq!(refusal_text(&plan, true, InstallConsent::Unconfirmed), None);

    let kit_only = [f.kit.as_path()];
    let user = plan_install(InstallRequest {
        level: InstallLevel::User,
        target: InstallTarget::Codex,
        ..f.request(&["typesafe-ai"], &kit_only)
    })
    .unwrap();
    assert_eq!(
        user.describe(),
        [
            format!(
                "install  typesafe-ai/typesafe-ai -> {} [codex, outside the project]",
                skill_dest(&f.home, ".agents", "typesafe-ai").display()
            ),
            format!("source   typesafe-ai: {}", bundled.display()),
        ]
    );
    assert!(user.needs_consent());
    let manual = plan_install(InstallRequest {
        level: InstallLevel::User,
        ..f.request(&["superpowers"], &[])
    })
    .unwrap();
    assert!(manual.copies.is_empty());
    assert!(!manual.needs_consent());
    assert_eq!(
        refusal_text(&manual, false, InstallConsent::Unconfirmed),
        None
    );
    assert_eq!(contents(f.temp.path()), before);
}

#[test]
fn selection_and_usage_refusals_match_the_pinned_catalog() {
    let f = Fixture::new();
    let before = contents(f.temp.path());
    let all = plan_install(InstallRequest {
        all: true,
        target: InstallTarget::Claude,
        ..f.request(&[], &[])
    })
    .unwrap();
    assert_eq!(
        all.sources
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "typesafe-ai",
            "skill-creator",
            "mattpocock-skills",
            "codex-plugin-cc",
            "ponytail"
        ]
    );
    assert_eq!(all.copies.len(), 38);
    assert_eq!(all.copies[2].skill, "engineering/ask-matt");
    assert!(
        all.copies
            .iter()
            .all(|copy| copy.engine == Engine::Claude && copy.action == CopyAction::Install)
    );
    assert!(all.linked.is_empty());
    assert!(!all.needs_consent());
    let opt_in = plan_install(f.request(&["humanize-korean"], &[])).unwrap();
    assert_eq!(opt_in.copies.len(), 8);
    assert_eq!(opt_in.copies[0].skill, "skills/humanize-korean");
    assert_eq!(opt_in.copies[1].name, "humanize");

    let err = plan_install(f.request(&[], &[])).unwrap_err();
    assert_eq!(
        err.to_string(),
        "OAH_SKILLS_USAGE: name a skill to install, or use --all; oah skills list shows them"
    );
    let err = plan_install(InstallRequest {
        all: true,
        ..f.request(&["ponytail"], &[])
    })
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "OAH_SKILLS_USAGE: give names or --all, not both"
    );
    let err = plan_install(f.request(&["context7"], &[])).unwrap_err();
    assert_eq!(
        err.to_string(),
        "OAH_SKILLS_UNKNOWN: context7 is not in the kit's toolkit; run oah skills list (known: codex-plugin-cc, computer-use, docx, graphify, humanize-korean, lazycodex, mattpocock-skills, orca-cli, orchestration, pdf, ponytail, pptx, skill-creator, superpowers, typesafe-ai, unlazy, vercel-react-best-practices, xlsx)"
    );
    assert_eq!(contents(f.temp.path()), before);
}

#[test]
fn marker_and_collision_refusals_match_pinned_precedence() {
    let f = Fixture::new();
    let dest = skill_dest(&f.project, ".claude", "typesafe-ai");
    let marker_path = dest.join(".oah-skill.json");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("SKILL.md"), "User-owned content").unwrap();
    let read = || {
        plan_install(InstallRequest {
            target: InstallTarget::Claude,
            ..f.request(&["typesafe-ai", "typesafe-ai", "graphify"], &[])
        })
        .unwrap()
    };
    let before = contents(f.temp.path());
    let collision = read();
    assert!(collision.needs_consent());
    assert_eq!(collision.sources, [("typesafe-ai".into(), None)]);
    assert_eq!(
        collision
            .conflicts()
            .map(|copy| copy.reason.as_str())
            .collect::<Vec<_>>(),
        [
            FOREIGN,
            "typesafe-ai also installs a skill named typesafe-ai"
        ]
    );
    assert_eq!(
        collision.describe()[0],
        format!(
            "conflict typesafe-ai/typesafe-ai -> {} [claude, in the project] ({FOREIGN})",
            dest.display()
        )
    );
    for dry_run in [false, true] {
        assert_eq!(
            refusal_text(&collision, dry_run, InstallConsent::Unconfirmed).as_deref(),
            Some("OAH_SKILLS_INSTALL_CONFLICT: nothing was written; resolve the conflicts above")
        );
    }
    assert_eq!(contents(f.temp.path()), before);

    for (data, reason) in [
        ("{".into(), FOREIGN),
        ("[]".into(), FOREIGN),
        ("null".into(), FOREIGN),
        (marker("foreign", "typesafe-ai", PINNED_COMMIT), FOREIGN),
        (
            json!({"kit": KIT}).to_string(),
            "oah installed it from None; uninstall that first",
        ),
        (
            marker(KIT, "other-item", PINNED_COMMIT),
            "oah installed it from other-item; uninstall that first",
        ),
        (
            marker(KIT, "typesafe-ai", CACHE_COMMIT),
            "project copies are pins; run oah skills update --project to change this version",
        ),
    ] {
        fs::write(&marker_path, data).unwrap();
        let before = contents(f.temp.path());
        assert_eq!(read().copies[0].reason, reason);
        assert_eq!(contents(f.temp.path()), before);
    }
    fs::write(&marker_path, marker(KIT, "typesafe-ai", PINNED_COMMIT)).unwrap();
    let before = contents(f.temp.path());
    let keep = read();
    assert_eq!(keep.copies[0].action, CopyAction::Keep);
    assert_eq!(
        keep.describe()[0],
        format!(
            "keep     typesafe-ai/typesafe-ai -> {} [claude, in the project] (existing project pin is preserved; use oah skills update --project to update it)",
            dest.display()
        )
    );
    assert_eq!(contents(f.temp.path()), before);

    let cached = source(&f.cache, CACHE_COMMIT);
    source(&f.kit, KIT_COMMIT);
    let roots = [f.cache.as_path(), f.kit.as_path()];
    fs::write(&marker_path, marker(KIT, "typesafe-ai", CACHE_COMMIT)).unwrap();
    let user_dest = skill_dest(&f.home, ".agents", "typesafe-ai");
    fs::create_dir_all(&user_dest).unwrap();
    fs::write(
        user_dest.join(".oah-skill.json"),
        marker(KIT, "typesafe-ai", KIT_COMMIT),
    )
    .unwrap();
    let before = contents(f.temp.path());
    let project = plan_install(f.request(&["typesafe-ai"], &roots)).unwrap();
    assert_eq!(project.copies[0].action, CopyAction::Keep);
    let user = plan_install(InstallRequest {
        level: InstallLevel::User,
        target: InstallTarget::Codex,
        ..f.request(&["typesafe-ai"], &roots)
    })
    .unwrap();
    assert_eq!(user.copies[0].action, CopyAction::Replace);
    assert_eq!(
        user.describe()[0],
        format!(
            "replace  typesafe-ai/typesafe-ai -> {} [codex, outside the project]",
            user_dest.display()
        )
    );
    assert_eq!(contents(f.temp.path()), before);

    let bad_upstream = cached.join("UPSTREAM.json");
    fs::write(&bad_upstream, "{}").unwrap();
    let before = contents(f.temp.path());
    let err = plan_install(f.request(&["typesafe-ai"], &roots)).unwrap_err();
    assert_eq!(err.code(), "OAH_TOOLKIT_CATALOG_INVALID");
    assert_eq!(
        err.message(),
        format!("{}: missing 'name'", bad_upstream.display())
    );
    assert_eq!(contents(f.temp.path()), before);
}

#[test]
#[cfg(any(unix, windows))]
fn consent_follows_the_skills_root_across_directory_links() {
    let f = Fixture::new();
    let outside = f.home.join("skills");
    fs::create_dir(&outside).unwrap();
    let claude = f.project.join(".claude");
    let codex = f.project.join(".agents");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&f.home, &claude).unwrap();
    #[cfg(windows)]
    junction::create(&f.home, &claude).unwrap();

    let plan = plan_install(f.request(&["typesafe-ai"], &[])).unwrap();
    assert!(plan.copies[0].outside_project);
    assert!(!plan.copies[1].outside_project);
    assert!(plan.needs_consent());
    assert!(!codex.exists());
    assert!(fs::read_dir(outside).unwrap().next().is_none());

    let nested_home = f.project.join("nested-home");
    let user = plan_install(InstallRequest {
        level: InstallLevel::User,
        home: &nested_home,
        ..f.request(&["typesafe-ai"], &[])
    })
    .unwrap();
    assert!(!user.needs_consent());
    assert!(!nested_home.exists());
}

#[test]
#[ignore = "requires the local pinned Git object and tar"]
fn pinned_replay() {
    let f = Fixture::new();
    let sources = [
        (
            "src/oah/toolkit/install.py",
            "02c1fed9807d3fc187115b48ad9b6b3e01faee532f3a451114e31be99cf80389",
        ),
        (
            "src/oah/toolkit/catalog.py",
            "7a8c29aaa144026371a8faf3f064798bd75d33f298807003dd6cbcd69bceb1d7",
        ),
        (
            "src/oah/toolkit/fetch.py",
            "a6689d23aa7c01dcd115ca5fd3e53df8b649afad52a4ee24c8e5592787fb8da9",
        ),
        (
            "src/oah/skills_cli.py",
            "7ed8fd265f57c429ddeb662443fbc73a104675072e05e56e3dd4427aa7dd767b",
        ),
        (
            "src/oah/templates/toolkit/upstreams.json",
            "de1dd93399443bb69de9507c4b95966f45e6478a5fec7fe7c53b2e46970110de",
        ),
    ];
    let command = |program: &str| {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("HOME", &f.home)
            .env("USERPROFILE", &f.home);
        for key in ["PATH", "SYSTEMROOT"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
    };
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let archive = command("git")
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", f.home.join(".gitconfig"))
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.eol=lf",
            "archive",
            "--format=tar",
            PIN,
        ])
        .args(sources.map(|(path, _)| path))
        .output()
        .unwrap();
    assert!(
        archive.status.success(),
        "{}",
        String::from_utf8_lossy(&archive.stderr)
    );
    let tar = f.temp.path().join("pinned.tar");
    let oracle = f.temp.path().join("oracle");
    fs::write(&tar, archive.stdout).unwrap();
    fs::create_dir(&oracle).unwrap();
    let extraction = command("tar")
        .arg("-xf")
        .arg(tar)
        .arg("-C")
        .arg(&oracle)
        .output()
        .unwrap();
    assert!(
        extraction.status.success(),
        "{}",
        String::from_utf8_lossy(&extraction.stderr)
    );
    for (path, hash) in sources {
        let bytes = fs::read(oracle.join(path)).unwrap();
        let actual: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(actual, hash, "{path}");
    }
    let catalog = sources[4].0;
    let checked_out_catalog = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(catalog),
    )
    .unwrap();
    let archived_catalog = fs::read_to_string(oracle.join(catalog)).unwrap();
    assert_eq!(checked_out_catalog.replace("\r\n", "\n"), archived_catalog);
    project_and_user_descriptions_match_pinned_order_and_consent();
    selection_and_usage_refusals_match_the_pinned_catalog();
    marker_and_collision_refusals_match_pinned_precedence();
    #[cfg(any(unix, windows))]
    consent_follows_the_skills_root_across_directory_links();
}
