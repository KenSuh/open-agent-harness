use super::*;
use crate::net::Client;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::Duration;

pub(super) const LICENSE: &str = "Permission is hereby granted, free of charge.\nThe above copyright notice and this permission notice shall be included.\n";
const SKILL: &str = "---\nname: fixture\ndescription: synthetic fixture\n---\n\nInitial fixture.\n";

struct Fixture {
    _temp: tempfile::TempDir,
    repo: PathBuf,
    state: PathBuf,
    home: PathBuf,
    tools: PathBuf,
    upstream: PathBuf,
    env: Env,
    pin: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let repo = base.join("project");
        let home = base.join("home");
        let tools = base.join("tools");
        let upstream = base.join("upstream");
        for path in [&repo, &home, &tools, &upstream] {
            fs::create_dir(path).unwrap();
        }
        let git = match crate::proc::resolve::resolve(
            &Env::from_process().unwrap(),
            "git",
            crate::proc::resolve::Rule::host(),
        ) {
            crate::proc::resolve::Resolution::Found(tool) => tool.argv.into_iter().next().unwrap(),
            _ => panic!("Git is required for the synthetic toolkit fixture"),
        };
        std::os::unix::fs::symlink(&git, tools.join("git")).unwrap();
        let env = Env::new(&repo)
            .unwrap()
            .with("PATH", &tools)
            .with("HOME", &home)
            .with("LC_ALL", "C")
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with("GIT_CONFIG_GLOBAL", "/dev/null");
        let mut fixture = Self {
            _temp: temp,
            state: repo.join(".git/oah"),
            repo,
            home,
            tools,
            upstream,
            env,
            pin: String::new(),
        };
        for dir in [&fixture.repo, &fixture.upstream] {
            fixture.git(dir, &["init", "-q", "--template=", "-b", "main"]);
        }
        fixture.write("LICENSE", LICENSE);
        fixture.write("SKILL.md", SKILL);
        fixture.pin = fixture.commit();
        fixture
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = Command::new(self.tools.join("git"))
            .args([
                "-c",
                "user.name=Synthetic Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env_clear()
            .envs(self.env.vars())
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.upstream.join(file), text).unwrap();
    }

    fn commit(&self) -> String {
        self.git(&self.upstream, &["add", "--all"]);
        self.git(&self.upstream, &["commit", "-q", "-m", "fixture"]);
        self.git(&self.upstream, &["rev-parse", "HEAD"])
    }

    fn catalog_value(&self) -> Value {
        json!({
            "bundled": [{
                "name": "fixture", "repository": self.upstream, "subpath": "", "ref": "main",
                "commit": self.pin, "spdx": "MIT", "license_path": "LICENSE", "skills": ["."],
            }],
            "linked": [],
            "mcp": [{
                "name": "fixture-mcp", "package": "@fixture/tool", "version": "1.0.0",
                "templates": ["mcp/fixture.json"], "license": "MIT", "source": "synthetic",
            }],
        })
    }

    fn catalog(&self) -> Catalog {
        serde_json::from_value(self.catalog_value()).unwrap()
    }

