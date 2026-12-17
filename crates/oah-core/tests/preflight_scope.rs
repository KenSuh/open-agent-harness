use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

use oah_core::paths::Env;
use oah_core::preflight::{Check, CheckLevel, ScopeReport, TrackingRef, check_dirty, check_scope};
use serde_json::{Value, json};

const PACKET: &str = concat!(
    "<!-- OAH_INTENT:BEGIN -->\n## Intent\nIntent-ID: task\nRevision: 1\nStatus: accepted\n",
    "### Problem\n### Desired outcome\n### Success conditions\n- AC1: the report lists every file\n",
    "### Constraints\n### Non-goals\n### Open questions\n<!-- OAH_INTENT:END -->\n",
    "## Scope\n- src/Code[1].rs\n## Plan\n## Acceptance\n## Return\n",
);

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    state: PathBuf,
    env: Env,
    reference: TrackingRef,
    oracle: Option<PathBuf>,
}

impl Fixture {
    fn new(oracle: Option<PathBuf>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("fixture tree");
        let state = temp.path().join("lease state");
        let home = temp.path().join("home");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&home).unwrap();
        let mut env = Env::new(&root).unwrap();
        for key in ["PATH", "SYSTEMROOT", "WINDIR", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        for (key, value) in [
            ("LC_ALL", "C"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_ALLOW_PROTOCOL", ""),
            ("GIT_AUTHOR_NAME", "Fixture"),
            ("GIT_AUTHOR_EMAIL", "fixture@example.test"),
            ("GIT_COMMITTER_NAME", "Fixture"),
            ("GIT_COMMITTER_EMAIL", "fixture@example.test"),
            ("GIT_AUTHOR_DATE", "2001-02-03T04:05:06Z"),
            ("GIT_COMMITTER_DATE", "2001-02-03T04:05:06Z"),
        ] {
            env.set(key, value);
        }
        env.set("HOME", &home);
        env.set("USERPROFILE", &home);
        env.set("GIT_CONFIG_GLOBAL", home.join("absent-git-config"));
        let f = Self {
            _temp: temp,
            root,
            state,
            env,
            reference: TrackingRef {
                full: "refs/remotes/origin/main".into(),
                short: "origin/main".into(),
            },
            oracle,
        };
        f.git(&["init", "-qb", "main", "--template="]);
        f.git(&["config", "core.autocrlf", "false"]);
        f
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.command(Path::new("git")).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.root)
            .env_clear()
            .envs(self.env.vars());
        command
    }

