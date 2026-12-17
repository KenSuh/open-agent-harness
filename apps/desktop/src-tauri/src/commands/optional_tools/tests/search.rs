use super::probe::{OllamaFixture, Serve};
use super::search_fixture::{Fixture, MODEL, QUERY, WIKI, mirror_name, note, passage};
use super::search_ipc::{Ipc, check_query_lock};
use super::*;
use std::io::Read;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Instant;

const MODEL_CHANGED: &str = "OAH_WIKI_INDEX_MODEL_CHANGED";
const NOT_BUILT: &str = "OAH_WIKI_INDEX_NOT_BUILT";
const NOT_LOCAL: &str = "OAH_WIKI_INDEX_NOT_LOCAL";
const STATE: &str = "OAH_WIKI_INDEX_STATE";
const TOOL_FAILED: &str = "OAH_WIKI_INDEX_TOOL_FAILED";

fn semantic_answer(fixture: &Fixture, state: &str) -> Value {
    let hits: Vec<_> = (0..20)
        .map(|i| {
            json!({"file": note(i), "title": format!("Indexed note {i:02}"),
        "line": 4, "heading": "Context", "snippet": passage(i)})
        })
        .collect();
    json!({"ok": true, "state": state, "mode": "semantic", "source": {"commit": fixture.commit}, "results": hits, "truncated": true})
}

fn text_answer(fixture: &Fixture, state: &str, code: &str, message: &str) -> Value {
    let mut reply = json!({"ok": true, "state": state, "mode": "text", "code": code, "message": message,
        "results": [{"file": format!("{WIKI}/working.md"), "title": "Working note", "line": 4,
            "heading": "Current", "snippet": "Launch budget is in the draft."}], "truncated": false});
    if state != "not_built" {
        reply["source"] = json!({"commit": fixture.commit});
    }
    reply
}

fn compare(fixture: &Fixture, checkout: Option<&Path>, model: &str, native: &Value) {
    if let Some(checkout) = checkout {
        let before = inventory(&fixture.area.0);
        assert_eq!(
            *native,
            reference(
                checkout,
                &fixture.env,
                &fixture.root,
                "search",
                &fixture.request(model)
            )
        );
        assert_eq!(
            before,
            inventory(&fixture.area.0),
            "1.7.14 Search changed the fixture"
        );
    }
}

#[test]
fn desktop_search_queries_saved_generations_and_falls_back_to_live_notes() {
    exercise(None);
}

#[test]
#[ignore = "requires CPython and the unchanged public 1.7.14 checkout"]
fn desktop_search_matches_the_public_1_7_14_runner() {
    assert!(std::env::var_os("OAH_WIKI_SEARCH_FORBID_RUNNER").is_some());
    let checkout = PathBuf::from(std::env::var_os(ORACLE_CHECKOUT).unwrap());
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), RELEASE);
    assert!(
        git(
            &checkout,
            &[
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--ignored=matching",
                "--",
                "src"
            ]
        )
        .is_empty()
    );
    exercise(Some(&checkout));
}