    fn cache(&self) -> Cache<'_> {
        let mut cache = Cache::new(&self.env, &self.state, &self.home, None);
        cache.lock_options = LockOptions {
            wait: Duration::ZERO,
            poll: Duration::ZERO,
        };
        cache
    }

    fn gitleaks(&self, command: &str) {
        let path = self.tools.join("gitleaks");
        fs::write(&path, format!("#!/bin/sh\n{command}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn item(&self) -> PathBuf {
        cache_dir(&self.state).join("fixture")
    }
}

fn now() -> DateTime<Utc> {
    "2026-10-31T12:00:00Z".parse().unwrap()
}

fn newer(_: &str) -> registry::Answer {
    Ok("1.1.0".into())
}

#[test]
fn check_seed_advance_and_hold_last_good() {
    let fixture = Fixture::new();
    let catalog = fixture.catalog();
    let cache = fixture.cache();
    let settings = Settings::default();
    let check = || {
        cache
            .refresh(&catalog, &settings, now(), Run::Check, newer)
            .map_err(Stop::manual_error)
            .unwrap()
    };
    let manual = || {
        cache
            .refresh(&catalog, &settings, now(), Run::Manual, newer)
            .map_err(Stop::manual_error)
            .unwrap()
    };
    let first = check();
    assert_eq!(first[0].status, Status::Available);
    assert_eq!(first[1].status, Status::Notice);
    assert!(!fixture.state.exists());
    assert!(!fixture.home.join(".oah").exists());
    let seeded = cache.scheduled(&catalog, &settings, now(), newer).unwrap();
    assert!(matches!(seeded, Scheduled::Ran(results) if results[0].status == Status::Seeded));
    assert_eq!(
        cache
            .scheduled(&catalog, &settings, now(), |_| panic!("recent"))
            .unwrap(),
        Scheduled::NotDue
    );
    assert_eq!(check()[0].status, Status::Current);
    let clean = format!("{SKILL}Clean revision.\n");
    fixture.write("SKILL.md", &clean);
    fixture.commit();
    assert_eq!(check()[0].status, Status::Available);
    assert_eq!(manual()[0].status, Status::Advanced);
    fixture.write("LICENSE", &format!("{LICENSE}Modified license text.\n"));
    fixture.commit();
    assert_eq!(check()[0].status, Status::Blocked);
    let failed = manual();
    assert_eq!(failed[0].status, Status::RolledBack);
    assert!(
        failed[0]
            .reasons
            .iter()
            .any(|reason| reason == "license text changed")
    );
    assert_eq!(
        fs::read_to_string(fixture.item().join("SKILL.md")).unwrap(),
        clean
    );
    let state = read_state(&fixture.state).unwrap();
    assert_eq!(state["why"], "update");
    assert_eq!(state["results"][0]["status"], "rolled-back");
    let log = fs::read_to_string(fixture.state.join("toolkit").join(LOG)).unwrap();
    let statuses: Vec<_> = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["status"].clone())
        .collect();
    assert_eq!(
        statuses,
        json!([
            "seeded",
            "notice",
            "advanced",
            "notice",
            "rolled-back",
            "notice"
        ])
        .as_array()
        .unwrap()
        .clone()
    );
}

fn active_lease(fixture: &Fixture) {
    crate::lease_document::start_lease(
        &fixture.env,
        crate::lease_document::LeaseStart {
            task: "fixture-lease",
            agent: "fixture",
            note: "synthetic lease",
            ttl_hours: 1.0,
            scope: &["README.md".into()],
            gates: &[],
            packet: None,
            draft_revision: None,
            draft_digest: None,
            draft_reason: None,
            json: true,
        },
    )
    .unwrap();
}

#[test]
fn schedule_defers_when_a_lease_starts_during_preparation() {
    let fixture = Fixture::new();
    let cache = fixture.cache();
    let catalog = fixture.catalog();
    let settings = Settings::default();
    let disabled = Settings {
        auto_update: false,
        ..Settings::default()
    };
    assert_eq!(
        cache
            .scheduled(&catalog, &disabled, now(), |_| panic!("disabled"))
            .unwrap(),
        Scheduled::Disabled
    );
    let scheduled = cache
        .scheduled(&catalog, &settings, now(), |package| {
            active_lease(&fixture);
            newer(package)
        })
        .unwrap();
    assert_eq!(scheduled, Scheduled::Deferred(vec!["fixture-lease".into()]));
    assert_eq!(
        cache
            .scheduled(&catalog, &settings, now(), |_| panic!("active lease"))
            .unwrap(),
        scheduled
    );
    assert!(!fixture.state.join("toolkit").exists());
    assert_eq!(
        cache
            .refresh(&catalog, &settings, now(), Run::Check, newer)
            .map_err(Stop::manual_error)
            .unwrap()[0]
            .status,
        Status::Available
    );
}

