use super::*;
use oah_core::project_tools::impact_map_manifest::{self as manifest, Current, Generator};
use oah_core::project_tools::impact_map_store::{RefreshAction, RefreshError, refresh};
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};

const NATIVE: Generator = Generator::Rust {
    revision: "fixture",
};

fn data(current: &Current) -> Map<String, Value> {
    let files: Map<String, Value> = current
        .inputs
        .keys()
        .map(|path| (path.clone(), json!("source")))
        .collect();
    json!({
        "files": files, "hits": { "café": [["café.txt", 12, "mention"]] },
        "db_hits": {}, "db": null, "history": [],
    })
    .as_object()
    .unwrap()
    .clone()
}

#[test]
fn missing_fresh_changed_and_forced_maps_use_the_checked_store() {
    let repo = Repo::new();
    let state = repo.root.join(".fixture-state/deep/store");
    let (session, id) = repo.select(&repo.root, Some(&state));
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let path = read(&session, &id).unwrap().path;
    let source = repo.root.join("café.txt");
    fs::write(&source, "first").unwrap();
    let built = refresh(&ctx, &id, NATIVE, false, |root, current, prior| {
        assert_eq!(root, repo.root);
        assert!(prior.is_none());
        assert_eq!(current.inputs.len(), 1);
        Ok::<_, ()>(data(current))
    })
    .unwrap();
    assert_eq!(built.path, path);
    assert_eq!(built.action, RefreshAction::Built);
    assert_eq!(built.changed, 1);
    assert_eq!(built.reason, "missing");
    let Observation::Bytes(old) = read(&session, &id).unwrap().observation else {
        panic!("published map was missing");
    };
    assert_eq!(
        old,
        format!("{}\n", canonical_json::canonical(&built.stored)).into_bytes()
    );
    let modified = fs::metadata(&path).unwrap().modified().unwrap();

    let fresh = refresh::<()>(&ctx, &id, NATIVE, false, |_, _, _| {
        panic!("fresh map rebuilt")
    })
    .unwrap();
    assert_eq!(fresh.action, RefreshAction::Fresh);
    assert_eq!(fresh.changed, 0);
    assert!(fresh.reason.is_empty());
    assert_eq!(fresh.stored, built.stored);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    assert_eq!(fs::read(&path).unwrap(), old);

    fs::remove_file(&source).unwrap();
    fs::write(repo.root.join("다음.txt"), "second").unwrap();
    let changed = refresh(&ctx, &id, NATIVE, false, |_, current, prior| {
        let prior = prior.unwrap();
        assert_eq!(prior.data, &built.stored["data"]);
        assert_eq!(prior.inputs, built.stored["inputs"].as_object().unwrap());
        Ok::<_, ()>(data(current))
    })
    .unwrap();
    assert_eq!(changed.action, RefreshAction::Refreshed);
    assert_eq!(changed.changed, 2);
    assert_eq!(changed.reason, "working tree changed");

    let forced = refresh(&ctx, &id, NATIVE, true, |_, current, prior| {
        assert!(prior.is_none());
        Ok::<_, ()>(data(current))
    })
    .unwrap();
    assert_eq!(forced.action, RefreshAction::Built);
    assert_eq!(forced.reason, "forced");
    assert_eq!(forced.changed, 1);
    assert_eq!(forced.stored["result"], changed.stored["result"]);
    assert_eq!(
        manifest::compare(&ctx, &id, NATIVE).unwrap().decision,
        manifest::Decision::Fresh
    );
    assert!(state.join("impact/.lock").is_file());
}