    fn write(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn record(&self, task: &str, scope: &[&str], stale: bool, start: Option<&str>) -> Value {
        json!({
            "id": task, "task": task, "agent": "codex", "note": "",
            "scope": scope, "branch": "main", "head_at_start": start,
            "created_at": "2000-01-01T00:00:00Z",
            "expires_at": if stale { "2000-01-01T01:00:00Z" } else { "2099-01-01T00:00:00Z" },
            "worktree": self.root.parent().unwrap().join(format!("{task} foreign tree")),
        })
    }

    fn leases(&self, entries: &[Value]) -> PathBuf {
        fs::create_dir_all(&self.state).unwrap();
        let path = self.state.join("leases.json");
        fs::write(&path, json!({"version": 1, "leases": entries}).to_string()).unwrap();
        path
    }

    fn check(&self, label: &str, task: Option<&str>, touch: &[&str], has_ref: bool) -> ScopeReport {
        let reference = has_ref.then_some(&self.reference);
        let report =
            check_scope(&self.env, &self.root, &self.state, task, touch, reference).unwrap();
        if let Some(oracle) = &self.oracle {
            let python = std::env::var_os("OAH_PREFLIGHT_PYTHON").unwrap_or_else(|| {
                if cfg!(windows) {
                    "python.exe"
                } else {
                    "python3.14"
                }
                .into()
            });
            let input = json!({"task": task, "touch": touch, "reference": reference.map(|r| [&r.full, &r.short])});
            let output = self
                .command(Path::new(&python))
                .env("GIT_OPTIONAL_LOCKS", "0")
                .args(["-I", "-S", "-B", "-c", ORACLE])
                .arg(oracle)
                .arg(&self.root)
                .arg(&self.state)
                .arg(input.to_string())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{label}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let expected: Value = serde_json::from_slice(&output.stdout).unwrap();
            let dirty = check_dirty(&self.env, &self.root);
            let checks = [&dirty, &report.leases, &report.recent, &report.packet].map(check_json);
            let actual = json!({
                "scope": report.compared_scope,
                "checks": checks,
                "not_proven": report.not_proven,
            });
            assert_eq!(actual, expected, "{label}");
            println!("pinned parity: {label}");
        }
        report
    }
}

fn check_json(check: &Check) -> Value {
    let level = match check.level {
        CheckLevel::Ok => "ok",
        CheckLevel::Info => "info",
        CheckLevel::Warn => "warn",
        CheckLevel::Abort => "abort",
    };
    json!({"name": check.name, "level": level, "message": check.message, "details": check.details})
}

#[test]
fn preflight_scope_reads_the_packet_leases_and_local_history() {
    scenarios(None);
}

#[test]
#[ignore = "requires CPython 3.14 and the v1.7.14 source via OAH_PREFLIGHT_ORACLE"]
fn preflight_scope_matches_pinned_1_7_14() {
    scenarios(Some(
        std::env::var_os("OAH_PREFLIGHT_ORACLE").unwrap().into(),
    ));
}

fn scenarios(oracle: Option<PathBuf>) {
    let f = Fixture::new(oracle);
    let packet_file = ".oah/tasks/task/PACKET.md";
    let app = "src/Code[1].rs";
    f.write(app, "initial\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "initial"]);
    let initial = f.git(&["rev-parse", "HEAD"]);
    let packet = f.write(packet_file, PACKET);
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "add packet"]);
    let packet_head = f.git(&["rev-parse", "HEAD"]);
    f.write(app, "changed\n");
    f.git(&["commit", "-qam", "touch scoped file"]);
    let touching = f.git(&["rev-parse", "--short", "HEAD"]);
    f.write("src/Code1.rs", "other\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "touch similar file"]);
    f.git(&["update-ref", &f.reference.full, "HEAD"]);
    let pinned_ref = f.git(&["rev-parse", &f.reference.full]);
    f.write(app, "dirty\n");
    let index = fs::read(f.root.join(".git/index")).unwrap();

    let empty = f.check("empty scope and absent state", None, &[], false);
    assert_eq!(empty.compared_scope, Vec::<String>::new());
    assert_eq!(empty.leases.level, CheckLevel::Warn);
    assert_eq!(empty.recent.message, "skipped: no default branch to read");
    assert_eq!(empty.not_proven.len(), 2);
    assert!(!f.state.exists());
    assert_eq!(check_dirty(&f.env, &f.root).details, [app]);

    let committed = f.check(
        "tracked packet base and literal pathspec",
        Some("task"),
        &[],
        true,
    );
    assert_eq!(committed.compared_scope, [app]);
    assert_eq!(committed.packet.level, CheckLevel::Ok);
    assert!(committed.recent.message.contains(&format!(
        "packet was last committed ({})",
        &packet_head[..12]
    )));
    assert_eq!(
        committed.recent.details,
        [format!("{touching} touch scoped file")]
    );

    let old = f.record("old", &["src"], true, None);
    let foreign = f.record("foreign", &["src"], false, None);
    let ahead = f.record("another", &["SRC"], false, None);
    let own = f.record("task", &["docs", app], true, Some(&initial));
    let document = f.leases(&[old.clone(), foreign.clone(), ahead.clone(), own.clone()]);
    let document_bytes = fs::read(&document).unwrap();
    let conflict = f.check(
        "stale own lease base and ordered foreign conflicts",
        Some("task"),
        &["other", app],
        true,
    );
    assert_eq!(conflict.compared_scope, ["other", app, "docs"]);
    assert!(
        conflict
            .recent
            .message
            .contains(&format!("lease started at {}", &initial[..12]))
    );
    assert_eq!(conflict.leases.level, CheckLevel::Abort);
    assert!(
        conflict
            .leases
            .message
            .starts_with("foreign, another already holds")
    );
    for (detail, task) in conflict
        .leases
        .details
        .iter()
        .zip(["foreign", "another", "old"])
    {
        assert!(detail.starts_with(&format!("task {task} held by codex")));
    }
    assert_eq!(conflict.leases.details.len(), 3);
    let held = f.check("no scope shows active leases only", None, &[], true);
    assert_eq!(held.recent.message, "skipped: no scope to compare");
    assert_eq!(held.leases.details.len(), 2);
    assert!(
        held.leases
            .details
            .iter()
            .all(|detail| detail.starts_with("held: task "))
    );
    assert_eq!(fs::read(&document).unwrap(), document_bytes);

    f.leases(&[old, own]);
    let all = f.check(
        "whole repository with stale overlap",
        Some("task"),
        &["."],
        true,
    );
    assert_eq!(all.compared_scope, ["repo"]);
    assert_eq!(all.leases.level, CheckLevel::Warn);
    assert!(
        all.leases
            .message
            .starts_with("STALE leases overlap your paths: old")
    );
    assert_eq!(all.recent.details.len(), 3);
    let no_conflict = f.check("non-overlap and no packet base", None, &["src-other"], true);
    assert_eq!(no_conflict.leases.level, CheckLevel::Ok);
    assert_eq!(
        no_conflict.recent.message,
        "skipped: no packet base (pass --task with a packet)"
    );

    let edited = f.write(
        ".oah/tasks/edited/PACKET.md",
        &PACKET
            .replace("Intent-ID: task", "Intent-ID: edited")
            .replace("\n", "\r\n"),
    );
    fs::File::options()
        .write(true)
        .open(&edited)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(978_307_200)))
        .unwrap();
    let mtime = f.check(
        "untracked CRLF packet edit time and Windows path spelling",
        Some("edited"),
        &[r"src\Code[1].rs"],
        true,
    );
    assert_eq!(mtime.compared_scope, [app]);
    assert_eq!(mtime.packet.level, CheckLevel::Ok);
    assert!(
        mtime
            .recent
            .message
            .contains("packet was last edited (2001-01-01T00:00:00Z)")
    );
    assert_eq!(mtime.recent.details.len(), 2);

    f.write(
        ".oah/tasks/warn/PACKET.md",
        &PACKET
            .replace("Intent-ID: task", "Intent-ID: warn")
            .replace("- src/Code[1].rs\n", ""),
    );
    let warned = f.check(
        "accepted packet with empty scope warning",
        Some("warn"),
        &[],
        true,
    );
    assert_eq!(warned.packet.level, CheckLevel::Warn);
    assert!(warned.packet.details[0].starts_with("OAH_SCOPE_EMPTY:"));
    assert_eq!(warned.not_proven.len(), 1);

    fs::write(
        &packet,
        PACKET
            .replace("Status: accepted", "Status: draft")
            .replace("the report lists every file", "commit the changes"),
    )
    .unwrap();
    let bad = f.check(
        "draft packet errors precede warnings",
        Some("task"),
        &[],
        true,
    );
    assert_eq!(bad.packet.level, CheckLevel::Abort);
    assert!(bad.packet.details[0].starts_with("OAH_INTENT_NOT_ACCEPTED:"));
    assert!(bad.packet.details[1].starts_with("OAH_INTENT_PROCESS_STEP:"));
    let missing = f.check("missing packet", Some("missing"), &["src"], true);
    assert_eq!(
        missing.packet.message,
        "there is no packet for missing; create it with oah packet new missing"
    );
    let invalid =
        check_scope(&f.env, &f.root, &f.state, Some("../invalid"), &[], None).unwrap_err();
    assert_eq!(invalid.code, "OAH_TASK_INVALID");

    fs::write(&document, "[]").unwrap();
    let corrupt = f.check(
        "corrupt leases retain packet scope",
        Some("task"),
        &[],
        true,
    );
    assert_eq!(corrupt.compared_scope, [app]);
    assert!(
        corrupt
            .leases
            .message
            .contains("cannot read the leases: OAH_STATE_CORRUPT:")
    );
    fs::write(&packet, PACKET.replace(app, "../escaped")).unwrap();
    let bad_scope = f.check(
        "invalid touch and packet scope ahead of state error",
        Some("task"),
        &["../outside"],
        true,
    );
    assert!(
        bad_scope
            .leases
            .message
            .starts_with("--touch: OAH_SCOPE_INVALID:")
    );
    assert!(
        bad_scope
            .leases
            .message
            .contains("; the packet Scope: OAH_SCOPE_INVALID:")
    );
    assert_eq!(bad_scope.recent.message, "skipped: no scope to compare");

    fs::remove_file(&document).unwrap();
    fs::create_dir(&document).unwrap();
    let unreadable = f.check("unreadable state", None, &["src"], true);
    assert!(
        unreadable
            .leases
            .message
            .starts_with("cannot read the leases: OAH_STATE_IO:")
    );
    let transaction = f.state.join("transaction.json");
    let pending_bytes = br#"{"version":1,"transaction_id":"pending","state":{"version":1,"leases":[]},"event":{"transaction_id":"pending"}}"#;
    fs::write(&transaction, pending_bytes).unwrap();
    let pending = f.check("pending transaction stays untouched", None, &["src"], true);
    assert!(
        pending
            .leases
            .message
            .starts_with("cannot read the leases: OAH_STATE_PENDING:")
    );
    assert_eq!(fs::read(&transaction).unwrap(), pending_bytes);
    f.git(&["update-ref", "-d", &f.reference.full]);
    let failed_log = f.check("missing tracking object warns", Some("edited"), &[], true);
    assert!(failed_log.recent.message.starts_with("git log failed:"));
    f.git(&["update-ref", &f.reference.full, &pinned_ref]);
    assert_eq!(f.git(&["rev-parse", &f.reference.full]), pinned_ref);
    assert_eq!(fs::read(f.root.join(".git/index")).unwrap(), index);
}

