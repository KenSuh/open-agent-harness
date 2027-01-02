use super::*;
use crate::net::{RecordingTransport, Response, check};
use crate::stored_models::catalog::{Entry, Model};
use std::time::{Duration, UNIX_EPOCH};

const KEY: &str = "synthetic-fixture-key";

fn time() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

fn epoch() -> String {
    let mut csv = "model,started_at,Status,mean_score,original_task_name\r\n".to_owned();
    for (name, mean) in [
        ("gpt-6-luna", "0.10"),
        ("gpt-6-sol", "0.50"),
        ("gpt-6-astra", "0.90"),
    ] {
        for task in crate::stored_models::epoch::TASKS.iter().take(3) {
            csv.push_str(&format!(
                "{name}_max,2026-12-01T00:00:00Z,Success,{mean},\"{task}\"\r\n"
            ));
        }
    }
    csv.push_str("gpt-6-luna_max,2026-12-01T01:00:00+00:00,Success,0.2,Mystery Game Puzzles\r\n");
    csv.push_str("gpt-6-luna_max,2026-12-01T00:30:00,Success,0.7,Mystery Game Puzzles\r\n");
    csv.push_str("grok-4.6_high,2026-12-01T00:00:00Z,Success,0.31,Chess Puzzles\r\n");
    csv.push_str("grok-4.6_xhigh,2026-12-01T00:00:00Z,Success,0.33,Chess Puzzles\r\n");
    csv.push_str("grok-4.5.1_high,2026-12-01T00:00:00Z,Success,0.44,Chess Puzzles\r\n");
    csv.push_str("grok-5-beta_max,2027-01-01T00:00:00Z,Success,0.88,Chess Puzzles\r\n");
    csv
}

fn aa() -> Vec<u8> {
    let rows = [
        ("openai", "gpt-6-luna", None, 15),
        ("openai", "gpt-6-luna-max", Some(20), 30),
        ("openai", "gpt-6-luna-xhigh", Some(65), 50),
        ("openai", "gpt-6-sol", Some(80), 80),
        ("anthropic", "claude-opus-5-20260101", None, 72),
        ("anthropic", "claude-opus-5-20260102", None, 87),
        ("anthropic", "claude-haiku-5", Some(31), 27),
        ("anthropic", "claude-unknown-5", Some(99), 99),
        ("xai", "grok-4-5", Some(40), 42),
        ("xai", "grok-4-5-reasoning", Some(48), 50),
        ("xai", "grok-4-5-high", Some(53), 55),
        ("xai", "grok-4-6-high", Some(55), 58),
        ("xai", "grok-4-6-xhigh", Some(62), 64),
        ("xai", "grok-5-beta-max", Some(89), 91),
    ]
    .map(|(creator, slug, coding, intelligence)| {
        json!({
            "slug": slug, "model_creator": {"slug": creator},
            "evaluations": {
                "artificial_analysis_coding_index": coding,
                "artificial_analysis_intelligence_index": intelligence
            },
            "omitted": KEY
        })
    });
    serde_json::to_vec(&json!({"data": rows})).unwrap()
}

fn key() -> Option<Zeroizing<String>> {
    Some(Zeroizing::new(KEY.to_owned()))
}

fn entry(names: &[&str]) -> Entry {
    Entry {
        models: names
            .iter()
            .map(|name| Model::basic((*name).to_owned(), Vec::new(), false, true))
            .collect(),
        ..Entry::default()
    }
}

