use super::*;
use crate::paths::{canonical_folder, locate_project};
use crate::skills::toolkit::{InstallRequest, InstallTarget, fetch, shipped_catalog};
use std::fs;
use std::process::Command;
use tempfile::TempDir;

const LICENSE: &[u8] = b"MIT License\r\nPermission is hereby granted, free of charge.\r\nThe above copyright notice and this permission notice shall be included.\r\n";
const SKILL: &[u8] =
    b"---\nname: demo\ndescription: Synthetic fixture\n---\n\n[license](LICENSE)\n";
const HELPER: &[u8] = b"synthetic\0\xff\r\n";

struct Fixture {
    root: TempDir,
    home: PathBuf,
    repo: PathBuf,
    env: Env,
    project: Project,
    upstream: PathBuf,
    pin: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = canonical_folder(root.path()).unwrap();
        let home = base.join("home");
        let repo = base.join("project");
        let upstream = base.join("upstream");
        for dir in [&repo, &upstream] {
            fs::create_dir(dir).unwrap();
        }
        #[cfg(unix)]
        fs::create_dir(&home).unwrap();
        #[cfg(windows)]
        crate::fsx::create_test_private_directory(&home).unwrap();
        let host = Env::from_process().unwrap();
        let mut env = Env::new(&repo).unwrap();
        for name in ["PATH", "SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "PATHEXT"] {
            if let Some(value) = host.var(name) {
                env.set(name, value);
            }
        }
        env.set("HOME", &home);
        env.set("USERPROFILE", &home);
        env.set("LOCALAPPDATA", &home);
        env.set("TEMP", &home);
        env.set("TMP", &home);
        env.set("GIT_CONFIG_NOSYSTEM", "1");
        env.set(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "nul" } else { "/dev/null" },
        );
        env.set("GIT_ALLOW_PROTOCOL", "file");
        for dir in [&repo, &upstream] {
            git(&env, dir, &["init", "-q", "-b", "main", "--template="]);
        }
        for (name, data) in [
            ("kit/demo/SKILL.md", SKILL),
            ("kit/shared/실행", HELPER),
            ("kit/ignored.txt", b"excluded by include"),
            ("legal/LICENSE", LICENSE),
            ("legal/NOTICE", b"fixture notice\r\n"),
        ] {
            let path = upstream.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }
        git(&env, &upstream, &["add", "."]);
        git(
            &env,
            &upstream,
            &["update-index", "--chmod=+x", "kit/shared/실행"],
        );
        git(&env, &upstream, &["commit", "-qm", "pinned fixture"]);
        let pin = git(&env, &upstream, &["rev-parse", "HEAD"]);
        fs::write(upstream.join("kit/demo/SKILL.md"), b"new branch contents").unwrap();
        git(&env, &upstream, &["commit", "-qam", "move main past pin"]);
        let project = locate_project(&env, &repo).unwrap();
        Self {
            root,
            home,
            repo,
            env,
            project,
            upstream,
            pin,
        }
    }

    fn entry(&self, name: &str) -> Value {
        json!({
            "name": name, "kind": "plugin", "repository": self.upstream, "subpath": "kit",
            "ref": "main", "commit": self.pin, "spdx": "MIT", "license_path": "legal/LICENSE",
            "notice_paths": ["legal/NOTICE"], "skills": ["demo"], "include": ["demo", "shared"],
            "support": {"demo": ["shared"]}, "purpose": "fixture", "official_install": "fixture",
        })
    }

    fn apply(&self, entries: &[Value], names: &[&str]) -> Result<Installed, InstallError> {
        let catalog: Catalog = serde_json::from_value(json!({
            "bundled": entries, "linked": [], "mcp": []
        }))
        .unwrap();
        let plan = catalog
            .plan_install(InstallRequest {
                names,
                all: false,
                source_dirs: &[],
                target: InstallTarget::Both,
                level: InstallLevel::Project,
                project_root: &self.project.root,
                home: &self.home,
            })
            .unwrap();
        assert!(plan.sources.iter().all(|(_, source)| source.is_none()));
        apply(&self.env, &self.project, &plan, &catalog)
    }

    fn assert_cleaned(&self) {
        let scratch = self.home.join(if cfg!(windows) {
            "oah/scratch"
        } else {
            "Library/Caches/oah/scratch"
        });
        assert_eq!(fs::read_dir(scratch).unwrap().count(), 0);
        let path = self.project.state_dir.parent().unwrap().join("leases.json");
        let leases: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(leases["leases"], json!([]));
    }
}