#[test]
fn schedule_reports_both_lock_contentions_and_releases_the_project_lock() {
    let fixture = Fixture::new();
    let cache = fixture.cache();
    let catalog = fixture.catalog();
    let settings = Settings::default();
    fs::create_dir(&fixture.state).unwrap();
    let guard = project_lock(&fixture.state, cache.lock_options).unwrap();
    assert_eq!(
        cache
            .scheduled(&catalog, &settings, now(), |_| panic!("project lock"))
            .unwrap(),
        Scheduled::Busy
    );
    assert!(!fixture.home.join(".oah").exists());
    drop(guard);
    let user = fixture.home.join(".oah");
    fs::create_dir(&user).unwrap();
    let guard = user_lock(&user, cache.lock_options).unwrap();
    assert_eq!(
        cache
            .scheduled(&catalog, &settings, now(), |_| panic!("user lock"))
            .unwrap(),
        Scheduled::Busy
    );
    let reacquired = project_lock(&fixture.state, cache.lock_options)
        .expect("project lock should be released immediately after user lock contention");
    drop(reacquired);
    assert!(!fixture.state.join("toolkit").exists());
    drop(guard);
}

#[test]
fn registry_validates_versions_and_keeps_response_data_out_of_errors() {
    let fixture = Fixture::new();
    let transport = crate::net::RecordingTransport::new();
    let package = "@fixture/tool";
    let endpoint = "https://registry.npmjs.org/@fixture/tool/latest";
    let catalog = fixture.catalog();
    let mcp = &catalog.mcp[0];
    let client = Client::new(&transport);
    let response = |record: Value| crate::net::Response::new(200, record.to_string().into_bytes());
    transport.answer(
        endpoint,
        response(json!({"name": package, "version": "1.0.0+next"})),
    );
    let current = registry::check(mcp, &mut |package| registry::latest(client, package));
    assert_eq!(current.status, Status::Current);
    transport.answer(
        endpoint,
        response(json!({"name": package, "version": "1.1.0-rc.2"})),
    );
    let notice = registry::check(mcp, &mut |package| registry::latest(client, package));
    assert_eq!(notice.status, Status::Notice);
    transport.answer(
        endpoint,
        response(json!({"name": package, "version": "1.1.0-02 synthetic body"})),
    );
    let invalid = registry::check(mcp, &mut |package| registry::latest(client, package));
    assert_eq!(invalid.status, Status::RegistryError);
    assert!(!invalid.to_string().contains("synthetic body"));
    transport.answer(
        endpoint,
        crate::net::Response::new(302, b"synthetic body".to_vec()),
    );
    let redirect = registry::check(mcp, &mut |package| registry::latest(client, package));
    assert_eq!(redirect.status, Status::RegistryError);
    assert!(redirect.to_string().contains("which oah does not follow"));
    let request = crate::net::Request::get(
        crate::net::GITHUB_API,
        "https://api.github.com/fixture",
        1024,
        Duration::from_secs(1),
    );
    let scoped = crate::net::HttpsTransport::npm_registry(None);
    assert!(matches!(
        Client::new(&scoped).send(&request),
        Err(crate::net::NetError::Refused { .. })
    ));
}

