use std::fs::File;
use std::process::Command;

use crate::paths::folder_id;
use crate::project_tools::wiki_build::{self, CheckedState, Outcome, Phase, Progress, Request};
use crate::project_tools::wiki_build_lock;
use crate::project_tools::wiki_build_plan::publication::tests::ORACLE;
use crate::project_tools::wiki_state::open_state;
use crate::project_tools::wiki_state_acquisition::acquire_from_owned_state;

use super::*;

struct BuildFixture {
    fixture: Fixture,
    state: PathBuf,
    index: PathBuf,
    id: String,
}

impl BuildFixture {
    fn new() -> Self {
        let fixture = Fixture::new("retry", "python3");
        let state = fixture.path.join("state-never-used");
        let wiki = state.join("wiki-index");
        let id = folder_id(&fixture.root);
        let index = wiki.join(&id);
        use std::os::unix::fs::DirBuilderExt;
        for folder in [&state, &wiki, &index] {
            fs::DirBuilder::new().mode(0o700).create(folder).unwrap();
        }
        Self {
            fixture,
            state,
            index,
            id,
        }
    }

    fn root(&self) -> File {
        open_state(&self.state).unwrap()
    }

    fn device(&self, server: &Server) -> WikiIndexDevice {
        WikiIndexDevice {
            gbrain: self.fixture.program.to_str().unwrap().to_owned(),
            bun_entry: String::new(),
            ollama_port: server.port,
        }
    }

    fn build(
        &self,
        device: &WikiIndexDevice,
        dimensions: usize,
        rebuild: bool,
        cancel: &CancelToken,
        deadline: Instant,
        progress: impl FnMut(Progress<'_>),
    ) -> Result<Outcome, wiki_build::Error> {
        let ctx = self.fixture.session.ctx(cancel, &NoProgress);
        wiki_build::run(
            &ctx,
            CheckedState {
                root: &self.root(),
                index_path: &self.index,
                index_id: &self.id,
            },
            Request {
                project_id: &self.id,
                wiki_dir: "docs/wiki",
                exclude: &[],
                commit: None,
                rebuild,
                device,
                model: "bge-m3",
                dimensions: Some(dimensions),
                deadline,
            },
            || Ok(()),
            progress,
        )
    }

    fn compare_reader(&self, expected: &str) {
        let output = Command::new("python3.14")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .args(["-I", "-S", "-B", "-c", ORACLE])
            .arg(self.fixture.path.join("release.zip"))
            .arg(&self.fixture.root)
            .arg(&self.state)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let summary: Value = serde_json::from_slice(&output.stdout).unwrap();
        let (active, pending) = acquire_from_owned_state(&self.root(), &self.id)
            .unwrap()
            .handoff()
            .unwrap()
            .record_views()
            .unwrap();
        assert_eq!(summary["state"], expected);
        assert_eq!(summary["active"], json!(active));
        assert_eq!(summary["pending"], json!(pending));
    }
}

fn exercise_engine(check_reader: impl Fn(&BuildFixture, &str)) {
    let f = BuildFixture::new();
    let old_fixture_state = files(&f.fixture.index);
    let source = files(&f.fixture.root);
    let server = Server::start(&f.fixture, "engine");
    let device = f.device(&server);
    let cancel = CancelToken::new();
    let pending = f.index.join("pending.json");
    let current = f.index.join("current.json");
    let deadline = || Instant::now() + SCENARIO_LIMIT;
    let mut phases = Vec::new();
    let mut note = |progress: Progress<'_>| {
        let record = json_file(&pending);
        assert_eq!(record["phase"], json!(progress.phase));
        assert_eq!(record["done"], json!(progress.done));
        assert_eq!(record["generation"], progress.generation);
        phases.push(progress.phase);
    };
    let error = f
        .build(&device, 3, false, &cancel, deadline(), &mut note)
        .unwrap_err();
    assert_eq!(error.code, "OAH_WIKI_INDEX_INCOMPLETE");
    assert!(!error.current_unconfirmed && !error.journal_unconfirmed);
    assert!(!current.exists());
    let stopped = json_file(&pending);
    assert_eq!(stopped["attempts"], 1);
    assert_eq!(stopped["error"]["code"], error.code);
    let generation = stopped["generation"].as_str().unwrap();
    let folder = f.index.join("generations").join(generation);
    let manifest = fs::read(folder.join("manifest.json")).unwrap();
    let partial = json_file(&folder.join("home/.gbrain/state.json"));
    assert_eq!(partial["embedded"], json!(["# First paragraph"]));
    assert_eq!(partial["stale"], json!(["Second paragraph."]));
    check_reader(&f, "incomplete");