fn exercise(oracle: Option<&Path>) {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }

    if std::env::var_os("OAH_WIKI_SEARCH_FORBID_RUNNER").is_some() {
        assert_project_tools_sidecar_absent();
    }
    let provider = OllamaFixture::start(Serve::Ready, MODEL, MODEL);
    let mut fixture = Fixture::new(
        if oracle.is_some() { "oracle" } else { "parity" },
        provider.port,
        WikiFixturePlacement::Private,
    );
    #[cfg(windows)]
    if oracle.is_some() {
        fixture
            .env
            .set("OAH_HOME", fixture.oah.with_file_name(".OAH"));
    }
    let ipc = Ipc::open(&fixture);
    assert_eq!(
        ipc.start("wrong-selection", QUERY).unwrap_err()["code"],
        "OAH_PROJECT_CHANGED"
    );
    for invalid in ["  ", "a\nb", &"a".repeat(301)] {
        assert!(ipc.start(&ipc.id, invalid).unwrap().is_string());
        assert_eq!(ipc.terminal()["data"]["code"], "OAH_PROJECT_TOOLS_REQUEST");
    }
    let missing = ipc.result(&fixture);
    assert_eq!(
        missing,
        text_answer(
            &fixture,
            "not_built",
            NOT_BUILT,
            "Build the local index to search by meaning."
        )
    );
    compare(&fixture, oracle, "", &missing);

    let generation = fixture.seed(&ipc.id);
    fixture.configure("different-local-model");
    let mismatch = ipc.result(&fixture);
    assert_eq!(
        mismatch,
        text_answer(
            &fixture,
            "stale",
            MODEL_CHANGED,
            "Refresh the index for the current embedding model."
        )
    );
    compare(&fixture, oracle, "different-local-model", &mismatch);
    fixture.configure("");

    let ready = ipc.result(&fixture);
    assert_eq!(ready, semantic_answer(&fixture, "ready"));
    compare(&fixture, oracle, "", &ready);

    fs::write(
        fixture.root.join(note(0)),
        "# Rewritten\n\n## Current\nLaunch budget is current.\n",
    )
    .unwrap();
    git(&fixture.root, &["add", "--", &note(0)]);
    git(&fixture.root, &["commit", "-qm", "newer wiki text"]);
    let stale = ipc.result(&fixture);
    assert_eq!(stale, semantic_answer(&fixture, "stale"));
    compare(&fixture, oracle, "", &stale);

    let reply_path = generation.join("home/.gbrain/reply.json");
    let payload = fs::read_to_string(&reply_path).unwrap();
    fs::write(&reply_path, format!("a tool banner\n{payload}\n")).unwrap();
    let banner = ipc.result(&fixture);
    let mut live = text_answer(
        &fixture,
        "stale",
        TOOL_FAILED,
        "gbrain could not complete this action. Check your device's installation.",
    );
    live["results"].as_array_mut().unwrap().insert(
        0,
        json!({"file": note(0), "title": "Rewritten", "line": 4,
        "heading": "Current", "snippet": "Launch budget is current."}),
    );
    assert_eq!(banner, live);
    compare(&fixture, oracle, "", &stale);
    fs::write(&reply_path, payload).unwrap();

    fs::write(
        generation
            .join("mirror")
            .join(format!("{}.md", mirror_name(&note(0)))),
        "changed mirror bytes",
    )
    .unwrap();
    live["code"] = json!(STATE);
    live["message"] = json!("Check that your OAH state folder is accessible.");
    assert_eq!(ipc.result(&fixture), live);
    if let Some(checkout) = oracle {
        check_query_lock(&fixture, &ipc, checkout);
    }
    assert_tags(provider, if oracle.is_some() { 8 } else { 4 });

    let missing_model = OllamaFixture::start(Serve::MissingModel, MODEL, MODEL);
    fixture.port = missing_model.port;
    fixture.configure("");
    live["code"] = json!("OAH_WIKI_INDEX_MODEL_MISSING");
    live["message"] = json!("Choose an embedding model available in your local Ollama server.");
    assert_eq!(ipc.result(&fixture), live);
    compare(&fixture, oracle, "", &live);
    assert_tags(missing_model, if oracle.is_some() { 2 } else { 1 });

    let config = generation.join("home/.gbrain/config.json");
    fs::write(config, b"{\"engine\":\"postgres\"}").unwrap();
    let provider = OllamaFixture::start(Serve::Ready, MODEL, MODEL);
    fixture.port = provider.port;
    fixture.configure("");
    live["code"] = json!(NOT_LOCAL);
    live["message"] = json!("The local wiki index could not complete this action.");
    assert_eq!(ipc.result(&fixture), live);
    assert_tags(provider, 1);
}

fn assert_tags(provider: OllamaFixture, count: usize) {
    assert_eq!(provider.finish(), vec!["GET /api/tags"; count]);
}

#[test]
fn desktop_search_cancels_a_running_query_and_rechecks_the_selection() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }

    let provider = OllamaFixture::start(Serve::Ready, MODEL, MODEL);
    let fixture = Fixture::new("interrupted", provider.port, WikiFixturePlacement::Private);
    let ipc = Ipc::open(&fixture);
    let generation = fixture.seed(&ipc.id);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    fs::write(
        generation.join("home/.gbrain/rendezvous"),
        listener.local_addr().unwrap().to_string(),
    )
    .unwrap();
    let before = inventory(&fixture.area.0);

    let task = ipc.start(&ipc.id, QUERY).unwrap();
    let mut running = tool_started(&listener);
    ipc.call("task_cancel", json!({"req": {"id": task}}))
        .unwrap();
    assert_eq!(ipc.terminal(), json!({"event": "cancelled"}));
    match running.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        other => panic!("the cancelled tool still owns its connection: {other:?}"),
    }
    assert_eq!(before, inventory(&fixture.area.0));

    assert!(ipc.start(&ipc.id, QUERY).unwrap().is_string());
    let mut running = tool_started(&listener);
    let reopened = ipc
        .shell
        .call(|ctx| app::project_open(ctx, &fixture.root))
        .unwrap();
    assert_eq!(reopened.id, ipc.id);
    running.write_all(b"x").unwrap();
    let changed = ipc.terminal();
    assert_eq!(changed["event"], "failed", "{changed}");
    assert_eq!(changed["data"]["code"], "OAH_PROJECT_CHANGED");
    assert_eq!(before, inventory(&fixture.area.0));
    assert_tags(provider, 2);
}

fn tool_started(listener: &TcpListener) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                return stream;
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(error) => panic!("query tool did not reach its rendezvous: {error}"),
        }
    }
}
