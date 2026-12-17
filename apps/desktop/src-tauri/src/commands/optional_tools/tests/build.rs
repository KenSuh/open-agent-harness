use super::search_fixture::Fixture;
use super::search_ipc::Ipc;
use super::*;

fn action(ipc: &Ipc, id: &str, action: &str) -> Result<Value, Value> {
    ipc.call(
        "start_wiki_index",
        json!({"req": {"project_id": id, "input": {"action": action}}, "onEvent": "__CHANNEL__:2"}),
    )
}

fn reply(ipc: &Ipc, name: &str) -> Value {
    assert!(action(ipc, &ipc.id, name).unwrap().is_string());
    for done in 0..=2 {
        assert_eq!(
            ipc.event(),
            json!({"event": "progress", "data": {"phase": "wiki-index", "done": done, "total": 2}})
        );
    }
    let event = ipc.event();
    assert_eq!(event["event"], "done", "{event}");
    assert_eq!(event["data"]["project_id"], ipc.id);
    assert_eq!(event["data"]["action"], name);
    event["data"].clone()
}

fn device(fixture: &Fixture, program: &Path, entry: &Path) {
    fs::write(
        fixture.oah.join("settings.toml"),
        format!(
            "[wiki_index]\ngbrain = {}\nbun_entry = {}\nollama_port = {}\n",
            json!(program),
            json!(entry),
            fixture.port
        ),
    )
    .unwrap();
}

#[test]
fn desktop_build_reports_missing_local_tools_and_refuses_a_stale_project_id() {
    let fixture = Fixture::new("build-missing", 1, WikiFixturePlacement::AmbientTemp);
    let missing = fixture.area.0.join("not-installed").with_extension("exe");
    device(&fixture, &missing, Path::new(""));
    let ipc = Ipc::open(&fixture);
    assert_eq!(
        action(&ipc, "wrong-selection", "build").unwrap_err()["code"],
        "OAH_PROJECT_CHANGED"
    );
    assert_eq!(
        reply(&ipc, "build"),
        json!({"project_id": ipc.id, "action": "build", "ok": false, "state": "not_built",
            "code": "OAH_WIKI_INDEX_TOOL_MISSING",
            "message": "The gbrain executable was not found. Check your device's PATH."})
    );
    let index = fixture.index(&ipc.id);
    for path in ["current.json", "pending.json", "generations"] {
        assert!(!index.join(path).exists());
    }
}

mod published {
    use super::super::probe::{OllamaFixture, Serve};
    use super::*;
    use std::time::Instant;

    const MODEL: &str = "bge-m3:latest";
    const NOTE: &str = "build-wiki/launch.md";
    const TEXT: &str =
        "Launch readiness requires a signed release checklist and an offline backup.";

    fn example(label: &str, port: u16) -> Fixture {
        let fixture = Fixture::new(label, port, WikiFixturePlacement::Private);
        fs::create_dir(fixture.root.join("build-wiki")).unwrap();
        fs::write(fixture.root.join(NOTE), format!("{TEXT}\n")).unwrap();
        fs::write(fixture.root.join("build-wiki/skip.md"), "Excluded note.\n").unwrap();
        fs::write(
            fixture.root.join(".oah/config.toml"),
            "[wiki]\ndir = 'build-wiki'\n[project_tools.wiki_index]\nexclude = ['skip.md']\n",
        )
        .unwrap();
        git(&fixture.root, &["add", "--", "build-wiki"]);
        git(&fixture.root, &["commit", "-qm", "Build example"]);
        fixture
    }

