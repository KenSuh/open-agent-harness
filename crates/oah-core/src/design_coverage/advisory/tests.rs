use std::fs;
use std::process::Command;
use std::sync::Arc;

use super::*;
use crate::app::Session;
use crate::lease_document::{
    DesignRevisionCommand, DesignRevisionRequest, write_design_project, write_design_revision,
};
use crate::net::{RecordingTransport, Response};
use crate::paths::{Env, canonical_folder, find_git, locate_project};
use crate::tasks::{CancelToken, NoProgress};

#[test]
fn design_stage_uses_only_a_current_permitted_excerpt_and_a_decisive_reply() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let state = dir.path().join("state");
    let home = dir.path().join("home");
    fs::create_dir_all(root.join("docs/wiki")).unwrap();
    fs::create_dir(&home).unwrap();
    let root = canonical_folder(&root).unwrap();
    let mut env = Env::new(&root)
        .unwrap()
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("OAH_HOME", home.join(".oah"))
        .with("OAH_STATE_DIR", &state)
        .with("GIT_CONFIG_NOSYSTEM", "1")
        .with("GIT_ALLOW_PROTOCOL", "file")
        .with("TYPESAFE_API_KEY", "fixture-only");
    for name in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(name) {
            env.set(name, value);
        }
    }
    let git = find_git(&env).unwrap();
    for args in [
        ["init", "-qb", "main"].as_slice(),
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "Fixture",
        ],
    ] {
        let output = Command::new(&git)
            .env_clear()
            .envs(env.vars())
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::write(
        root.join("docs/wiki/index.md"),
        include_str!("../../../../../src/oah/templates/wiki/index.md"),
    )
    .unwrap();
    fs::write(
        root.join("docs/wiki/log.md"),
        include_str!("../../../../../src/oah/templates/wiki/log.md")
            .replace("{{date}}", "2026-01-01"),
    )
    .unwrap();
    let project = locate_project(&env, &root).unwrap();
    write_design_project(&env, &project, "sample", "Fixture", Some("add"), false).unwrap();
    let text = format!("{}🧪 omitted after the UTF-8 limit\n", "가".repeat(1365));
    write_design_revision(
        &env,
        &project,
        DesignRevisionRequest {
            project: "sample",
            design: "plan",
            reason: "Fixture",
            event: Some("new"),
            command: DesignRevisionCommand::New {
                title: "Fixture design",
                file: "-",
                parts: vec![],
            },
        },
        text.as_bytes(),
    )
    .unwrap();
    let config = root.join(".oah/config.toml");
    let configure = |send, cache_hours| {
        fs::write(&config, format!(
        "[rerank]\nenabled=true\nprovider='typesafe'\n[rerank.judgement]\nenabled=true\nsend_design_text={send}\ncache_hours={cache_hours}\n"
    )).unwrap()
    };
    let transport = Arc::new(RecordingTransport::new());
    let session = Session::with_transport(env, transport.clone());
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let options = BTreeMap::from([("o0".into(), "data"), ("o1".into(), "quality")]);
    let run = |text: &str| {
        read_design_context(ctx.env, &root, &state, "sample", "plan", |context| {
            let (info, _) = context.current_snapshot();
            advise_stage(&ctx, &root, &state, info, text, &options, |_| {}).unwrap()
        })
        .unwrap()
    };
    configure(false, 24);
    assert_eq!(run(&text).status, "unused(design-text-off)");
    configure(true, 24);
    assert_eq!(
        run("Fixture contact owner@example.invalid").status,
        "unused(secret)"
    );
    assert_eq!(run("A stale snapshot").status, "unused(admission)");
    assert!(transport.requests().is_empty());

    let mut response = json!({"model": "jev-1.2.3", "answers": {
        "choice": {"type": "choice", "choice": "o1", "confidence": 0.9, "probabilities": {"o0": 0.1, "o1": 0.9}},
        "fits": {"type": "noul", "noul": 0.9}
    }});
    transport.answer(jev_probe::URL, Response::new(200, response.to_string()));
    let advice = run(&text);
    assert_eq!(advice.status, "used");
    assert!(advice.applied);
    assert_eq!(advice.choice.as_deref(), Some("o1"));
    let requests = transport.requests();
    let [request] = requests.as_slice() else {
        panic!("expected one provider request")
    };
    let payload: Value = serde_json::from_slice(request.body().unwrap()).unwrap();
    assert_eq!(
        payload["state"]["fields"],
        json!({"o0:stage": "data", "o1:stage": "quality", "context": "가".repeat(1365)})
    );
    assert_eq!(payload["questions"]["choice"]["type"], "choice");
    assert_eq!(payload["questions"]["fits"]["type"], "noul");
    assert!(state.join("rerank/judgements/notice-design.json").is_file());
    let cached = run(&text);
    assert_eq!(cached.status, "used(cache)");
    assert_eq!(cached.choice.as_deref(), Some("o1"));
    assert!(cached.applied);
    assert_eq!(transport.requests().len(), 1);
    let cache_file = fs::read_dir(state.join("rerank/judgements"))
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.file_type().unwrap().is_dir())
        .unwrap();
    let cache_file = fs::read_dir(cache_file.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let record: Value = serde_json::from_slice(&fs::read(&cache_file).unwrap()).unwrap();
    assert_eq!(
        record["identity"]["request_digest"],
        "sha256:18520101be83a5f5e8a0df0539b5219b277c6cdc99014b9442df08f6dab0c4c8"
    );
    assert_eq!(
        cache_file.file_stem().unwrap().to_str(),
        Some(&digest(&record["identity"])[7..])
    );

    configure(true, 0);
    response["answers"]["fits"]["noul"] = json!(0.2);
    transport.answer(jev_probe::URL, Response::new(200, response.to_string()));
    let advice = run(&text);
    assert_eq!(advice.status, "used");
    assert_eq!(advice.reason.as_deref(), Some("no-match"));
    assert!(!advice.applied);

    response["answers"]["choice"]["choice"] = json!("quality");
    transport.answer(jev_probe::URL, Response::new(200, response.to_string()));
    assert_eq!(run(&text).status, "unused(error:bad-response)");
    let mut outcomes = fs::read_dir(state.join("skills/attempts"))
        .unwrap()
        .map(|entry| {
            let attempt: Value =
                serde_json::from_slice(&fs::read(entry.unwrap().path()).unwrap()).unwrap();
            assert_eq!(attempt["requests"][0]["requests"], 1);
            assert!(
                attempt["requests"][0]["input_digest"]
                    .as_str()
                    .unwrap()
                    .starts_with("sha256:")
            );
            assert!(
                !attempt
                    .to_string()
                    .contains("omitted after the UTF-8 limit")
            );
            attempt["requests"][0]["state"].as_str().unwrap().to_owned()
        })
        .collect::<Vec<_>>();
    outcomes.sort_unstable();
    assert_eq!(outcomes, ["failed", "returned", "returned"]);
}
