use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use oah_core::lease_document::{lease_design_outputs, read_lease_document};
use oah_core::paths::{Env, canonical_folder};
use serde_json::{Value, json};

const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const SOURCE_TREE: &str = "0e531d129f81cfdb063115d017f23a641cbbd966";

struct Fixture {
    _temp: tempfile::TempDir,
    sandbox: PathBuf,
    root: PathBuf,
    env: Env,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let sandbox = canonical_folder(temp.path()).unwrap();
        let home = sandbox.join("home");
        let root = sandbox.join("main");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&root).unwrap();
        let mut env = Env::new(&sandbox).unwrap();
        for key in ["PATH", "SYSTEMROOT", "WINDIR", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        env.set("HOME", &home);
        env.set("USERPROFILE", &home);
        env.set("GIT_CONFIG_NOSYSTEM", "1");
        env.set("GIT_CONFIG_GLOBAL", home.join("absent-git-config"));
        env.set("GIT_ALLOW_PROTOCOL", "");
        env.set("GIT_AUTHOR_NAME", "Fixture");
        env.set("GIT_AUTHOR_EMAIL", "fixture@example.test");
        env.set("GIT_AUTHOR_DATE", "2026-01-02T03:04:05Z");
        env.set("GIT_COMMITTER_NAME", "Fixture");
        env.set("GIT_COMMITTER_EMAIL", "fixture@example.test");
        env.set("GIT_COMMITTER_DATE", "2026-01-02T03:04:05Z");
        let fixture = Self {
            _temp: temp,
            sandbox,
            root,
            env,
        };
        fixture.git(&fixture.root, &["init", "-q", "-b", "main", "--template="]);
        fs::create_dir(fixture.state()).unwrap();
        fixture
    }

    fn state(&self) -> PathBuf {
        self.root.join(".git/oah")
    }

    fn command(&self, program: impl AsRef<OsStr>, cwd: &Path) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(cwd).env_clear().envs(self.env.vars());
        cmd
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> Vec<u8> {
        let out = self.command("git", cwd).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        out.stdout
    }

    fn python(&self, python: &OsString, mode: &str, input: &[u8]) -> Vec<u8> {
        let mut child = self
            .command(python, &self.sandbox)
            .args([
                "-B",
                "-I",
                "-S",
                "-X",
                "utf8",
                "-c",
                include_str!("lease_design_outputs_oracle.py"),
                mode,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    fn extract(&self, python: &OsString) {
        let sources = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let tree = self.git(sources, &["rev-parse", &format!("{PIN}:src/oah")]);
        assert_eq!(tree.trim_ascii(), SOURCE_TREE.as_bytes());
        let tar = self.git(sources, &["archive", "--format=tar", PIN, "src/oah"]);
        self.python(python, "extract", &tar);
    }

    fn write_lease(&self, lease: &Value) {
        fs::write(
            self.state().join("leases.json"),
            serde_json::to_vec(&json!({"version": 1, "leases": [lease]})).unwrap(),
        )
        .unwrap();
    }

    fn set_history(&self, lease: &Value, baseline: &Value, via_rebind: bool) {
        let started = json!({
            "event": "lease_started", "task": lease["task"], "lease_id": lease["id"],
            "design_schema": 2, "design": lease["design"],
            "design_output_baseline": if via_rebind { Value::Null } else { baseline.clone() },
        });
        let rebound = json!({
            "event": "intent_bound", "task": lease["task"], "lease_id": lease["id"],
            "design_schema": 2, "design": lease["design"], "design_output_baseline": baseline,
        });
        let unrelated = json!({
            "event": "lease_started", "task": "other", "lease_id": lease["id"],
            "design_schema": 2, "design": lease["design"], "design_output_baseline": {"bad": true},
        });
        let renewal = json!({
            "event": "lease_renewed", "task": lease["task"], "lease_id": "unrelated-epoch",
            "design_schema": 2, "design": lease["design"], "design_output_baseline": {"bad": true},
        });
        let mut events = format!("{started}\n");
        if via_rebind {
            events.push_str(&format!("{renewal}\n{rebound}\n"));
        }
        let mut later = renewal;
        later["lease_id"] = lease["id"].clone();
        if !baseline.is_null() {
            events.push_str(&format!("{later}\n"));
        }
        events.push_str(&format!("{unrelated}\n"));
        fs::write(self.state().join("events.jsonl"), events).unwrap();
    }

    fn native(&self, changed: &Value) -> Value {
        let raw = fs::read(self.state().join("leases.json")).unwrap();
        let doc = read_lease_document(Some(&raw)).unwrap();
        let changed = serde_json::from_value::<Vec<String>>(changed.clone()).unwrap();
        let env = self
            .env
            .clone()
            .with("GIT_TRACE2", self.root.join("unexpected-git-trace"));
        let report =
            |lease| lease_design_outputs(&env, &self.state(), &doc, lease, &changed).unwrap();
        let before = snapshot(&self.root);
        let first = report(&doc.records[0]);
        assert_eq!(report(&doc.records[0]), first);
        assert_eq!(snapshot(&self.root), before);
        serde_json::to_value(first).unwrap()
    }

    fn released(&self, python: &OsString, changed: &Value) -> Value {
        let input = serde_json::to_vec(&json!({"changed": changed})).unwrap();
        serde_json::from_slice(&self.python(python, "report", &input)).unwrap()
    }
}

type Tree = BTreeMap<PathBuf, (Option<Vec<u8>>, std::time::SystemTime)>;

fn snapshot(root: &Path) -> Tree {
    fn visit(dir: &Path, tree: &mut Tree) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let data = if meta.is_dir() {
                visit(&path, tree);
                None
            } else {
                Some(fs::read(&path).unwrap())
            };
            tree.insert(path, (data, meta.modified().unwrap()));
        }
    }
    let mut tree = Tree::new();
    visit(root, &mut tree);
    tree
}

