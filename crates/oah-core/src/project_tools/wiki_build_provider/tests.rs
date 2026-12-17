use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::tasks::{CancelToken, NoProgress};

use super::*;

mod engine;
mod fixture;
use fixture::{Fixture, Server, files, json_file};

const NOTE: &str = "docs/wiki/first.md";
const UNINDEXED: &str = "docs/wiki/explicit-slug.md";
const TEXT: &str = "# First paragraph\n\nSecond paragraph.\n";
const SCENARIO_LIMIT: Duration = Duration::from_secs(12);

fn native(fixture: &Fixture, server: &Server) -> (Value, Duration) {
    let cancel = CancelToken::new();
    let env = fixture
        .env
        .clone()
        .with("OPENAI_API_KEY", "fixture-secret")
        .with("HTTP_PROXY", "http://127.0.0.1:1")
        .with("GIT_DIR", &fixture.previous);
    let ctx = Ctx {
        env: &env,
        ..fixture.session.ctx(&cancel, &NoProgress)
    };
    let device = WikiIndexDevice {
        gbrain: fixture.program.to_str().unwrap().to_owned(),
        bun_entry: String::new(),
        ollama_port: server.port,
    };
    let sync_timeout = if fs::read_to_string(fixture.generation.join("mode")).unwrap() == "timeout"
    {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(8)
    };
    let qualify = || {
        Qualification::check(
            &ctx,
            &fixture.index,
            &fixture.root,
            LocalSetup {
                device: &device,
                model: "bge-m3",
                dimensions: Some(3),
                timeouts: Timeouts {
                    sync: sync_timeout,
                    ..Timeouts::default()
                },
            },
            Instant::now() + SCENARIO_LIMIT,
        )
        .unwrap()
    };
    let qualification = qualify();
    let provider = Provider::bind(&ctx, &fixture.prepared, &qualification).unwrap();
    let started = Instant::now();
    if let Err(refusal) = provider.initialize() {
        assert_eq!(
            refusal,
            Refusal {
                phase: Phase::Brain,
                reason: Reason::LocalConfig
            }
        );
        return (
            json!({"refusal": {"phase": "brain", "code": refusal.code()}}),
            started.elapsed(),
        );
    }
    let commit = match provider.sync() {
        Ok(commit) => commit,
        Err(refusal) => {
            assert_eq!(
                refusal,
                Refusal {
                    phase: Phase::Sync,
                    reason: Reason::Timeout
                }
            );
            return (
                json!({"refusal": {"phase": "sync", "code": refusal.code()}}),
                started.elapsed(),
            );
        }
    };
    let mut stopped_rounds = 0;
    let refusal = provider
        .embed(|| {
            stopped_rounds += 1;
            Ok::<(), Refusal>(())
        })
        .unwrap_err();
    assert_eq!(
        refusal,
        Refusal {
            phase: Phase::Embed,
            reason: Reason::ToolExit(Some(1))
        }
    );
    let partial = json_file(&fixture.generation.join("home/.gbrain/state.json"));
    assert_eq!(partial["embedded"], json!(["# First paragraph"]));
    assert_eq!(partial["stale"], json!(["Second paragraph."]));
    let retry = qualify();
    let resumed = Provider::bind(&ctx, &fixture.prepared, &retry).unwrap();
    assert_eq!(provider.model(), resumed.model());
    let mut resumed_rounds = 0;
    resumed
        .embed(|| {
            resumed_rounds += 1;
            Ok::<(), Refusal>(())
        })
        .unwrap();
    let verified = resumed.verify().unwrap();
    let model = resumed.model();
    (
        json!({
            "refusal": {"phase": "embed", "code": refusal.code()},
            "stopped_rounds": stopped_rounds, "resumed_rounds": resumed_rounds,
            "verified": verified, "version": resumed.version().unwrap(), "commit": commit,
            "model": { "name": model.model.name, "resolved": model.model.resolved, "digest": model.model.digest,
                       "dimensions": model.dimensions },
        }),
        started.elapsed(),
    )
}