const ORACLE: &str = r#"
import dataclasses
import json
import pathlib
import sys

assert sys.version_info[:2] == (3, 14)
sys.path.insert(0, str(pathlib.Path(sys.argv[1]) / 'src'))
from oah import packet, preflight as p
from oah.paths import repo_info

root, state = map(pathlib.Path, sys.argv[2:4])
request = json.loads(sys.argv[4])
task, touch, ref = (request[key] for key in ('task', 'touch', 'reference'))
ctx = p._Context(repo_info(root), {}, True, [])
if ref:
    ctx.ref, ctx.ref_name = ref
path = packet.packet_path(root, task) if task is not None else None
if path is not None:
    ctx.packet_result = packet.check(path, task=task)
entries, store_error = [], None
try:
    entries = p.Store(state).snapshot()
except (p.StateCorrupt, p.PendingTransaction, p.StorageError, OSError) as exc:
    store_error = str(exc)
if task is not None:
    ctx.task_lease = next((lease for lease, _ in entries if lease.task == task), None)
scope, problems = p._compare_scope(ctx, tuple(touch))
checks = [p._check_dirty(ctx), p._check_leases(ctx, scope, problems, entries, store_error, task),
          p._check_recent(ctx, scope, path), p._check_packet(ctx, task, path)]
print(json.dumps(dict(scope=scope, checks=list(map(dataclasses.asdict, checks)), not_proven=ctx.not_proven)))
"#;