    let before = f.fixture.calls(&folder).len();
    let resumed = f
        .build(&device, 3, false, &cancel, deadline(), &mut note)
        .unwrap();
    assert!(resumed.changed && resumed.resumed && !resumed.cleanup_unconfirmed);
    assert_eq!(resumed.generation, generation);
    assert_eq!(fs::read(folder.join("manifest.json")).unwrap(), manifest);
    assert_eq!(
        f.fixture.calls(&folder)[before..]
            .iter()
            .map(|row| row["args"][0].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["embed", "embed", "stats", "list", "--version"]
    );
    assert_eq!(
        phases,
        [
            Phase::Mirror,
            Phase::Brain,
            Phase::Sync,
            Phase::Embed,
            Phase::Embed,
            Phase::Embed,
            Phase::Embed,
            Phase::Embed,
            Phase::Verify
        ]
    );
    assert!(!pending.exists());
    let active = json_file(&current);
    assert_eq!(active["generation"], generation);
    assert_eq!(active["chunks"], 2);
    assert_eq!(
        active["unindexed"],
        json!({"count": 1, "paths": [UNINDEXED]})
    );
    check_reader(&f, "built");

    let preserved = fs::read(&current).unwrap();
    let reused = f
        .build(&device, 3, false, &cancel, deadline(), |_| {
            panic!("reuse publishes no progress")
        })
        .unwrap();
    assert!(!reused.changed && !reused.resumed);
    assert_eq!(reused.generation, generation);
    assert_eq!(fs::read(&current).unwrap(), preserved);

    let error = f
        .build(&device, 3, true, &cancel, deadline(), |progress| {
            if progress.phase == Phase::Brain {
                let home = f
                    .index
                    .join("generations")
                    .join(progress.generation)
                    .join("home");
                fs::remove_dir(&home).unwrap();
                cancel.cancel();
            }
        })
        .unwrap_err();
    assert_eq!(error.code, "OAH_PROJECT_TOOLS_CANCELLED");
    assert_eq!(fs::read(&current).unwrap(), preserved);
    let stopped = json_file(&pending);
    assert_ne!(stopped["generation"], generation);
    assert_eq!(stopped["error"]["code"], error.code);
    assert_eq!(stopped["phase"], "brain");
    check_reader(&f, "built");

    let cancel = CancelToken::new();
    let error = f
        .build(&device, 3, true, &cancel, deadline(), |progress| {
            if progress.phase == Phase::Verify {
                let ctx = f.fixture.session.ctx(&cancel, &NoProgress);
                crate::app::project_open(&ctx, &f.fixture.root).unwrap();
            }
        })
        .unwrap_err();
    assert_eq!(error.code, crate::error::codes::PROJECT_CHANGED);
    assert_eq!(fs::read(&current).unwrap(), preserved);

    let rebuilt = f
        .build(&device, 3, true, &cancel, deadline(), |_| {})
        .unwrap();
    assert!(rebuilt.changed && rebuilt.resumed && !rebuilt.cleanup_unconfirmed);
    assert_eq!(json_file(&current)["generation"], rebuilt.generation);
    assert_eq!(fs::read(folder.join("manifest.json")).unwrap(), manifest);
    assert!(!pending.exists());
    check_reader(&f, "built");
    assert_eq!(files(&f.fixture.index), old_fixture_state);
    assert_eq!(files(&f.fixture.root), source);
}

#[test]
fn engine_resumes_across_calls_reuses_and_preserves_current_on_cancel() {
    exercise_engine(|_, _| {});
}

#[test]
#[ignore = "requires CPython 3.14.4 and the published 1.7.14 commit in local Git"]
fn engine_records_match_pinned_release_reader() {
    exercise_engine(BuildFixture::compare_reader);
}

#[test]
fn engine_checks_busy_lock_and_deadline_before_planning() {
    let f = BuildFixture::new();
    let server = Server::start(&f.fixture, "busy");
    let device = f.device(&server);
    let root = f.root();
    let guard = wiki_build_lock::acquire(&root, &f.id).unwrap();
    let cancel = CancelToken::new();
    let never = |_: Progress<'_>| panic!("no progress without an available lock and budget");
    let busy = f
        .build(
            &device,
            3,
            false,
            &cancel,
            Instant::now() + SCENARIO_LIMIT,
            never,
        )
        .unwrap_err();
    assert_eq!(busy.code, "OAH_WIKI_INDEX_BUSY");
    drop(guard);
    let expired = f
        .build(&device, 3, false, &cancel, Instant::now(), never)
        .unwrap_err();
    assert_eq!(expired.code, "OAH_PROJECT_TOOLS_TIMEOUT");
    assert!(!f.index.join("generations").exists());
    assert!(!f.index.join("pending.json").exists());
}

#[test]
#[ignore = "uses the explicitly selected local gbrain and Ollama on a disposable fixture"]
fn engine_smoke_with_local_provider() {
    let f = BuildFixture::new();
    let device = WikiIndexDevice {
        gbrain: std::env::var("OAH_WIKI_SMOKE_BUN").unwrap(),
        bun_entry: std::env::var("OAH_WIKI_SMOKE_GBRAIN").unwrap(),
        ollama_port: 11500,
    };
    let result = f
        .build(
            &device,
            1024,
            false,
            &CancelToken::new(),
            Instant::now() + Duration::from_secs(120),
            |progress| eprintln!("local provider phase: {:?}", progress.phase),
        )
        .unwrap();
    assert!(result.changed && !result.resumed && !result.cleanup_unconfirmed);
    f.compare_reader("built");
}
