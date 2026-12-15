use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use oah_core::Coded;
use oah_core::fsx::Fingerprint;
use oah_core::paths::{Env, canonical_folder};
use oah_core::wiki::check_lease_wiki_maintenance;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PIN: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const SOURCE_TREE: &str = "0e531d129f81cfdb063115d017f23a641cbbd966";
const FOLDER: &str = "notes/Team Wiki";
const LOG: &str = "# Log\r\n\r\n<!-- OAH:LOG_INSERT_BELOW -->\r\n\r\n";
const ENTRY: &str = "## 2026-01-02 Test\r\n\r\n<!-- oah-task: finish -->\r\n";

fn command(env: &Env, program: impl AsRef<OsStr>, cwd: &Path) -> Command {
    let mut command = Command::new(program);
    command.current_dir(cwd).env_clear().envs(env.vars());
    command
}

fn git(env: &Env, cwd: &Path, args: &[&str]) -> Vec<u8> {
    let result = command(env, "git", cwd).args(args).output().unwrap();
    assert!(result.status.success(), "git {args:?}: {result:?}");
    result.stdout
}

fn reference(env: &Env, python: &OsStr, mode: &str, cwd: &Path, input: &[u8]) -> Vec<u8> {
    let mut child = command(env, python, cwd)
        .args([
            "-B",
            "-I",
            "-S",
            "-X",
            "utf8",
            "-c",
            include_str!("lease_wiki_maintenance_oracle.py"),
            mode,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{mode}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<[u8; 32]>> {
    fn visit(path: &Path, entries: &mut BTreeMap<PathBuf, Option<[u8; 32]>>) {
        let kind = path.symlink_metadata().unwrap().file_type();
        if kind.is_dir() {
            entries.insert(path.to_owned(), None);
            for entry in path.read_dir().unwrap() {
                visit(&entry.unwrap().path(), entries);
            }
        } else {
            assert!(kind.is_file(), "unexpected file type at {path:?}");
            entries.insert(
                path.to_owned(),
                Some(Sha256::digest(fs::read(path).unwrap()).into()),
            );
        }
    }
    let mut entries = BTreeMap::new();
    for entry in root.read_dir().unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() != "release" {
            visit(&entry.path(), &mut entries);
        }
    }
    entries
}

#[test]
fn finish_wiki_exemptions_match_the_record_and_lease_head() {
    let temp = tempfile::tempdir().unwrap();
    let sandbox = canonical_folder(temp.path()).unwrap();
    let main = sandbox.join("main");
    let linked = sandbox.join("recorded checkout");
    let wiki_state = main.join("state/wiki");
    let home = sandbox.join("home");
    fs::create_dir(&main).unwrap();
    fs::create_dir(&home).unwrap();
    let mut env = Env::new(&main).unwrap();
    for name in ["PATH", "SYSTEMROOT", "WINDIR", "PATHEXT", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) {
            env.set(name, value);
        }
    }
    for name in ["HOME", "USERPROFILE"] {
        env.set(name, &home);
    }
    env.set("OAH_STATE_DIR", "state");
    env.set("GIT_CONFIG_NOSYSTEM", "1");
    env.set("GIT_CONFIG_GLOBAL", home.join("absent-git-config"));
    env.set("GIT_AUTHOR_NAME", "Fixture");
    env.set("GIT_AUTHOR_EMAIL", "fixture@example.test");
    env.set("GIT_COMMITTER_NAME", "Fixture");
    env.set("GIT_COMMITTER_EMAIL", "fixture@example.test");
    git(&env, &main, &["init", "-q", "-b", "main", "--template="]);
    git(&env, &main, &["commit", "-qm", "initial", "--allow-empty"]);
    git(
        &env,
        &main,
        &["worktree", "add", "-qb", "lease", "../recorded checkout"],
    );

    let python = std::env::var_os("OAH_LEASE_WIKI_ORACLE_PYTHON");
    if let Some(python) = &python {
        let sources = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let tree = git(&env, sources, &["rev-parse", &format!("{PIN}:src/oah")]);
        assert_eq!(tree.trim_ascii(), SOURCE_TREE.as_bytes());
        let tar = git(&env, sources, &["archive", "--format=tar", PIN, "src/oah"]);
        reference(&env, python, "extract", &sandbox, &tar);
    }

    let observe = |name: &str, head: Option<&str>, allow_missing| {
        let before = snapshot(&sandbox);
        let native =
            match check_lease_wiki_maintenance(&env, &linked, "finish", head, allow_missing) {
                Ok(check) => json!({"exempt": check.exempt, "report": check.report}),
                Err(error) => {
                    let exit = if error.code() == "OAH_WIKI_MAINTENANCE_MISSING" {
                        1
                    } else {
                        69
                    };
                    assert_eq!(error.exit_code(), exit, "{name}");
                    json!({"code": error.code(), "message": error.message()})
                }
            };
        assert!(
            snapshot(&sandbox) == before,
            "native mutated the {name} fixture"
        );
        if let Some(python) = &python
            && name != "missing state and lock"
        {
            let input = json!({"root": linked, "head": head, "allow_missing": allow_missing});
            let bytes = reference(
                &env,
                python,
                "observe",
                &main,
                &serde_json::to_vec(&input).unwrap(),
            );
            let expected: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(native, expected, "v1.7.14 parity for {name}");
            assert!(
                snapshot(&sandbox) == before,
                "oracle mutated the {name} fixture"
            );
        }
        native
    };

    let write = |rel: &str, data: &str| {
        let path = linked.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    };
    let digest = |rel: &str| Fingerprint::of(&fs::read(linked.join(rel)).unwrap()).to_hex();
    let record = |outputs: &Value| {
        let row = json!({"task": "finish", "worktree": canonical_folder(&linked).unwrap(), "outputs": outputs});
        fs::write(wiki_state.join("maintenance.jsonl"), format!("{row}\n")).unwrap();
    };

    let none = json!({"exempt": [], "report": null});
    assert_eq!(observe("no wiki", None, false), none);
    write(".oah/config.toml", &format!("[wiki]\ndir = {FOLDER:?}\n"));
    write(FOLDER, "not a directory\n");
    assert_eq!(observe("configured path is a file", None, true), none);
    fs::remove_file(linked.join(FOLDER)).unwrap();
    let log = format!("{FOLDER}/log.md");
    let index = format!("{FOLDER}/index.md");
    let old = format!("{FOLDER}/log_archive_01.md");
    let new = format!("{FOLDER}/log_archive_100.md");
    let legacy = format!("{FOLDER}/log_archive_099.md");
    let other = format!("{FOLDER}/unrelated.md");
    write(&log, LOG);
    write(&index, "# Index\r\n");
    write(&old, LOG);
    git(&env, &linked, &["add", "--", ".oah", "notes"]);
    git(&env, &linked, &["commit", "-qm", "lease start"]);
    let head = git(&env, &linked, &["rev-parse", "HEAD"]);
    let head = Some(std::str::from_utf8(head.trim_ascii()).unwrap());

    let missing = observe("missing state and lock", head, false);
    assert_eq!(missing["code"], "OAH_WIKI_MAINTENANCE_MISSING");
    fs::create_dir_all(&wiki_state).unwrap();
    fs::write(wiki_state.join(".lock"), "").unwrap();
    assert_eq!(observe("missing record", head, false), missing);
    let override_ = observe("explicit override", head, true);
    assert_eq!(override_["exempt"], json!([]));
    assert_eq!(override_["report"]["override"], true);
    let problems = override_["report"]["problems"].as_array().unwrap();
    for (problem, word) in
        problems
            .iter()
            .zip(["0 log entries", "index.md has 0", "no maintenance record"])
    {
        assert!(problem.as_str().unwrap().contains(word), "{problem}");
    }
    assert_eq!(problems.len(), 3);

    write(&log, &format!("{LOG}{ENTRY}"));
    write(&index, "# Index\r\n\r\n- task finish: Test\r\n");
    write(&old, &format!("{LOG}## 2026-01-01 Archive updated\r\n"));
    write(&new, &format!("{LOG}## 2026-01-01 New archive\r\n"));
    write(&other, "# Unrelated page\r\n");
    let outputs =
        json!({&old: digest(&old), &new: digest(&new), &log: digest(&log), &index: digest(&index)});
    record(&outputs);
    let success = |paths: &[&String]| json!({"exempt": paths, "report": {"task": "finish", "exempt": paths.iter().map(|path| json!([path, outputs[*path]])).collect::<Vec<_>>()}});
    assert_eq!(
        observe("configured linked checkout and exact digests", head, false),
        success(&[&index, &log, &new])
    );
    write(
        ".oah/config.toml",
        &format!("[wiki]\ndir = {}\n", json!(linked.join(FOLDER))),
    );
    assert_eq!(
        observe("absolute configured path with override", head, true),
        success(&[&index, &log, &new])
    );
    assert_eq!(
        observe("unborn starting HEAD", None, false),
        success(&[&index, &log, &old, &new])
    );

    let mut unrelated = outputs.clone();
    unrelated[&other] = json!(digest(&other));
    record(&unrelated);
    assert_eq!(
        observe("unrelated page claimed as output", head, false)["code"],
        "OAH_WIKI_MAINTENANCE_MISSING"
    );
    let bad = observe("malformed outputs with override", head, true);
    assert_eq!(bad["exempt"], json!([]));
    assert!(
        bad["report"]["problems"][0]
            .as_str()
            .unwrap()
            .contains("has malformed outputs")
    );
    fs::write(wiki_state.join("maintenance.jsonl"), b"{\"torn\": true}").unwrap();
    let corrupt = observe("torn record with relative state path", head, true);
    assert_eq!(corrupt["exempt"], json!([]));
    assert!(
        corrupt["report"]["problems"][0]
            .as_str()
            .unwrap()
            .contains("incomplete final event line")
    );

    record(&outputs);
    write(&log, &format!("{LOG}{ENTRY}\r\nPost-maintenance edit\r\n"));
    write(&new, &format!("{LOG}## 2026-01-01 Changed new archive\r\n"));
    let stale = observe("altered outputs with override", head, true);
    assert_eq!(stale["exempt"], json!([]));
    assert!(
        stale["report"]["problems"][0]
            .as_str()
            .unwrap()
            .contains(&log)
    );
    assert!(
        stale["report"]["problems"][1]
            .as_str()
            .unwrap()
            .contains(&new)
    );
    assert_eq!(
        observe("altered outputs without override", head, false)["code"],
        "OAH_WIKI_MAINTENANCE_MISSING"
    );

    write(&log, LOG);
    write(&legacy, &format!("{LOG}{ENTRY}"));
    record(&json!({&legacy: digest(&legacy), &log: digest(&log)}));
    assert_eq!(
        observe("legacy task page kept outside exemptions", head, false),
        json!({
            "exempt": [&log], "report": {"task": "finish", "exempt": [[&log, digest(&log)]]},
        })
    );
}