#[test]
fn stores_only_validated_scores_and_reuses_good_fresh_sources() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("models");
    let mut store = StoredBenchmarks::default();
    let transport = RecordingTransport::new();
    transport.answer(endpoints::EPOCH_URL, Response::new(200, epoch()));
    transport.answer(endpoints::AA_URL, Response::new(200, aa()));
    assert!(refresh(&mut store, &dir, 24.0, &transport, time(), key).is_empty());
    let requests = transport.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url, endpoints::EPOCH_URL);
    assert_eq!(requests[1].url, endpoints::AA_URL);
    assert_eq!(requests[0].header_value("x-api-key"), None);
    assert_eq!(requests[1].header_value("x-api-key"), Some(KEY));
    assert!(!format!("{requests:?}").contains(KEY));
    for request in &requests {
        assert_eq!(request.deadline, Duration::from_secs(10));
        assert_eq!(request.header_value("cookie"), None);
        assert!(request.body().is_none());
    }
    let reread = StoredBenchmarks::read(&dir);
    assert!(reread.notices.is_empty());
    let score = reread.epoch.as_ref().unwrap();
    assert_eq!(score.scores["gpt-6-luna"]["Mystery Game Puzzles"], 0.2);
    assert_eq!(score.scores["grok-4.6"]["Chess Puzzles"], 0.33);
    assert_eq!(score.scores["grok-5-beta"]["Chess Puzzles"], 0.88);
    assert!(!score.scores.contains_key("grok-4.5.1"));
    let aa = reread.aa.as_ref().unwrap();
    assert_eq!(aa.scores["gpt-6-luna"]["Coding Index"], 0.2);
    assert_eq!(aa.scores["claude-opus-5"]["Intelligence Index"], 0.87);
    assert_eq!(aa.scores["grok-4.5"]["Coding Index"], 0.53);
    assert_eq!(aa.scores["grok-4.6"]["Coding Index"], 0.62);
    assert_eq!(aa.scores["grok-5-beta"]["Coding Index"], 0.89);
    assert!(!aa.scores.contains_key("claude-unknown-5"));
    assert!(
        !fs::read_to_string(dir.join(Source::Aa.filename()))
            .unwrap()
            .contains(KEY)
    );
    let covered = entry(&["gpt-6-luna", "gpt-6-sol"]);
    let incomplete = entry(&["gpt-6-luna", "gpt-6-astra", "gpt-7-astra"]);
    assert_eq!(
        reread.select(Engine::Codex, &covered).0.source,
        "Artificial Analysis"
    );
    let (fallback, missing) = reread.select(Engine::Codex, &incomplete);
    assert_eq!(
        (fallback.source.as_str(), missing),
        ("Epoch AI", vec!["gpt-7-astra"])
    );
    transport.clear();
    assert!(
        refresh(
            &mut store,
            &dir,
            24.0,
            &transport,
            time() + Duration::from_secs(60),
            || panic!("fresh score files must skip key lookup")
        )
        .is_empty()
    );
    assert!(transport.requests().is_empty());
}

#[test]
fn provider_failure_and_state_io_failure_keep_previous_scores() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("models");
    let mut store = StoredBenchmarks::default();
    let transport = RecordingTransport::new();
    transport.answer(endpoints::EPOCH_URL, Response::new(200, epoch()));
    transport.answer(endpoints::AA_URL, Response::new(200, aa()));
    assert!(refresh(&mut store, &dir, 24.0, &transport, time(), key).is_empty());
    let old_epoch = fs::read(dir.join(Source::Epoch.filename())).unwrap();
    let old_aa = fs::read(dir.join(Source::Aa.filename())).unwrap();
    let later = time() + Duration::from_secs(24 * 3600);
    transport.answer(endpoints::EPOCH_URL, Response::new(302, "redirect"));
    transport.answer(endpoints::AA_URL, Response::new(401, KEY));
    let warnings = refresh(&mut store, &dir, 24.0, &transport, later, key);
    assert_eq!(warnings.len(), 2);
    assert!(
        warnings[0].contains("redirect (HTTP 302)")
            && warnings[1].contains("refused the key (HTTP 401)")
    );
    assert!(
        warnings
            .iter()
            .all(|warning| !warning.contains(KEY) && warning.contains("using the copy fetched"))
    );
    assert_eq!(
        fs::read(dir.join(Source::Epoch.filename())).unwrap(),
        old_epoch
    );
    assert_eq!(fs::read(dir.join(Source::Aa.filename())).unwrap(), old_aa);
    transport.answer(endpoints::EPOCH_URL, Response::new(200, epoch()));
    fs::remove_file(dir.join(Source::Epoch.filename())).unwrap();
    fs::create_dir(dir.join(Source::Epoch.filename())).unwrap();
    let warnings = refresh(&mut store, &dir, 24.0, &transport, later, || None);
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].contains("could not be saved")
            && warnings[0].contains("using the copy fetched")
    );
    assert!(store.epoch.is_some() && store.aa.is_none());
    assert!(!dir.join(Source::Aa.filename()).exists());
    assert!(dir.join(Source::Epoch.filename()).is_dir());
}