    fn check_build(ipc: &Ipc, fixture: &Fixture, dimensions: u32) -> PathBuf {
        let project = inventory(&fixture.root);
        let commit = git(&fixture.root, &["rev-parse", "HEAD"]);
        let first = reply(ipc, "build");
        assert_eq!(
            first,
            json!({"project_id": ipc.id, "action": "build", "ok": true,
            "state": "ready", "source": {"commit": commit, "notes": 1},
            "model": {"name": MODEL, "dimensions": dimensions}})
        );
        let mut status = first.clone();
        status["action"] = json!("status");
        assert_eq!(reply(ipc, "status"), status);
        let index = fixture.index(&ipc.id);
        let current: Value =
            serde_json::from_slice(&fs::read(index.join("current.json")).unwrap()).unwrap();
        let generation = index
            .join("generations")
            .join(current["generation"].as_str().unwrap());
        assert_eq!(current["commit"], commit);
        assert_eq!(current["exclude"], json!(["skip.md"]));
        assert_eq!(current["files"], 1);
        assert_eq!(current["model"]["name"], MODEL);
        assert_eq!(current["model"]["dimensions"], dimensions);
        let manifest: Value =
            serde_json::from_slice(&fs::read(generation.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["digest"], current["manifest_digest"]);
        assert_eq!(manifest["source"]["commit"], commit);
        assert_eq!(manifest["source"]["wiki_dir"], "build-wiki");
        let entries = manifest["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["path"], NOTE);
        let blob = git(&fixture.root, &["rev-parse", &format!("HEAD:{NOTE}")]);
        assert_eq!(entries[0]["oid"], blob);
        assert!(generation.join("home/.gbrain/brain.pglite").is_dir());
        assert!(!index.join("pending.json").exists());
        let before = inventory(&index);
        assert_eq!(reply(ipc, "build"), first);
        assert_eq!(inventory(&index), before);
        assert!(
            ipc.start(&ipc.id, "signed release checklist")
                .unwrap()
                .is_string()
        );
        let search = ipc.terminal();
        assert_eq!(search["event"], "done", "{search}");
        assert_eq!(search["data"]["mode"], "semantic", "{search}");
        assert_eq!(search["data"]["source"]["commit"], commit, "{search}");
        assert_eq!(search["data"]["results"][0]["file"], NOTE, "{search}");
        assert_eq!(search["data"]["results"][0]["line"], 1, "{search}");
        assert_eq!(inventory(&fixture.root), project);
        index
    }

    #[test]
    fn desktop_build_publishes_reuses_and_guards_the_current_index() {
        #[cfg(windows)]
        if fixture_owner::ran_in_user_owned_child() {
            return;
        }

        let server = OllamaFixture::start(Serve::Build, MODEL, MODEL);
        let fixture = example("build-guard", server.port);
        let gate = fixture.area.0.join("version-gate");
        let marker = gate.with_extension("ready");
        let source = fixture.area.0.join("build-provider.rs");
        let provider = source.with_extension(std::env::consts::EXE_EXTENSION);
        fs::write(&source, include_str!("build_provider.rs")).unwrap();
        let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let output = Command::new(compiler)
            .args(["--edition", "2024"])
            .arg(&source)
            .arg("-o")
            .arg(&provider)
            .output()
            .unwrap();
        assert!(output.status.success(), "rustc build provider: {output:?}");
        device(&fixture, &provider, Path::new(""));
        let ipc = Ipc::open(&fixture);
        let index = check_build(&ipc, &fixture, 3);
        let current = fs::read(index.join("current.json")).unwrap();
        fs::write(
            fixture.root.join(NOTE),
            format!("{TEXT} Then verify the backup.\n"),
        )
        .unwrap();
        git(&fixture.root, &["commit", "-qam", "Build a new snapshot"]);
        let config = fixture.root.join(".oah/config.toml");
        let config_before = fs::read(&config).unwrap();
        let device_file = fixture.oah.join("settings.toml");
        let device_before = fs::read(&device_file).unwrap();
        let next_project = fixture.area.0.join("other-project");
        let missing = fixture.area.0.join("missing").with_extension("exe");
        fs::create_dir(&next_project).unwrap();
        git(&next_project, &["init", "-q"]);

        for change in ["cancel", "project", "config", "device"] {
            fs::write(&gate, b"").unwrap();
            let task = action(&ipc, &ipc.id, "build").unwrap();
            let start = Instant::now();
            while !marker.exists() {
                assert!(
                    start.elapsed() < Duration::from_secs(15),
                    "Build did not reach {change} gate"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            match change {
                "cancel" => {
                    ipc.call("task_cancel", json!({"req": {"id": task}}))
                        .unwrap();
                }
                "project" => {
                    ipc.shell
                        .call(|ctx| app::project_open(ctx, &next_project))
                        .unwrap();
                    let reopened = ipc
                        .shell
                        .call(|ctx| app::project_open(ctx, &fixture.root))
                        .unwrap();
                    assert_eq!(reopened.id, ipc.id);
                }
                "config" => fs::write(&config, b"[wiki]\ndir = 'docs/wiki'\n").unwrap(),
                "device" => device(&fixture, &missing, Path::new("")),
                _ => unreachable!(),
            }
            fs::remove_file(&gate).unwrap();
            let event = ipc.terminal();
            if change == "cancel" {
                assert_eq!(event, json!({"event": "cancelled"}));
            } else {
                assert_eq!(event["event"], "failed", "{event}");
                assert_eq!(
                    event["data"]["code"],
                    if change == "project" {
                        "OAH_PROJECT_CHANGED"
                    } else {
                        "OAH_CONFIG_CHANGED"
                    }
                );
            }
            assert_eq!(fs::read(index.join("current.json")).unwrap(), current);
            let pending: Value =
                serde_json::from_slice(&fs::read(index.join("pending.json")).unwrap()).unwrap();
            assert_eq!(pending["phase"], "verify");
            fs::write(&config, &config_before).unwrap();
            fs::write(&device_file, &device_before).unwrap();
            fs::remove_file(&marker).unwrap();
        }
        let next = reply(&ipc, "build");
        assert_eq!(next["state"], "ready");
        assert_ne!(fs::read(index.join("current.json")).unwrap(), current);
        assert!(!index.join("pending.json").exists());
        let requests = server.finish();
        assert_eq!(
            requests
                .iter()
                .filter(|request| *request == "POST /v1/embeddings")
                .count(),
            2,
            "only the original and updated snapshots need embedding: {requests:?}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires already installed local Bun, gbrain and Ollama with bge-m3"]
    fn desktop_build_and_search_with_local_tools() {
        let bun = PathBuf::from(std::env::var_os("OAH_WIKI_SMOKE_BUN").unwrap());
        let entry = PathBuf::from(std::env::var_os("OAH_WIKI_SMOKE_GBRAIN").unwrap());
        let fixture = example("build-local", 11500);
        device(&fixture, &bun, &entry);
        let mut ipc = Ipc::open(&fixture);
        ipc.event_timeout = Duration::from_secs(150);
        check_build(&ipc, &fixture, 1024);
    }
}