fn paths(report: &Value, class: &str) -> Vec<String> {
    report[class]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["path"].as_str().unwrap().into())
        .collect()
}

fn reason<'a>(report: &'a Value, path: &Value) -> Option<&'a str> {
    report["ordinary"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["path"] == *path)?["reason"]
        .as_str()
}

#[test]
fn ordinary_wiki_paths_and_unbound_leases() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.root.join(".oah")).unwrap();
    fs::write(fixture.root.join(".oah/config.toml"), "[wiki]\ndir='.'\n").unwrap();
    let uid = "0".repeat(32);
    let digest = format!("sha256:{}", "0".repeat(64));
    let mut lease = json!({
        "id": "L", "task": "finish", "agent": "fixture", "worktree": fixture.root,
        "scope": ["src"], "note": "", "created_at": "2026-01-01T00:00:00Z",
        "expires_at": "2099-01-01T00:00:00Z"
    });
    let changed = json!(["index.md", "log.md", "log_archive_01.md", "designs/acme.md"]);
    fixture.write_lease(&lease);
    assert_eq!(fixture.native(&changed), Value::Null);
    lease["design"] = json!({
        "version": 2, "task_identity": {"repo_common_identity": digest, "task_id": "finish", "task_instance_id": uid},
        "basis": digest, "binding": {"project":"acme", "design":"booking", "uid":uid, "revision":1, "digest":digest},
        "carried": [], "draft_ack": null,
    });
    fixture.write_lease(&lease);
    let report = fixture.native(&changed);
    assert_eq!(paths(&report, "verified"), Vec::<String>::new());
    assert_eq!(
        paths(&report, "ordinary"),
        ["index.md", "log.md", "designs/acme.md"]
    );
}