fn git(env: &Env, path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Toolkit Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.filemode=false",
        ])
        .args(args)
        .env_clear()
        .envs(env.vars())
        .current_dir(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn missing_local_source_installs_the_pin_then_keeps_it_without_fetching() {
    let fixture = Fixture::new();
    let entry = fixture.entry("fixture");
    let installed = fixture
        .apply(std::slice::from_ref(&entry), &["fixture"])
        .unwrap();
    assert_eq!(installed.paths.len(), 2);
    assert_eq!(
        installed.released_scope.unwrap(),
        [".claude/skills", ".agents/skills"]
    );
    for path in installed.paths {
        assert_eq!(fs::read(path.join("SKILL.md")).unwrap(), SKILL);
        assert_eq!(fs::read(path.join("LICENSE")).unwrap(), LICENSE);
        assert_eq!(
            fs::read(path.join("NOTICE")).unwrap(),
            b"fixture notice\r\n"
        );
        assert_eq!(fs::read(path.join("shared/실행")).unwrap(), HELPER);
        assert!(!path.join("ignored.txt").exists());
        assert!(!path.join(UPSTREAM).exists());
        let marker: Value = serde_json::from_slice(&fs::read(path.join(MARKER)).unwrap()).unwrap();
        assert_eq!(marker["commit"], fixture.pin);
        assert_eq!(marker["subpath"], "kit/demo");
        assert_eq!(marker["executables"], json!(["shared/실행"]));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path.join("shared/실행"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
            assert_eq!(
                fs::metadata(path.join("LICENSE"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o644
            );
        }
    }
    fs::rename(&fixture.upstream, fixture.root.path().join("offline")).unwrap();
    let kept = fixture.apply(&[entry], &["fixture"]).unwrap();
    assert!(kept.paths.is_empty());
    fixture.assert_cleaned();
}

#[test]
fn invalid_pin_and_staging_failures_leave_both_destinations_unwritten() {
    let fixture = Fixture::new();
    let entry = fixture.entry("fixture");
    for (key, value, code, message) in [
        (
            "commit",
            json!("0".repeat(40)),
            "OAH_SKILLS_FETCH_FAILED",
            "fetching",
        ),
        (
            "commit",
            json!("main"),
            "OAH_TOOLKIT_CATALOG_INVALID",
            "full commit",
        ),
        (
            "include",
            json!(["dem"]),
            "OAH_SKILLS_STAGE_REFUSED",
            "has no kit/dem",
        ),
        (
            "include",
            json!(["shared"]),
            "OAH_SKILLS_BUNDLE_BROKEN",
            "has no SKILL.md",
        ),
        (
            "notice_paths",
            json!(["legal/NONEXISTENT"]),
            "OAH_SKILLS_STAGE_REFUSED",
            "has no legal/NONEXISTENT",
        ),
        (
            "spdx",
            json!("Apache-2.0"),
            "OAH_SKILLS_STAGE_REFUSED",
            "reads as MIT",
        ),
    ] {
        let mut bad = fixture.entry("invalid");
        bad["skills"] = json!(["shared"]);
        bad["support"] = json!({});
        bad[key] = value;
        let err = fixture
            .apply(&[entry.clone(), bad], &["fixture", "invalid"])
            .err()
            .unwrap();
        assert_eq!(err.code(), code, "{err}");
        assert!(err.message().contains(message), "{err}");
        for folder in [".agents", ".claude"] {
            assert!(!fixture.repo.join(folder).exists());
        }
        fixture.assert_cleaned();
    }
}

#[test]
fn staged_tree_refuses_reserved_names_and_a_different_commit() {
    let fixture = Fixture::new();
    let item: Bundled = serde_json::from_value(fixture.entry("fixture")).unwrap();
    let date = Utc::now().date_naive();
    let scratch = fixture.home.join("probe");
    #[cfg(windows)]
    crate::fsx::create_test_private_directory(&scratch).unwrap();
    let tree = fetch::fetch(
        &fixture.env,
        &item.repository,
        "main",
        &scratch,
        Default::default(),
    )
    .unwrap();
    let err = stage::stage_item(&item, &tree, date).unwrap_err();
    assert!(err.message().contains("expected pinned commit"));
    fs::write(fixture.upstream.join("UPSTREAM.json"), b"fixture metadata").unwrap();
    git(&fixture.env, &fixture.upstream, &["add", "UPSTREAM.json"]);
    git(
        &fixture.env,
        &fixture.upstream,
        &["commit", "-qm", "reserved name outside selected paths"],
    );
    let commit = git(&fixture.env, &fixture.upstream, &["rev-parse", "HEAD"]);
    let mut entry = fixture.entry("fixture");
    entry["commit"] = json!(commit);
    let err = fixture.apply(&[entry], &["fixture"]).err().unwrap();
    assert_eq!(err.code(), "OAH_SKILLS_STAGE_REFUSED");
    assert!(err.message().contains("UPSTREAM.json"));
    fixture.assert_cleaned();
}

#[test]
fn shipped_catalog_supplies_every_pin_source_field() {
    for entry in shipped_catalog().unwrap().bundled {
        assert!(!entry.pin.reference.is_empty());
        assert!(!entry.pin.license_path.is_empty());
    }
}

fn snapshot(payload: &Payload) -> Value {
    Value::Object(
        payload
            .iter()
            .filter_map(|(path, entry)| {
                let Entry::File { bytes, mode } = entry else {
                    return None;
                };
                let data = if path == MARKER {
                    let mut marker: Value = serde_json::from_slice(bytes).unwrap();
                    marker["installed_at"] = json!("STAMP");
                    marker
                } else {
                    json!(
                        bytes
                            .iter()
                            .map(|byte| format!("{byte:02x}"))
                            .collect::<String>()
                    )
                };
                Some((path.clone(), json!([data, mode & 0o111])))
            })
            .collect(),
    )
}

#[test]
#[ignore = "requires the pinned v1.7.14 checkout via OAH_TOOLKIT_STAGE_ORACLE"]
fn released_python_oracle() {
    let checkout = PathBuf::from(std::env::var_os("OAH_TOOLKIT_STAGE_ORACLE").unwrap());
    let fixture = Fixture::new();
    assert_eq!(
        git(&fixture.env, &checkout, &["rev-parse", "HEAD"]),
        "a02ace8a61a86562eced2d32a093739584f47150"
    );
    assert!(
        git(
            &fixture.env,
            &checkout,
            &["status", "--porcelain", "--", "src"]
        )
        .is_empty()
    );
    let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
    for (index, (key, value)) in [
        ("ref", json!("main")),
        ("include", json!(["dem"])),
        ("spdx", json!("Apache-2.0")),
        ("notice_paths", json!(["legal/NONEXISTENT"])),
    ]
    .into_iter()
    .enumerate()
    {
        let mut entry = fixture.entry("fixture");
        entry[key] = value;
        let case = fixture.root.path().join(format!("oracle-{index}"));
        fs::create_dir(&case).unwrap();
        let python_home = case.join("home");
        fs::create_dir(&python_home).unwrap();
        let output = Command::new("python3")
            .args(["-I", "-S", "-B", "-c", PYTHON_ORACLE])
            .arg(&checkout)
            .arg(&case)
            .arg(entry.to_string())
            .env_clear()
            .envs(fixture.env.vars())
            .env("HOME", &python_home)
            .env("USERPROFILE", &python_home)
            .env("LOCALAPPDATA", &python_home)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{key}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected: Value = serde_json::from_slice(&output.stdout).unwrap();
        let item: Bundled = serde_json::from_value(entry.clone()).unwrap();
        let tree = fetch::fetch(
            &fixture.env,
            &item.repository,
            &item.commit,
            &case.join("native-fetch"),
            Default::default(),
        )
        .unwrap();
        let actual = match stage::stage_item(&item, &tree, date) {
            Ok(payload) => {
                let installed = fixture.apply(&[entry], &["fixture"]).unwrap();
                let installs = installed
                    .paths
                    .iter()
                    .map(|path| {
                        let root = Root::open(path.parent().unwrap()).unwrap();
                        let name = leaf(path.file_name().unwrap().to_str().unwrap()).unwrap();
                        snapshot(&root.capture(&[], &name).unwrap().payload)
                    })
                    .collect::<Vec<_>>();
                fixture.assert_cleaned();
                json!({"stage": snapshot(&payload), "installs": installs})
            }
            Err(error) => json!({"error": error.to_string()}),
        };
        assert_eq!(actual, expected, "{key}");
    }
    println!("4 staged tree and missing-source install outcomes matched v1.7.14");
}

const PYTHON_ORACLE: &str = r#"
import datetime, json, os, pathlib, stat, sys
checkout, case, raw = sys.argv[1:]
sys.path.insert(0, str(pathlib.Path(checkout) / "src"))
from oah import scratch
from oah.toolkit.catalog import Catalog, _bundled
from oah.toolkit.fetch import StageError
from oah.toolkit.install import apply_install, fetch_item, plan_install
case = pathlib.Path(case)
entry = _bundled(json.loads(raw), "fixture")
now = datetime.datetime(2026, 1, 15, tzinfo=datetime.timezone.utc)
def snapshot(folder):
    payload = {}
    for p in pathlib.Path(folder).rglob("*"):
        if p.is_file():
            path = p.relative_to(folder).as_posix()
            data = p.read_bytes()
            if path == ".oah-skill.json":
                data = json.loads(data)
                data["installed_at"] = "STAMP"
            else:
                data = data.hex()
            payload[path] = [data, stat.S_IMODE(p.stat().st_mode) & 0o111 if os.name != "nt" else 0]
    return payload
base = pathlib.Path(scratch.base())
try:
    with scratch.directory("oah-stage-oracle-") as temporary:
        staged = snapshot(fetch_item(entry, pathlib.Path(temporary), today=now.date()))
    catalog = Catalog(bundled=(entry,), linked=())
    project = case / "project"
    project.mkdir()
    plan = plan_install([entry.name], catalog=catalog, source_dirs=(), target="both",
                        level="project", project_root=project, home=case / "home")
    installed = apply_install(plan, catalog=catalog, now=now)
    print(json.dumps({"stage": staged, "installs": [snapshot(p) for p in installed]}))
except StageError as error:
    print(json.dumps({"error": str(error)}))
assert not list(base.iterdir()), list(base.iterdir())
"#;
