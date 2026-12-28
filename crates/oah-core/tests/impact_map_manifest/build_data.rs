use super::*;
use oah_core::project_tools::impact_map_manifest::{Current, build_data};

fn fixture() -> Repo {
    let repo = Repo::new("sha1").unwrap();
    for (path, text) in [
        (
            ".oah/config.toml",
            "[impact]\nhistory_limit = 3\nsql_dialect = 'postgres'\n",
        ),
        ("src/alpha.py", "account = 'ACCOUNTS'\n"),
        ("src/x", "content\n"),
        ("src/reused.txt", "[[[src/alpha.py]]]\n"),
        ("migrations/01.sql", "CREATE TABLE accounts (id int);\n"),
        (
            "notes/refs.md",
            "src\\x\nsrc\\x tracked.txt\n[[src/alpha.py#heading]]\n",
        ),
        (
            ".github/workflows/verify.yml",
            "run: python src/alpha.py | rg ok\nrun: sha256sum src/alpha.py\n",
        ),
        ("tests/check.py", "alpha accounts\n"),
        ("package.json", "{}\n"),
    ] {
        put(&repo.root, path, text.as_bytes());
    }
    repo.git(["add", "."]);
    repo.git(["commit", "-qm", "inventory"]);
    repo.git(["commit", "-qm", "empty", "--allow-empty"]);
    put(
        &repo.root,
        ".oah/tasks/verify/GATES.md",
        b"CHECK: python src/alpha.py\n",
    );
    put(&repo.root, "ignored.txt", b"alpha accounts\n");
    put(&repo.root, "data.bin", b"alpha accounts\0\n");
    put(&repo.root, "utf8.txt", b"\xff accounts \xff alpha \xff\r\n");
    put(&repo.root, "work.txt", b"accounts\n");
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    std::os::unix::fs::symlink("src/alpha.py", repo.root.join("excluded-link")).unwrap();
    repo
}

fn update(repo: &Repo) {
    put(&repo.root, "src/alpha.py", b"customers = 'ACCOUNTS'\n");
    put(
        &repo.root,
        "migrations/01.sql",
        b"CREATE TABLE customers (id int);\n",
    );
    fs::remove_file(repo.root.join("remove.txt")).unwrap();
    put(
        &repo.root,
        "untracked.txt",
        b"CUSTOMERS, src/alpha.py, accounts_extra\n",
    );
    put(&repo.root, "staged.txt", b"[[src/alpha.py]]\n");
    repo.git(["add", "staged.txt"]);
}

