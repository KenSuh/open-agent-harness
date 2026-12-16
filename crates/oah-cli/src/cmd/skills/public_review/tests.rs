use super::*;
use oah_core::net::RecordingTransport;
use oah_core::registry::github::Recorded;
use std::fs;
use std::process::Command;

const REPO: &str = "fixture/skills";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const SKILL: &str = "---\nname: tidy\ndescription: 문서 정리\nallowed-tools: WebSearch\n---\nYou are now a reviewer.\n[Missing](references/missing.md)\n";
fn license() -> String {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../../../conformance/v0.4.0/review/record-mit-reviewed/input.json"
    ))
    .unwrap();
    fixture["upstream"]["files"]["LICENSE"]
        .as_str()
        .unwrap()
        .into()
}

fn host_tool_vars() -> impl Iterator<Item = (&'static str, OsString)> {
    [
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "SYSTEMDRIVE",
        "COMSPEC",
        "PATHEXT",
    ]
    .into_iter()
    .filter_map(|name| std::env::var_os(name).map(|value| (name, value)))
}

fn fixture(root: &Path) -> Env {
    let mut env = Env::new(root).unwrap();
    let home = root.join("home");
    fs::create_dir(&home).unwrap();
    let result = Command::new("git")
        .args(["init", "-q", "--template="])
        .env_clear()
        .envs(host_tool_vars())
        .env("HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join("absent"))
        .current_dir(root)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    env.set("HOME", &home);
    env.set("USERPROFILE", &home);
    for (name, value) in host_tool_vars() {
        env.set(name, value);
    }
    env.set("GIT_CONFIG_NOSYSTEM", "1");
    env.set("GIT_CONFIG_GLOBAL", home.join("absent"));
    env
}

fn call(env: &Env, transport: &dyn Transport, args: &[&str]) -> Output {
    let words = args.iter().map(OsString::from).collect::<Vec<_>>();
    match execute(env, parse(&words).unwrap().unwrap(), transport) {
        Ok(output) => output,
        Err((code, stderr)) => Output {
            code,
            stdout: String::new(),
            stderr: format!("{stderr}\n"),
        },
    }
}

#[test]
fn public_review_records_reuses_and_refuses_in_project_state() {
    let root = tempfile::tempdir().unwrap();
    let env = fixture(root.path());
    let transport = RecordingTransport::new();
    Recorded::new(REPO, COMMIT)
        .file("LICENSE", license())
        .file("skills/tidy/SKILL.md", SKILL)
        .file("skills/broken/SKILL.md", "# Missing front matter\n")
        .script(&transport);
    let args = ["--github", REPO, "--path", "skills/tidy", "--json"];
    let first = call(&env, &transport, &args);
    assert_eq!(first.code, 0, "{}", first.stderr);
    let record: ReviewedSkillV1 = serde_json::from_str(&first.stdout).unwrap();
    let state = root.path().join(".git/oah");
    let store = Store::project_discovery(&state);
    assert_eq!(store.review(&record.id).unwrap(), Some(record.clone()));
    assert!(store.snapshot(&record.source.snapshot).unwrap().is_some());
    let second = call(&env, &transport, &["--update", &record.id, "--json"]);
    assert_eq!(second.code, 0);
    assert_eq!(first.stdout, second.stdout);
    assert_eq!(
        second.stderr,
        format!("OAH_SKILL_REVIEW unchanged {}\n", record.id)
    );

    let rejected = call(
        &env,
        &transport,
        &["--github", REPO, "--path", "skills/broken"],
    );
    assert_eq!(rejected.code, REFUSED);
    assert!(rejected.stdout.contains(" rejected None "));
    assert!(rejected.stderr.contains("(malformed-frontmatter)"));
    fs::create_dir(root.path().join(".oah")).unwrap();
    fs::write(
        root.path().join(".oah/config.toml"),
        "[skills.discovery]\nlicense_allow = ['ISC']\n",
    )
    .unwrap();
    let blocked = call(&env, &transport, &args);
    assert_eq!(blocked.code, REFUSED);
    assert!(
        blocked
            .stderr
            .contains("MIT is excluded under license_allow ['ISC']")
    );
    assert_eq!(store.reviews().unwrap().len(), 3);
    assert!(!root.path().join("home/.oah").exists());
    assert!(
        transport
            .requests()
            .iter()
            .all(|req| req.headers.iter().all(|(name, _)| name != "Authorization"))
    );
}

#[test]
fn public_review_rechecks_local_admission_before_sending_or_storing() {
    struct PolicyChanges<'a> {
        config: &'a Path,
        scripted: RecordingTransport,
    }

    impl Transport for PolicyChanges<'_> {
        fn send(&self, request: &Request) -> Result<Response, NetError> {
            let response = self.scripted.send(request);
            fs::write(self.config, "[sources]\nlicense_allow=['ISC']\n").unwrap();
            response
        }
    }

    let root = tempfile::tempdir().unwrap();
    let mut env = fixture(root.path());
    let config = root.path().join(".oah/config.toml");
    fs::create_dir(config.parent().unwrap()).unwrap();
    let scripted = RecordingTransport::new();
    Recorded::new(REPO, COMMIT)
        .file("LICENSE", license())
        .file("skills/tidy/SKILL.md", SKILL)
        .script(&scripted);
    let transport = PolicyChanges {
        config: &config,
        scripted,
    };
    let args = ["--github", REPO, "--path", "skills/tidy"];
    env.set("OAH_WORKER", "1");
    assert!(
        call(&env, &transport, &args)
            .stderr
            .starts_with("OAH_SKILLS_WORKER_REFUSED:")
    );
    env.remove("OAH_WORKER");
    let path = root.path().join(".git/oah");
    let store = Store::project_discovery(&path);
    let (admission, allow) = Admission::open(root.path()).unwrap();
    let mut review = Reviewer {
        store: &store,
        allow: &allow,
        admission,
        transport: &transport,
        remaining: 0,
    };
    let budget = review
        .check(
            REPO,
            "skills/tidy",
            &candidate("github", Value::Null, Value::Null, Value::Null),
        )
        .err()
        .unwrap()
        .diagnostic();
    assert_eq!(budget.0, REFUSED);
    assert!(budget.1.contains("request budget is spent"));
    assert!(transport.scripted.requests().is_empty());

    let refused = call(&env, &transport, &args);
    assert_eq!(refused.code, REFUSED);
    assert!(refused.stderr.contains("the local policy changed"));
    assert_eq!(transport.scripted.requests().len(), 1);
    assert!(!path.exists());
}