#[test]
fn another_worktree_and_undigested_input_mismatch_cannot_seed_a_build() {
    let repo = Repo::new();
    let cancel = CancelToken::new();
    let (session, id) = repo.select(&repo.root, None);
    let ctx = session.ctx(&cancel, &NoProgress);
    let built = refresh(&ctx, &id, NATIVE, false, |_, current, _| {
        Ok::<_, ()>(data(current))
    })
    .unwrap();
    let (linked, linked_id) = repo.select(&repo.linked, None);
    let linked_path = read(&linked, &linked_id).unwrap().path;
    assert_ne!(linked_path, built.path);
    assert_eq!(linked_path.parent(), built.path.parent());
    fs::copy(&built.path, &linked_path).unwrap();
    let linked_ctx = linked.ctx(&cancel, &NoProgress);
    let rebuilt = refresh(
        &linked_ctx,
        &linked_id,
        NATIVE,
        false,
        |_, current, prior| {
            assert!(prior.is_none());
            Ok::<_, ()>(data(current))
        },
    )
    .unwrap();
    assert_eq!(rebuilt.action, RefreshAction::Built);
    assert_eq!(rebuilt.reason, "worktree changed");

    let mut altered = rebuilt.stored;
    altered["inputs"]["nonexistent"] = json!("blob:wrong");
    fs::write(&linked_path, serde_json::to_vec(&altered).unwrap()).unwrap();
    let rebuilt = refresh(
        &linked_ctx,
        &linked_id,
        NATIVE,
        false,
        |_, current, prior| {
            assert!(prior.is_none());
            Ok::<_, ()>(data(current))
        },
    )
    .unwrap();
    assert_eq!(rebuilt.action, RefreshAction::Built);
    assert_eq!(rebuilt.stored["inputs"], json!({}));

    fs::write(&linked_path, b"{broken json").unwrap();
    let recovered = refresh(
        &linked_ctx,
        &linked_id,
        NATIVE,
        false,
        |_, current, prior| {
            assert!(prior.is_none());
            Ok::<_, ()>(data(current))
        },
    )
    .unwrap();
    assert_eq!(recovered.action, RefreshAction::Built);
    assert_eq!(recovered.reason, "unreadable");
}