#[test]
#[ignore = "requires pinned Python v1.7.14 via OAH_TOOLKIT_CACHE_ORACLE"]
fn released_python_cache_oracle() {
    let fixture = Fixture::new();
    let source = PathBuf::from(std::env::var_os("OAH_TOOLKIT_CACHE_ORACLE").unwrap());
    assert_eq!(
        fixture.git(&source, &["rev-parse", "HEAD"]),
        "a02ace8a61a86562eced2d32a093739584f47150"
    );
    assert!(
        fixture
            .git(&source, &["status", "--porcelain", "--", "src/oah"])
            .is_empty()
    );
    let python = std::env::var_os("OAH_TOOLKIT_CACHE_PYTHON").unwrap_or_else(|| "python3".into());
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/skills/toolkit/update/oracle.py");
    let ref_state = fixture.state.with_file_name("reference-state");
    let native_cache = fixture.cache();
    let catalog = fixture.catalog();
    let clean = format!("{SKILL}Next revision.\n");

    let compare = |case: &str| {
        let settings = Settings {
            auto_update: case != "disabled",
            ..Settings::default()
        };
        let action = |state: &Path| match case {
            "destination-race" => fs::write(
                cache_dir(state).join("fixture/SKILL.md"),
                "Concurrent edit.\n",
            )
            .unwrap(),
            "state-race" => fs::write(
                state.join("toolkit").join(STATE),
                r#"{"last_check":"2026-10-31T12:00:00Z","why":"another check"}"#,
            )
            .unwrap(),
            _ => (),
        };
        let stamp = if case == "state-race" {
            now() + chrono::TimeDelta::days(1)
        } else {
            now()
        };
        let query = |package: &str| {
            action(&fixture.state);
            newer(package)
        };
        let compare_guard = |state: &Path| {
            if case != "busy" {
                return None;
            }
            fs::create_dir_all(state).unwrap();
            Some(project_lock(state, native_cache.lock_options).unwrap())
        };
        let _ref_guard = compare_guard(&ref_state);
        let _native_guard = compare_guard(&fixture.state);
        let expected = Command::new(&python)
            .args(["-I", "-B"])
            .arg(&script)
            .arg(&source)
            .arg(&ref_state)
            .arg(case)
            .arg(stamp.to_rfc3339())
            .arg(fixture.catalog_value().to_string())
            .env_clear()
            .envs(fixture.env.vars())
            .current_dir(&fixture.repo)
            .output()
            .unwrap();
        assert!(
            expected.status.success(),
            "{case}: {}",
            String::from_utf8_lossy(&expected.stderr)
        );
        let expected: Value = serde_json::from_slice(&expected.stdout).unwrap();
        let (status, results, notice) = if matches!(case, "check" | "scanner-blocked") {
            (
                "check",
                native_cache
                    .refresh(&catalog, &settings, stamp, Run::Check, query)
                    .map_err(Stop::manual_error)
                    .unwrap(),
                None,
            )
        } else if matches!(
            case,
            "advance" | "license-changed" | "destination-race" | "fetch-failed" | "current"
        ) {
            (
                "manual",
                native_cache
                    .refresh(&catalog, &settings, stamp, Run::Manual, query)
                    .map_err(Stop::manual_error)
                    .unwrap(),
                None,
            )
        } else {
            let scheduled = native_cache
                .scheduled(&catalog, &settings, stamp, query)
                .unwrap();
            let notice = scheduled.notice();
            match scheduled {
                Scheduled::Ran(results) => ("ran", results, notice),
                Scheduled::Disabled => ("disabled", vec![], notice),
                Scheduled::NotDue => ("not-due", vec![], notice),
                Scheduled::Busy => ("busy", vec![], notice),
                Scheduled::Deferred(_) => unreachable!(),
            }
        };
        let normalize = |value: Value, state: &Path| {
            serde_json::from_str::<Value>(
                &value
                    .to_string()
                    .replace(state.to_str().unwrap(), "<state>"),
            )
            .unwrap()
        };
        let read_json = |path: &Path| {
            fs::read(path)
                .ok()
                .map(|raw| serde_json::from_slice::<Value>(&raw).unwrap())
        };
        let read_log = |path: &Path| {
            fs::read_to_string(path).map_or_else(
                |_| Vec::new(),
                |raw| {
                    raw.lines()
                        .map(|line| serde_json::from_str::<Value>(line).unwrap())
                        .collect()
                },
            )
        };
        let observation = json!({
            "status": status, "results": results, "notice": notice,
            "state": read_json(&fixture.state.join("toolkit").join(STATE)),
            "log": read_log(&fixture.state.join("toolkit").join(LOG)),
            "skill": fs::read_to_string(fixture.item().join("SKILL.md")).ok(),
            "manifest": read_json(&fixture.item().join(UPSTREAM)),
        });
        assert_eq!(
            normalize(observation, &fixture.state),
            normalize(expected, &ref_state),
            "{case}"
        );
    };

    for case in [
        "disabled",
        "busy",
        "check",
        "seed",
        "recent",
        "current",
        "state-race",
    ] {
        compare(case);
    }
    fixture.write("SKILL.md", &clean);
    fixture.commit();
    fixture.gitleaks("exit 1");
    compare("scanner-blocked");
    fixture.gitleaks("exit 0");
    compare("destination-race");
    compare("advance");
    fixture.write("LICENSE", &format!("{LICENSE}Modified license.\n"));
    fixture.commit();
    compare("license-changed");
    let missing = fixture.upstream.with_extension("moved");
    fs::rename(&fixture.upstream, &missing).unwrap();
    compare("fetch-failed");
    eprintln!("12 synthetic cache scenarios matched pinned Python v1.7.14");
}