#[test]
fn synthetic_reports_match_pinned_v1_7_14() {
    let Some(python) = std::env::var_os("OAH_LEASE_FINISH_ORACLE_PYTHON") else {
        eprintln!("set OAH_LEASE_FINISH_ORACLE_PYTHON to enable the pinned release replay");
        return;
    };
    let fixture = Fixture::new();
    fixture.extract(&python);
    let sample: Value = serde_json::from_slice(&fixture.python(&python, "prepare", b"")).unwrap();
    let lease = &sample["lease"];
    let baseline = &sample["baseline"];
    let changed = &sample["changed"];
    fixture.write_lease(lease);
    fixture.set_history(lease, baseline, false);
    let check = || {
        let native = fixture.native(changed);
        assert_eq!(native, fixture.released(&python, changed));
        native
    };
    let report = check();
    assert_eq!(
        report["verified"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "part",
            "registry-readme",
            "pointer",
            "project-page",
            "acceptance",
            "manifest",
            "design-page"
        ]
    );
    for path in sample["historical"].as_array().unwrap() {
        assert_eq!(
            reason(&report, path),
            Some("an existing historical record changed")
        );
    }
    for path in sample["wiki_files"].as_array().unwrap() {
        assert!(!paths(&report, "verified").contains(&path.as_str().unwrap().to_owned()));
        assert_eq!(reason(&report, path), None);
    }
    fixture.set_history(lease, baseline, true);
    assert_eq!(check(), report);

    let config = fixture.root.join(".oah/config.toml");
    let config_bytes = fs::read(&config).unwrap();
    fs::write(
        &config,
        format!(
            "[wiki]\ndir = '{}'\n",
            fixture.root.join("handbook/notes").display()
        ),
    )
    .unwrap();
    assert_eq!(check(), report);
    fs::write(&config, config_bytes).unwrap();

    let page = fixture.root.join(sample["page"].as_str().unwrap());
    let project = fixture.root.join(sample["project"].as_str().unwrap());
    let readme = fixture.root.join(sample["readme"].as_str().unwrap());
    let current_page = fs::read(&page).unwrap();
    let current_project = fs::read(&project).unwrap();
    let current_readme = fs::read(&readme).unwrap();
    let nested = ".oah/designs/acme/booking/designs/acme/acme--booking.md";
    let nested_page = fixture.root.join(nested);
    fs::create_dir_all(nested_page.parent().unwrap()).unwrap();
    fs::write(&nested_page, &current_page).unwrap();
    let config_bytes = fs::read(&config).unwrap();
    fs::write(&config, "[wiki]\ndir = '.oah/designs/acme/booking'\n").unwrap();
    let candidates = json!([nested]);
    let overlap = fixture.native(&candidates);
    assert_eq!(overlap, fixture.released(&python, &candidates));
    assert_eq!(
        reason(&overlap, &json!(nested)),
        Some("an unknown design record name")
    );
    fs::write(&config, config_bytes).unwrap();

    let sibling = fixture.root.join(sample["sibling"].as_str().unwrap());
    let sibling_pointer = fs::read(&sibling).unwrap();
    fs::write(&sibling, b"{}\n").unwrap();
    let corrupt_sibling = check();
    assert_eq!(
        reason(&corrupt_sibling, &sample["project"]),
        Some("does not verify (DesignError)")
    );
    assert_eq!(reason(&corrupt_sibling, &sample["page"]), None);
    fs::write(&sibling, sibling_pointer).unwrap();

    #[cfg(unix)]
    {
        let linked = ".oah/designs/acme/booking/revisions/r7/linked.md";
        std::os::unix::fs::symlink(
            fixture.root.join(sample["new_part"].as_str().unwrap()),
            fixture.root.join(linked),
        )
        .unwrap();
        let candidates = json!([linked]);
        let native = fixture.native(&candidates);
        assert_eq!(native, fixture.released(&python, &candidates));
        assert_eq!(
            reason(&native, &json!(linked)),
            Some("deleted or not a regular file")
        );
        fs::remove_file(fixture.root.join(linked)).unwrap();
    }

    fs::write(&page, sample["old_page"].as_str().unwrap()).unwrap();
    let retired = check();
    assert_eq!(
        retired["verified"].as_array().unwrap().last().unwrap()["revision"],
        1
    );

    fs::write(
        &page,
        sample["old_page"].as_str().unwrap().replace('\n', "\r\n"),
    )
    .unwrap();
    fs::write(
        &project,
        [current_project.as_slice(), b"Changed user notes.\r\n"].concat(),
    )
    .unwrap();
    fs::write(
        &readme,
        [current_readme.as_slice(), b"Edited registry.\n"].concat(),
    )
    .unwrap();
    let edited = check();
    assert_eq!(
        reason(&edited, &sample["page"]),
        Some("not the page oah renders for any verified revision")
    );
    assert_eq!(
        reason(&edited, &sample["project"]),
        Some("the user's notes below the end marker changed")
    );
    assert_eq!(reason(&edited, &sample["readme"]), Some("not A's template"));

    fs::write(&page, current_page).unwrap();
    fs::write(
        &project,
        String::from_utf8(current_project.clone()).unwrap().replace(
            "<!-- OAH:DESIGN_LIST:BEGIN -->\r\n",
            "<!-- OAH:DESIGN_LIST:BEGIN -->\r\n- Injected.\r\n",
        ),
    )
    .unwrap();
    assert_eq!(
        reason(&check(), &sample["project"]),
        Some("not the list oah builds from the verified records")
    );
    fs::write(&project, &current_project).unwrap();
    fs::write(&readme, &current_readme).unwrap();

    let mut missing_page = baseline.clone();
    missing_page["project_page"] = json!({
        "state": "missing", "sha256": null, "tail_bytes": 0,
        "tail_sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "eol": "\n",
    });
    fixture.set_history(lease, &missing_page, false);
    assert_eq!(
        reason(&check(), &sample["project"]),
        Some("a new project page with user text below its end marker")
    );
    let end = b"<!-- OAH:DESIGN_LIST:END -->\r\n";
    let at = current_project
        .windows(end.len())
        .position(|bytes| bytes == end)
        .unwrap()
        + end.len();
    fs::write(&project, &current_project[..at]).unwrap();
    assert!(reason(&check(), &sample["project"]).is_none());
    fs::write(&project, &current_project).unwrap();

    let mut wrong_epoch = lease.clone();
    wrong_epoch["id"] = json!("later-epoch");
    fixture.write_lease(&wrong_epoch);
    for (event_lease, altered, has_digest) in [
        (lease, baseline.clone(), false),
        (&wrong_epoch, Value::Null, false),
        (&wrong_epoch, json!({}), false),
        (
            &wrong_epoch,
            {
                let mut other = baseline.clone();
                other["project_uid"] = json!("f".repeat(32));
                other
            },
            true,
        ),
        (
            &wrong_epoch,
            {
                let mut other = baseline.clone();
                other["head_at_start"] = Value::Null;
                other
            },
            true,
        ),
    ] {
        fixture.set_history(event_lease, &altered, false);
        let native = fixture.native(changed);
        let released = fixture.released(&python, changed);
        assert_eq!(native["baseline_digest"], released["baseline_digest"]);
        assert_eq!(native["baseline_digest"].is_string(), has_digest);
        assert_eq!(
            reason(&native, &sample["new_part"]),
            Some("does not verify (ValueError)")
        );
        assert_eq!(
            reason(&native, &sample["project"]),
            Some("no reliable start baseline or not an oah project page")
        );
        assert!(
            paths(&released, "verified").contains(&sample["new_part"].as_str().unwrap().to_owned())
        );
    }

    fixture.write_lease(lease);
    fixture.set_history(lease, baseline, false);
    let part = fixture.root.join(sample["new_part"].as_str().unwrap());
    fs::write(&part, "unverified part\n").unwrap();
    let corrupt = check();
    for field in ["new_part", "page", "project"] {
        assert_eq!(
            reason(&corrupt, &sample[field]),
            Some("does not verify (DesignError)")
        );
    }

    let mut lost = lease.clone();
    lost["head_at_start"] = json!("f".repeat(40));
    let mut lost_baseline = baseline.clone();
    lost_baseline["head_at_start"] = lost["head_at_start"].clone();
    fixture.write_lease(&lost);
    fixture.set_history(&lost, &lost_baseline, false);
    assert_eq!(
        reason(&check(), &sample["historical"][0]),
        Some("does not verify (ValueError)")
    );
}