fn snapshot(repo: &Repo, prior: Option<&(Current, Value)>) -> (Current, Value) {
    let (session, id) = repo.open(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let current = capture(&ctx, &id, LEGACY).unwrap();
    let inputs = prior.map(|(current, _)| json!(current.inputs));
    let previous = prior
        .zip(inputs.as_ref())
        .map(|((_, value), keys)| (value, keys.as_object().unwrap()));
    let data = build_data(&ctx, &id, &current, LEGACY, previous).unwrap();
    (current, Value::Object(data))
}

#[test]
fn uses_checked_worktree_inputs_and_deterministic_rows() {
    let repo = fixture();
    let initial = snapshot(&repo, None);
    let data = &initial.1;
    let hits = data["hits"]["src/alpha.py"].as_array().unwrap();
    for row in [
        json!([".github/workflows/verify.yml", 1, "exec"]),
        json!([".github/workflows/verify.yml", 2, "pin"]),
        json!(["notes/refs.md", 3, "wikilink"]),
        json!(["src/reused.txt", 1, "wikilink"]),
    ] {
        assert!(hits.contains(&row), "{row}: {hits:?}");
    }
    assert_eq!(data["hits"]["src/x"], json!([["notes/refs.md", 2, ""]]));
    assert_eq!(data["files"][".github/workflows/verify.yml"], "workflow");
    assert_eq!(data["files"]["package.json"], "manifest");
    assert_eq!(data["files"]["tests/check.py"], "test");
    assert_eq!(data["files"]["migrations/01.sql"], "migration");
    assert_eq!(data["files"][".oah/config.toml"], "config");
    assert_eq!(data["files"]["notes/refs.md"], "doc");
    assert_eq!(data["files"]["src/alpha.py"], "code");
    assert_eq!(data["history"].as_array().unwrap().len(), 2);
    assert!(
        initial
            .0
            .manifest
            .ledgers
            .contains_key(".oah/tasks/verify/GATES.md")
    );
    assert!(data["files"].get(".oah/tasks/verify/GATES.md").is_none());
    assert!(data["files"].get("ignored.txt").is_none());
    assert!(
        data["db_hits"]["accounts"]
            .as_array()
            .unwrap()
            .contains(&json!(["utf8.txt", 1]))
    );
    assert!(
        !data["db_hits"]["accounts"]
            .as_array()
            .unwrap()
            .contains(&json!(["data.bin", 1]))
    );
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert_eq!(data["excluded_paths"], json!(["excluded-link"]));
    update(&repo);
    let full = snapshot(&repo, None);
    let refreshed = snapshot(&repo, Some(&initial));
    assert_eq!(full, refreshed);
    assert!(full.1["files"].get("remove.txt").is_none());
    assert_eq!(
        full.1["db_hits"]["customers"],
        json!([
            ["migrations/01.sql", 1],
            ["src/alpha.py", 1],
            ["untracked.txt", 1]
        ])
    );
    assert_eq!(snapshot(&repo, Some(&full)), full);
}

#[test]
fn recomputes_unchanged_slash_hits_when_the_needle_set_moves() {
    let repo = fixture();
    put(&repo.root, "note.txt", b"src\\x marker.txt\n");
    let initial = snapshot(&repo, None);
    assert!(
        !initial.1["hits"]["src/x"]
            .as_array()
            .unwrap()
            .contains(&json!(["note.txt", 1, ""]))
    );
    put(&repo.root, "marker.txt", b"");
    let expected = snapshot(&repo, None);
    assert_eq!(snapshot(&repo, Some(&initial)), expected);
    assert!(
        expected.1["hits"]["src/x"]
            .as_array()
            .unwrap()
            .contains(&json!(["note.txt", 1, ""]))
    );
    fs::remove_file(repo.root.join("marker.txt")).unwrap();
    assert_eq!(snapshot(&repo, Some(&expected)), initial);
}

#[test]
fn refuses_a_different_branch_at_the_same_commit_and_cancellation() {
    let repo = fixture();
    let (session, id) = repo.open(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let current = capture(&ctx, &id, LEGACY).unwrap();
    repo.git(["switch", "-q", "-c", "same-commit"]);
    assert_eq!(
        build_data(&ctx, &id, &current, LEGACY, None).unwrap_err(),
        Error::ChangedDuringCapture
    );
    cancel.cancel();
    assert_eq!(
        build_data(&ctx, &id, &current, LEGACY, None).unwrap_err(),
        Error::Cancelled
    );
}

#[test]
fn uses_configured_globs_and_history_without_materializing_state() {
    let repo = fixture();
    put(
        &repo.root,
        ".oah/config.toml",
        b"[impact]\nhistory_limit = 1\nkinds = [['workflow', ['notes/**']], ['doc', ['**/*.md']]]\ndb_globs = ['schemas/**/*.ddl']\nsql_dialect = 'mysql'\n",
    );
    put(
        &repo.root,
        "schemas/accounts.ddl",
        b"CREATE TABLE `orders` (id int);\n",
    );
    let (_, data) = snapshot(&repo, None);
    assert_eq!(data["history"], json!([]));
    assert_eq!(data["files"]["notes/refs.md"], "workflow");
    assert_eq!(data["files"]["migrations/01.sql"], "code");
    assert_eq!(
        data["db_hits"]["orders"],
        json!([["schemas/accounts.ddl", 1]])
    );
    assert!(!repo.root.join(".git/oah").exists());

    put(
        &repo.root,
        ".oah/config.toml",
        b"[impact]\nhistory_limit = 10001\n",
    );
    let (session, id) = repo.open(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let current = capture(&ctx, &id, LEGACY).unwrap();
    assert_eq!(
        build_data(&ctx, &id, &current, LEGACY, None).unwrap_err(),
        Error::Limit
    );
    assert!(!repo.root.join(".git/oah").exists());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn refuses_path_movement_between_capture_and_build() {
    use std::os::unix::fs::symlink;

    let repo = fixture();
    let (session, id) = repo.open(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let current = capture(&ctx, &id, LEGACY).unwrap();
    fs::remove_file(repo.root.join("src/alpha.py")).unwrap();
    put(repo.env.cwd(), "replacement.py", b"outside\n");
    symlink(
        repo.env.cwd().join("replacement.py"),
        repo.root.join("src/alpha.py"),
    )
    .unwrap();
    assert_eq!(
        build_data(&ctx, &id, &current, LEGACY, None).unwrap_err(),
        Error::ChangedDuringCapture
    );
}

const ORACLE_BUILD: &str = r#"
from hashlib import sha256
import json
from pathlib import Path
import sys

assert sys.version_info[:2] == (3, 14)
src = Path(sys.argv[1]).resolve() / 'src'
assert sha256((src / 'oah/impact/mapstore.py').read_bytes()).hexdigest() == 'fa185e534d27dbe387e85046bec473ed40c95d7bfa99001489f30a2d04a3277f'
sys.path.insert(0, str(src))
from oah import __version__, project_tools_impact as impact
from oah.impact import mapstore

assert __version__ == '1.7.14'
root = Path(sys.argv[2]).resolve()
settings = impact._bounded_settings(root)
manifest, inputs = mapstore.take_manifest(root, settings)
old = json.loads(Path(sys.argv[3]).read_bytes()) if len(sys.argv) == 4 else None
full = mapstore.build_data(root, None, settings, inputs=inputs, head=manifest['head'])
full['excluded_paths'] = manifest['excluded_paths']
data = full
if old is not None:
    data, _ = mapstore.refresh_data(root, old['data'], old['inputs'], inputs, manifest['head'], settings)
    data['excluded_paths'] = manifest['excluded_paths']
print(json.dumps(dict(full=full, data=data, inputs=inputs)))
"#;

fn reference(repo: &Repo, prior: Option<&Path>) -> Value {
    let checkout = std::env::var_os("OAH_IMPACT_ORACLE").unwrap();
    let python = std::env::var_os("OAH_IMPACT_PYTHON").unwrap_or_else(|| "python3.14".into());
    let output = Command::new(python)
        .env_clear()
        .envs(repo.env.vars())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(repo.env.cwd())
        .args(["-c", ORACLE_BUILD])
        .arg(checkout)
        .arg(&repo.root)
        .args(prior)
        .output()
        .unwrap();
    serde_json::from_slice(&success(output)).unwrap()
}

#[test]
#[ignore = "requires CPython 3.14 and the pinned release checkout via OAH_IMPACT_ORACLE"]
fn complete_data_matches_release_for_initial_and_refreshed_worktrees() {
    let repo = fixture();
    let old = snapshot(&repo, None);
    let expected = reference(&repo, None);
    assert_eq!(json!(old.0.inputs), expected["inputs"]);
    assert_eq!(old.1, expected["full"]);
    let prior = repo.env.cwd().join("prior.json");
    fs::write(&prior, serde_json::to_vec(&expected).unwrap()).unwrap();
    update(&repo);
    let expected = reference(&repo, Some(&prior));
    let (current, data) = snapshot(&repo, Some(&old));
    assert_eq!(expected["full"], expected["data"]);
    assert_eq!(json!(current.inputs), expected["inputs"]);
    assert_eq!(data, expected["full"]);
    assert_eq!(snapshot(&repo, None), (current, data));
}

#[test]
fn large_binary_media_and_fonts_bypass_text_capture_limit() {
    use oah_core::project_tools::impact_map_manifest::snapshot as revision_snapshot;
    use oah_core::project_tools::impact_map_store::MAP_LIMIT;

    let repo = fixture();
    let half_plus = (MAP_LIMIT as u64 / 2) + (1 << 20);
    for rel in ["apps/web/public/showreel.mp4", "apps/web/public/hero.png"] {
        let path = repo.root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = fs::File::create(&path).unwrap();
        file.set_len(half_plus).unwrap();
    }
    repo.git([
        "add",
        "apps/web/public/showreel.mp4",
        "apps/web/public/hero.png",
    ]);
    repo.git(["commit", "-m", "add large binary media"]);

    let untracked_mp4 = repo.root.join("apps/web/public/draft.mp4");
    fs::File::create(&untracked_mp4)
        .unwrap()
        .set_len(half_plus)
        .unwrap();

    let (session, id) = repo.open(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);

    let current =
        capture(&ctx, &id, LEGACY).expect("capture with >64MiB binary assets must succeed");
    assert!(current.inputs.contains_key("apps/web/public/showreel.mp4"));
    assert!(current.inputs.contains_key("apps/web/public/draft.mp4"));
    assert!(
        current.inputs["apps/web/public/draft.mp4"].starts_with("sha256:"),
        "untracked binary asset must still be fingerprinted via streaming sha256"
    );

    let built = build_data(&ctx, &id, &current, LEGACY, None)
        .expect("build_data with >64MiB binary assets must succeed");
    assert_eq!(built["files"]["apps/web/public/showreel.mp4"], "code");
    assert_eq!(built["files"]["apps/web/public/hero.png"], "code");
    assert_eq!(built["files"]["apps/web/public/draft.mp4"], "code");
    assert_eq!(built["files"]["src/alpha.py"], "code");

    let rev = revision_snapshot(&ctx, &id, "HEAD", LEGACY)
        .expect("revision snapshot with >64MiB binary assets must succeed");
    assert_eq!(rev.data["files"]["apps/web/public/showreel.mp4"], "code");
    assert_eq!(rev.data["files"]["apps/web/public/hero.png"], "code");
}

#[test]
fn exclude_globs_omits_matched_paths_and_preserves_legacy_tool_when_empty() {
    use oah_core::project_tools::impact_map_manifest::snapshot as revision_snapshot;

    let repo = fixture();
    put(
        &repo.root,
        "public/showcase/big.txt",
        b"large generated text\n",
    );
    repo.git(["add", "public/showcase/big.txt"]);
    repo.git(["commit", "-m", "add showcase file"]);

    let (session, id) = repo.open(&repo.root, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let baseline = capture(&ctx, &id, LEGACY).unwrap();
    assert!(baseline.inputs.contains_key("public/showcase/big.txt"));

    // Empty exclude_globs must preserve the exact legacy tool identity.
    put(
        &repo.root,
        ".oah/config.toml",
        b"[impact]\nhistory_limit = 3\nsql_dialect = 'postgres'\nexclude_globs = []\n",
    );
    let empty_cfg = capture(&ctx, &id, LEGACY).unwrap();
    assert_eq!(empty_cfg.manifest.tool, baseline.manifest.tool);

    // Non-empty exclude_globs excludes matched paths across worktree and revision snapshots.
    put(
        &repo.root,
        ".oah/config.toml",
        b"[impact]\nhistory_limit = 3\nsql_dialect = 'postgres'\nexclude_globs = ['public/showcase/**']\n",
    );
    let filtered = capture(&ctx, &id, LEGACY).unwrap();
    assert_ne!(filtered.manifest.tool, baseline.manifest.tool);
    assert!(!filtered.inputs.contains_key("public/showcase/big.txt"));
    let built = build_data(&ctx, &id, &filtered, LEGACY, None).unwrap();
    assert!(built["files"].get("public/showcase/big.txt").is_none());
    assert_eq!(built["files"]["src/alpha.py"], "code");

    let rev = revision_snapshot(&ctx, &id, "HEAD", LEGACY).unwrap();
    assert!(rev.data["files"].get("public/showcase/big.txt").is_none());
    assert_eq!(rev.data["files"]["src/alpha.py"], "code");
}