#[test]
#[ignore = "requires Git, Python 3.11+ and the pinned 1.7.14 source object"]
fn public_review_matches_pinned_source() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let root = tempfile::Builder::new()
        .prefix("skills-review-")
        .tempdir()
        .unwrap();
    let home = root.path().join("home");
    fs::create_dir(&home).unwrap();
    let files = json!({"LICENSE": license(), "skills/tidy/SKILL.md": SKILL,
        "skills/broken/SKILL.md": "# Missing front matter\n",
        "skills/supabase-postgres-best-practices/SKILL.md": SKILL,
        "fallback/SKILL.md": SKILL.replace("name: tidy", "name: fallback"),
        "skills/mismatch/SKILL.md": SKILL});
    fs::write(
        root.path().join("files.json"),
        serde_json::to_vec(&files).unwrap(),
    )
    .unwrap();
    let default_python = if cfg!(windows) { "python" } else { "python3" };
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| default_python.into());
    let setup = Command::new(python)
        .env_clear()
        .envs(host_tool_vars())
        .env("PYTHONPATH", workspace.join("crates/oah-cli"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("LOCALAPPDATA", home.join("local"))
        .env("TMPDIR", root.path())
        .env("TEMP", root.path())
        .env("TMP", root.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join("absent"))
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00+00:00")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00+00:00")
        .env("PYTHONUTF8", "1")
        .env("COLUMNS", "80")
        .args(["-S", "-B", "-m", "tests.skills_review_oracle"])
        .arg(root.path())
        .arg(&workspace)
        .current_dir(workspace.join("crates/oah-cli"))
        .output()
        .unwrap();
    assert!(
        setup.status.success(),
        "{}",
        String::from_utf8_lossy(&setup.stderr)
    );
    let project = root.path().join("project");
    let state = root.path().join("rust-state");
    let mut env = Env::new(&project)
        .unwrap()
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("OAH_STATE_DIR", &state);
    for (name, value) in host_tool_vars() {
        env.set(name, value);
    }
    let oracle: Value =
        serde_json::from_slice(&fs::read(root.path().join("oracle.json")).unwrap()).unwrap();
    let config = project.join(".oah/config.toml");
    let store = Store::project_discovery(&state);
    let import_review = |id: &str| {
        if store.review(id).unwrap().is_none() {
            let hex = id.strip_prefix("sha256:").unwrap();
            let relative = format!("skills/reviews/{}/{hex}.json", &hex[..2]);
            let target = state.join(&relative);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(root.path().join("oracle-state").join(&relative), target).unwrap();
        }
    };
    let mut ids = std::collections::BTreeMap::<String, String>::new();
    for row in oracle["rows"].as_array().unwrap() {
        let label = row["label"].as_str().unwrap();
        let transport = RecordingTransport::new();
        let commit = row["commit"].as_str().unwrap();
        if commit != "offline" {
            for repo in [REPO, "supabase/agent-skills"] {
                let mut recorded = Recorded::new(repo, commit);
                for (path, body) in files.as_object().unwrap() {
                    let mut body = body.as_str().unwrap().to_owned();
                    if row["label"] == "changed linked upstream"
                        || row["label"] == "stored update to changed upstream"
                    {
                        if path == "skills/tidy/SKILL.md" {
                            body.push_str("Second revision.\n");
                        }
                    }
                    recorded = recorded.file(path, body);
                }
                recorded.script(&transport);
            }
        }
        let args: Vec<_> = row["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect();
        if label == "unchanged link" {
            import_review(oracle["initial"].as_str().unwrap());
        }
        if label == "links budget" {
            for id in oracle["budget_ids"].as_array().unwrap() {
                import_review(id.as_str().unwrap());
            }
        }
        let mut native_args = args.clone();
        if args.first() == Some(&"--update")
            && let Some(id) = ids.get(args[1])
        {
            native_args[1] = id;
        }
        if let Some(policy) = row["policy"].as_str() {
            fs::write(&config, policy).unwrap();
        }
        let out = call(&env, &transport, &native_args);
        if label == "links budget" {
            assert_eq!(
                transport
                    .requests()
                    .iter()
                    .filter(|request| request.url.ends_with("/commits/HEAD"))
                    .count(),
                16
            );
        }
        if row["policy"].is_string() {
            fs::remove_file(&config).unwrap();
        }
        let result = &row["result"];
        assert_eq!(
            u64::from(out.code),
            result[0].as_u64().unwrap(),
            "{label}: {}",
            out.stderr
        );
        let mut expected_stdout = result[1].as_str().unwrap().to_owned();
        let mut expected_stderr = result[2].as_str().unwrap().to_owned();

        if args.contains(&"--json") && !expected_stdout.is_empty() {
            let mut expected: Value = serde_json::from_str(&expected_stdout).unwrap();
            let mut actual: Value = serde_json::from_str(&out.stdout).unwrap();
            if let Some(id) = expected["id"].as_str() {
                let actual_id = actual["id"].as_str().unwrap();
                let persisted = store.review(actual_id).unwrap().unwrap();
                assert_eq!(persisted.to_json(), actual, "{label} persistence");
                assert_eq!(persisted.content_id(), actual_id);
                assert!(
                    store
                        .snapshot(&persisted.source.snapshot)
                        .unwrap()
                        .is_some()
                );
                ids.insert(id.to_owned(), actual_id.to_owned());
                expected["id"] = Value::Null;
                actual["id"] = Value::Null;
                expected["checked_at"] = Value::Null;
                actual["checked_at"] = Value::Null;
            }
            if let (Some(expected), Some(actual)) =
                (expected["links"].get_mut(0), actual["links"].get_mut(0))
            {
                if label == "failed link with prior review" {
                    assert!(
                        expected["detail"]
                            .as_str()
                            .unwrap()
                            .starts_with("OAH_SKILL_REVIEW_FAILED(collector):")
                    );
                    assert!(
                        actual["detail"]
                            .as_str()
                            .unwrap()
                            .starts_with("OAH_SKILL_REVIEW_FAILED(collector):")
                    );
                    expected["detail"] = Value::Null;
                    actual["detail"] = Value::Null;
                }
                if expected["proposal"].is_object() {
                    ids.insert(
                        expected["proposal"]["review"].as_str().unwrap().to_owned(),
                        actual["proposal"]["review"].as_str().unwrap().to_owned(),
                    );
                    expected["proposal"]["review"] = Value::Null;
                    actual["proposal"]["review"] = Value::Null;
                }
            }
            assert_eq!(actual, expected, "{label}");
        } else {
            for (from, to) in &ids {
                expected_stdout = expected_stdout.replace(from, to);
            }
            assert_eq!(out.stdout, expected_stdout, "{label}");
        }
        for (from, to) in &ids {
            expected_stderr = expected_stderr.replace(from, to);
        }
        assert_eq!(out.stderr, expected_stderr, "{label}");
        println!("verified {label}");
    }
}