#[test]
fn keys_stay_on_the_one_fixed_endpoint() {
    let token = Token::new(KEY).unwrap();
    let valid = endpoints::request(Some(&token));
    assert!(check(&valid).is_ok());
    assert!(check(&valid.clone().header("x-api-key", KEY)).is_err());
    assert!(check(&valid.clone().header("cookie", "synthetic")).is_err());
    assert!(check(&endpoints::request(None).header("x-api-key", KEY)).is_err());
    let mut wrong = valid;
    wrong.url.push_str("?field=example");
    assert!(check(&wrong).is_err());
}

#[cfg(unix)]
#[test]
fn public_catalog_refreshes_each_due_provider_once_after_a_rebuild() {
    use crate::stored_models::model_catalog;
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        process::Command,
    };

    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    let bin = root.path().join("bin");
    let home = root.path().join("home");
    let state = root.path().join("state");
    for path in [&repo, &bin, &home] {
        fs::create_dir_all(path).unwrap();
    }
    let mut env = Env::new(&repo).unwrap();
    env.set("HOME", &home);
    env.set("OAH_HOME", home.join("oah"));
    env.set("PATH", &bin);
    env.set("GIT_CONFIG_NOSYSTEM", "1");
    env.set("GIT_CONFIG_GLOBAL", "/dev/null");
    env.set("GIT_CEILING_DIRECTORIES", root.path());
    env.set("OAH_STATE_DIR", &state);
    env.set("CODEX_HOME", &home);
    env.set(endpoints::KEY_NAME, KEY);
    symlink("/usr/bin/git", bin.join("git")).unwrap();
    let mut git = Command::new(bin.join("git"));
    let result = git
        .env_clear()
        .envs(env.vars())
        .current_dir(&repo)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    for (name, script) in [
        (
            "claude",
            concat!(
                "#!/bin/sh\n",
                "case \"$1\" in\n",
                "--version) printf '%s\\n' '2.1.318' ;;\n",
                "--help) printf '%s\\n' \"--model <model> 'haiku', 'sonnet', 'opus'\" '--effort <level> (low, medium, high, max)' ;;\n",
                "--bare) case \"$5\" in oah-control-*) printf '%s\\n' '[claude-code:unrecognized_model]' >&2 ;; fable) printf '%s\\n' 'Not logged in' >&2 ;; *) exit 77 ;; esac; exit 1 ;;\n",
                "*) exit 77 ;;\nesac\n",
            ),
        ),
        (
            "codex",
            "#!/bin/sh\n[ \"$1\" = --version ] || exit 77\nprintf '%s\\n' '0.163.0'\n",
        ),
    ] {
        let file = bin.join(name);
        fs::write(&file, script).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let catalog = ["gpt-6-luna", "gpt-6-sol", "gpt-6-astra"].map(|slug| {
        json!({
            "slug": slug, "supported_reasoning_levels": ["low", "medium", "high", "xhigh", "max"]
        })
    });
    fs::write(
        home.join("models_cache.json"),
        json!({"models": catalog}).to_string(),
    )
    .unwrap();
    let transport = RecordingTransport::new();
    transport.answer(endpoints::EPOCH_URL, Response::new(200, epoch()));
    transport.answer(endpoints::AA_URL, Response::new(200, aa()));
    let call = |refresh| {
        let report = model_catalog(&env, refresh, &transport).unwrap();
        let json = serde_json::from_str::<Value>(&report.json()).unwrap();
        json["engines"].clone()
    };
    let first = call(false);
    assert_eq!(first["claude"]["source"], "claude --help + alias check");
    assert_eq!(first["codex"]["refreshed"], "no catalog yet");
    assert_eq!(first["codex"]["scores"]["source"], "Epoch AI");
    assert!(
        first["codex"]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning
                .as_str()
                .unwrap()
                .starts_with("OAH_SCORES_AA_UNUSED"))
    );
    assert_eq!(transport.requests().len(), 2);
    transport.clear();
    for explicit in [false, true] {
        let report = call(explicit);
        assert_eq!(report["codex"]["scores"], first["codex"]["scores"]);
        assert!(transport.requests().is_empty());
    }
    let stored = state.join("models").join(Source::Epoch.filename());
    fs::remove_file(stored).unwrap();
    assert_eq!(call(false)["codex"]["refreshed"], Value::Null);
    assert!(transport.requests().is_empty());
    assert_eq!(call(true)["codex"]["refreshed"], "refresh requested");
    assert_eq!(transport.requests().len(), 1);
    assert_eq!(transport.requests()[0].url, endpoints::EPOCH_URL);
}