#[test]
fn lock_contention_is_bounded_and_preserves_the_map() {
    let repo = Repo::new();
    put(
        &repo.root.join(".oah/config.toml"),
        b"[impact]\nlock_timeout=0.02\n",
    );
    let (session, id) = repo.select(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let built = refresh(&ctx, &id, NATIVE, false, |_, current, _| {
        Ok::<_, ()>(data(current))
    })
    .unwrap();
    let prior = fs::read(&built.path).unwrap();
    let lock_path = built.path.parent().unwrap().parent().unwrap().join(".lock");
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    lock.try_lock().unwrap();
    let started = Instant::now();
    let result = refresh::<()>(&ctx, &id, NATIVE, true, |_, _, _| {
        panic!("builder ran under contention")
    });
    assert!(
        matches!(result, Err(RefreshError::LockTimeout { ref path, wait }) if path == &lock_path && wait == Duration::from_millis(20)),
        "{result:?}"
    );
    assert!(started.elapsed() >= Duration::from_millis(20));
    assert_eq!(fs::read(&built.path).unwrap(), prior);
    // Unlock explicitly before closing so a parallel test's in-flight fork/exec cannot
    // transiently keep the flock alive across the immediate 20ms-timeout refresh below.
    lock.unlock().unwrap();
    drop(lock);
    assert_eq!(
        refresh::<()>(&ctx, &id, NATIVE, false, |_, _, _| panic!(
            "fresh map rebuilt"
        ))
        .unwrap()
        .action,
        RefreshAction::Fresh
    );
}

#[test]
fn input_and_config_movement_retries_and_continuous_movement_preserves_the_map() {
    let repo = Repo::new();
    let (session, id) = repo.select(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let source = repo.root.join("moving.txt");
    fs::write(&source, "first").unwrap();
    let config = repo.root.join(".oah/config.toml");
    let mut attempts = 0;
    let built = refresh(&ctx, &id, NATIVE, false, |_, current, _| {
        attempts += 1;
        if attempts == 1 {
            fs::write(&source, "second").unwrap();
            put(&config, b"[impact]\nhistory_limit=9\n");
        } else {
            assert!(current.manifest.config.is_some());
        }
        Ok::<_, ()>(data(current))
    })
    .unwrap();
    assert_eq!(attempts, 2);
    let before = fs::read(&built.path).unwrap();
    assert_eq!(
        manifest::compare(&ctx, &id, NATIVE).unwrap().decision,
        manifest::Decision::Fresh
    );

    attempts = 0;
    let result = refresh(&ctx, &id, NATIVE, true, |_, current, _| {
        attempts += 1;
        fs::write(&source, format!("moved {attempts}")).unwrap();
        Ok::<_, ()>(data(current))
    });
    assert!(
        matches!(result, Err(RefreshError::InputsMoved)),
        "{result:?}"
    );
    assert_eq!(attempts, 3);
    assert_eq!(fs::read(&built.path).unwrap(), before);
    assert_eq!(
        fs::read_dir(built.path.parent().unwrap()).unwrap().count(),
        1
    );
}

#[test]
fn errors_cancellation_and_selection_changes_preserve_the_map() {
    let repo = Repo::new();
    let (session, id) = repo.select(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let built = refresh(&ctx, &id, NATIVE, false, |_, current, _| {
        Ok::<_, ()>(data(current))
    })
    .unwrap();
    let prior = fs::read(&built.path).unwrap();
    let failed = refresh(&ctx, &id, NATIVE, true, |_, _, _| {
        Err("fixture build error")
    });
    assert!(matches!(
        failed,
        Err(RefreshError::Build("fixture build error"))
    ));
    let invalid = refresh(&ctx, &id, NATIVE, true, |_, current, _| {
        let mut data = data(current);
        data.insert("extra".into(), json!(0.5));
        Ok::<_, ()>(data)
    });
    assert!(matches!(invalid, Err(RefreshError::InvalidData)));
    let cancelled = refresh(&ctx, &id, NATIVE, true, |_, current, _| {
        cancel.cancel();
        Ok::<_, ()>(data(current))
    });
    assert!(matches!(
        cancelled,
        Err(RefreshError::Capture(manifest::Error::Cancelled))
    ));

    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let switched = refresh(&ctx, &id, NATIVE, true, |_, current, _| {
        select(&session, &repo.linked);
        assert_eq!(select(&session, &repo.root), id);
        Ok::<_, ()>(data(current))
    });
    assert!(
        matches!(
            switched,
            Err(RefreshError::Selection(Error::ProjectChanged))
        ),
        "{switched:?}"
    );
    assert_eq!(fs::read(&built.path).unwrap(), prior);
}

#[test]
#[ignore = "requires CPython 3.14 and the pinned release checkout via OAH_IMPACT_ORACLE"]
fn written_bytes_match_the_pinned_python_writer() {
    let checkout = std::env::var_os("OAH_IMPACT_ORACLE").unwrap();
    let head = Command::new("git")
        .arg("-C")
        .arg(&checkout)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(head.status.success());
    assert_eq!(std::str::from_utf8(&head.stdout).unwrap().trim(), PIN);
    let repo = Repo::new();
    fs::write(repo.root.join("café.txt"), "sample").unwrap();
    put(
        &repo.root.join(".oah/config.toml"),
        b"[impact]\nlock_timeout=0.02\n",
    );
    let (session, id) = repo.select(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let built = refresh(&ctx, &id, Generator::Oah1_7_14, false, |_, current, _| {
        Ok::<_, ()>(data(current))
    })
    .unwrap();
    let oracle = repo.env.cwd().join("oracle.json");
    let output = Command::new("python3.14")
        .env_clear()
        .envs(repo.env.vars())
        .args([
            "-I",
            "-S",
            "-B",
            "-c",
            r#"
from pathlib import Path
import sys
sys.path.insert(0, str(Path(sys.argv[1]) / 'src'))
from oah.impact import mapstore
stored = mapstore.load(Path(sys.argv[2]))
class Frozen(mapstore.datetime.datetime):
    @classmethod
    def now(cls, tz):
        return cls.fromisoformat(stored['updated_at'])
mapstore.datetime.datetime = Frozen
assert mapstore._judge(Path(sys.argv[2]), stored['manifest'])[1:] == ('', True)
mapstore._write(Path(sys.argv[3]), stored['manifest'], stored['inputs'], stored['data'])
"#,
        ])
        .arg(&checkout)
        .arg(&built.path)
        .arg(&oracle)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(built.path).unwrap(), fs::read(oracle).unwrap());

    let path = read(&session, &id).unwrap().path;
    let lock = path.parent().unwrap().parent().unwrap().join(".lock");
    let mut python = Command::new("python3.14")
        .env_clear()
        .envs(repo.env.vars())
        .args([
            "-I",
            "-S",
            "-B",
            "-c",
            r#"
from pathlib import Path
import sys
sys.path.insert(0, str(Path(sys.argv[1]) / 'src'))
from oah.lockfile import StateLock
with StateLock(Path(sys.argv[2])):
    print('locked', flush=True)
    sys.stdin.read()
"#,
        ])
        .arg(checkout)
        .arg(lock)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(python.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "locked");
    let result = refresh::<()>(&ctx, &id, Generator::Oah1_7_14, true, |_, _, _| {
        panic!("builder ran under the released lock")
    });
    assert!(python.wait().unwrap().success());
    assert!(
        matches!(result, Err(RefreshError::LockTimeout { .. })),
        "{result:?}"
    );
}