#[test]
fn resumes_the_native_provider_in_the_same_generation() {
    let fixture = Fixture::new("retry", "python3");
    let preserved = fixture.preserved();
    let server = Server::start(&fixture, "native");
    let (result, elapsed) = native(&fixture, &server);
    assert_eq!(
        result,
        json!({
            "refusal": {"phase": "embed", "code": "OAH_WIKI_INDEX_INCOMPLETE"},
            "stopped_rounds": 1, "resumed_rounds": 2,
            "verified": {"pages": 1, "chunks": 2, "embedded": 2, "unindexed": {"count": 1, "paths": [UNINDEXED]}},
            "version": "gbrain 0.0.0-fixture", "commit": fixture.prepared.manifest()["mirror_commit"],
            "model": {"name": "bge-m3", "resolved": "bge-m3:latest", "digest": "79".repeat(32), "dimensions": 3},
        })
    );
    assert!(
        elapsed < SCENARIO_LIMIT,
        "provider completion took {elapsed:?}"
    );
    let traffic = server.traffic();
    let embedding: Vec<_> = traffic
        .iter()
        .filter(|row| row["path"] == "/v1/embeddings")
        .map(|row| {
            (
                row["body"]["input"][0].as_str().unwrap(),
                row["status"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        embedding,
        [
            ("# First paragraph", 200),
            ("Second paragraph.", 503),
            ("Second paragraph.", 200)
        ]
    );
    fixture.check_mirror_input(&fixture.generation);
    assert_eq!(fixture.preserved(), preserved);
}

#[test]
fn cancellation_after_an_embedding_round_preserves_progress() {
    let fixture = Fixture::new("retry", "python3");
    let preserved = fixture.preserved();
    let server = Server::start(&fixture, "native");
    let cancel = CancelToken::new();
    let ctx = fixture.session.ctx(&cancel, &NoProgress);
    let device = WikiIndexDevice {
        gbrain: fixture.program.to_str().unwrap().to_owned(),
        bun_entry: String::new(),
        ollama_port: server.port,
    };
    let qualification = Qualification::check(
        &ctx,
        &fixture.index,
        &fixture.root,
        LocalSetup {
            device: &device,
            model: "bge-m3",
            dimensions: Some(3),
            timeouts: Timeouts::default(),
        },
        Instant::now() + SCENARIO_LIMIT,
    )
    .unwrap();
    let provider = Provider::bind(&ctx, &fixture.prepared, &qualification).unwrap();
    provider.initialize().unwrap();
    provider.sync().unwrap();
    let mut rounds = 0;
    let refusal = provider
        .embed(|| {
            rounds += 1;
            cancel.cancel();
            Ok::<(), Refusal>(())
        })
        .unwrap_err();

    assert_eq!(refusal.phase, Phase::Embed);
    assert_eq!(refusal.reason, Reason::Cancelled);
    assert_eq!(rounds, 1);
    let state = json_file(&fixture.generation.join("home/.gbrain/state.json"));
    assert_eq!(state["embedded"], json!(["# First paragraph"]));
    assert_eq!(state["stale"], json!(["Second paragraph."]));
    assert_eq!(
        server
            .traffic()
            .iter()
            .filter(|row| row["path"] == "/v1/embeddings")
            .count(),
        1
    );
    assert_eq!(fixture.preserved(), preserved);
}

#[test]
fn refuses_database_config_that_leaves_the_private_home() {
    let fixture = Fixture::new("unsafe", "python3");
    let preserved = fixture.preserved();
    let server = Server::start(&fixture, "native");
    let (result, _) = native(&fixture, &server);
    assert_eq!(
        result,
        json!({"refusal": {"phase": "brain", "code": "OAH_WIKI_INDEX_NOT_LOCAL"}})
    );
    assert_eq!(fixture.calls(&fixture.generation).len(), 1);
    assert_eq!(fixture.preserved(), preserved);
}

#[test]
fn stops_a_timed_out_sync_before_starting_embedding() {
    let fixture = Fixture::new("timeout", "python3");
    let preserved = fixture.preserved();
    let server = Server::start(&fixture, "native");
    let (result, elapsed) = native(&fixture, &server);
    assert_eq!(
        result,
        json!({"refusal": {"phase": "sync", "code": "OAH_WIKI_INDEX_INCOMPLETE"}})
    );
    assert!(
        elapsed < SCENARIO_LIMIT,
        "deadline did not stop sync: {elapsed:?}"
    );
    assert_eq!(
        fixture.calls(&fixture.generation).last().unwrap()["args"][0],
        "sync"
    );
    assert!(!fixture.generation.join("work/late-write").exists());
    assert_eq!(fixture.preserved(), preserved);
}

#[test]
#[ignore = "requires CPython 3.14.4 and the published OAH_WIKI_SNAPSHOT_ORACLE checkout"]
fn matches_released_provider_requests_results_and_file_effects() {
    let checkout = PathBuf::from(std::env::var_os("OAH_WIKI_SNAPSHOT_ORACLE").unwrap());
    for mode in ["retry", "unsafe", "timeout"] {
        let fixture = Fixture::new(mode, "python3.14");
        let reference = fixture.generation.with_file_name("g-reference");
        let preserved = fixture.preserved();
        let server = Server::start(&fixture, "native");
        let (result, elapsed) = native(&fixture, &server);
        let absolute_effects = effects(&fixture.generation);
        assert_eq!(fixture.preserved(), preserved);
        let released_server = Server::start(&fixture, "released");
        let (expected, released_elapsed) = fixture.replay(&checkout, &reference, &released_server);
        assert_eq!(result, expected, "{mode} result");
        assert_eq!(
            server.traffic(),
            released_server.traffic(),
            "{mode} Ollama traffic"
        );
        let normalize = |data: Value, generation: &Path, port| {
            serde_json::from_str::<Value>(
                &data
                    .to_string()
                    .replace(generation.to_str().unwrap(), "<generation>")
                    .replace(&format!("http://127.0.0.1:{port}"), "<ollama>"),
            )
            .unwrap()
        };
        assert_eq!(
            normalize(
                json!(fixture.calls(&fixture.generation)),
                &fixture.generation,
                server.port
            ),
            normalize(
                json!(fixture.calls(&reference)),
                &reference,
                released_server.port
            ),
            "{mode} CLI traffic"
        );
        assert_eq!(
            absolute_effects,
            effects(&fixture.generation),
            "{mode} native generation changed during replay"
        );
        assert_eq!(absolute_effects, effects(&reference), "{mode} file effects");
        assert_eq!(
            files(&fixture.generation.join("mirror")),
            files(&reference.join("mirror")),
            "{mode} mirror"
        );
        assert_eq!(fixture.preserved(), preserved);
        assert!(
            elapsed < SCENARIO_LIMIT && released_elapsed < SCENARIO_LIMIT,
            "{mode}: native {elapsed:?}, released {released_elapsed:?}"
        );
        eprintln!(
            "1.7.14 {mode}: {} gbrain calls, {} loopback exchanges, native {elapsed:?}, released {released_elapsed:?}",
            fixture.calls(&reference).len(),
            server.traffic().len()
        );
    }
}

fn effects(generation: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    assert_eq!(fs::read_dir(generation.join("tmp")).unwrap().count(), 0);
    files(generation)
        .into_iter()
        .filter_map(|(path, bytes)| {
            if path.starts_with("mirror") || path == Path::new("work/calls.jsonl") {
                return None;
            }
            let bytes = String::from_utf8(bytes)
                .unwrap()
                .replace(generation.to_str().unwrap(), "<generation>");
            Some((path, bytes.into_bytes()))
        })
        .collect()
}
