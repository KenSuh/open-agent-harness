use std::collections::BTreeSet;

use super::*;
use oah_core::error::Coded;
use oah_core::project_tools::impact_map_manifest::{resolve_rev, snapshot};

struct Fixture {
    repo: Repo,
    state: PathBuf,
    old: String,
    new: String,
    blob: String,
}

impl Fixture {
    fn new(format: &str) -> Option<Self> {
        let repo = Repo::new(format)?;
        let sha = |rev| {
            String::from_utf8(success(repo.run_git(["rev-parse", rev])))
                .unwrap()
                .trim()
                .to_owned()
        };
        for (path, bytes) in [
            ("src/alpha.py", &b"query = 'ACCOUNTS'\n"[..]),
            ("docs/notes.md", b"[[src/alpha.py]] remove.txt\n"),
            ("café.md", "[[src/alpha.py]] accounts\n".as_bytes()),
            (
                "db/schema.sql",
                b"CREATE TABLE accounts (id int);\nSELECT * FROM accounts;\n",
            ),
            ("db/partial.sql", b"CREATE TABLE broken (id int;\n"),
            ("payload.bin", b"alpha accounts\0\n"),
            ("link-text", b"src/alpha.py"),
        ] {
            put(&repo.root, path, bytes);
        }
        repo.git(["add", "."]);
        let blob = sha(":link-text");
        let gitlink = sha("HEAD");
        repo.git([
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("120000,{blob},link"),
        ]);
        repo.git([
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{gitlink},dependency"),
        ]);
        repo.git(["commit", "-qm", "before edits"]);
        let old = sha("HEAD");
        repo.git(["tag", "-a", "saved", "-m", "old commit", &old]);
        repo.git(["update-ref", "refs/remotes/origin/main", &old]);
        repo.git(["config", "branch.main.remote", "origin"]);
        repo.git(["config", "branch.main.merge", "refs/heads/main"]);
        repo.git([
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ]);
        repo.git(["pack-refs", "--all"]);

        put(&repo.root, "src/alpha.py", b"query = 'CUSTOMERS'\n");
        put(
            &repo.root,
            "db/schema.sql",
            b"CREATE TABLE customers (id int);\n",
        );
        repo.git(["add", "src/alpha.py", "db/schema.sql"]);
        repo.git(["rm", "-q", "remove.txt"]);
        repo.git(["commit", "-qm", "after edits"]);
        let new = sha("HEAD");
        repo.git(["commit", "-qm", "empty", "--allow-empty"]);

        put(&repo.root, "src/alpha.py", b"working bytes only\n");
        fs::remove_file(repo.root.join("db/schema.sql")).unwrap();
        put(&repo.root, "staged.txt", b"accounts alpha\n");
        repo.git(["add", "staged.txt"]);
        put(&repo.root, "untracked.txt", b"customers alpha\n");
        put(
            &repo.root,
            ".oah/config.toml",
            b"[impact]\nhistory_limit = 3\nsql_dialect = 'postgres'\n",
        );

        let state = repo.env.cwd().join("state");
        put(&state, "impact/existing.json", b"state sentinel\n");
        Some(Self {
            repo,
            state,
            old,
            new,
            blob,
        })
    }

    fn bytes(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn collect(root: &Path, files: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in fs::read_dir(root).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    collect(&path, files);
                } else {
                    files.push((path.clone(), fs::read(path).unwrap()));
                }
            }
        }
        let mut files = Vec::new();
        collect(&self.repo.root, &mut files);
        collect(&self.state, &mut files);
        files.sort_unstable();
        files
    }

    fn compare(&self, use_oracle: bool) {
        let before = self.bytes();
        let (session, id) = self.repo.open(&self.repo.root, Some(&self.state));
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);
        let old = snapshot(&ctx, &id, "saved", LEGACY).unwrap();
        let current = snapshot(&ctx, &id, "HEAD", LEGACY).unwrap();
        assert_eq!(old.info.commit, self.old);
        assert_eq!(old.info.action, "ephemeral");
        assert_eq!(
            old.info.changed,
            old.data["files"].as_object().unwrap().len()
        );
        assert_eq!(old.info.excluded_paths, BTreeSet::from(["link".to_owned()]));
        assert!(!old.info.sql_unparsed.is_empty());
        assert_eq!(old.info.warnings.len(), 1 + old.info.sql_unparsed.len());
        assert_eq!(old.data["files"]["remove.txt"], "doc");
        assert!(old.data["files"].get("dependency").is_none());
        assert!(old.data["files"].get("link").is_none());
        assert_eq!(
            old.data["db"]["entities"]["db_table:accounts"]["name"],
            "accounts"
        );
        assert!(
            old.data["db_hits"]["accounts"]
                .as_array()
                .unwrap()
                .contains(&json!(["src/alpha.py", 1]))
        );
        assert!(current.data["files"].get("remove.txt").is_none());
        assert!(current.data["files"].get("staged.txt").is_none());
        assert!(current.data["files"].get("untracked.txt").is_none());
        assert!(current.data["files"].get(".oah/config.toml").is_none());
        assert_eq!(
            current.data["db_hits"]["customers"],
            json!([["db/schema.sql", 1], ["src/alpha.py", 1]])
        );
        assert_eq!(current.data["history"][0][0], self.new);
        let cases = [
            ("saved", Ok(self.old.as_str())),
            (&self.old[..12], Ok(self.old.as_str())),
            ("HEAD~1", Ok(self.new.as_str())),
            ("HEAD@{1}", Ok(self.new.as_str())),
            ("@{u}", Ok(self.old.as_str())),
            ("refs/heads/main", Ok(current.info.commit.as_str())),
            ("unavailable-ref", Err("OAH_IMPACT_BAD_REF")),
            ("--another-option", Err("OAH_IMPACT_BAD_REF")),
            (self.blob.as_str(), Err("OAH_IMPACT_BAD_REF")),
        ];
        let refs = cases.map(|(rev, _)| rev);
        let oracle = use_oracle.then(|| reference(self, &refs));
        for (i, (rev, expected)) in cases.into_iter().enumerate() {
            let sha = resolve_rev(&ctx, &id, rev);
            let map = snapshot(&ctx, &id, rev, LEGACY);
            match expected {
                Ok(expected) => {
                    assert_eq!(sha.unwrap(), expected, "{rev}");
                    let map = map.unwrap();
                    assert_eq!(map.info.commit, expected, "{rev}");
                    if let Some(oracle) = &oracle {
                        assert_eq!(map.data, oracle[i]["data"], "{rev} data");
                        assert_eq!(
                            json!(map.info),
                            oracle[i]["info"],
                            "{rev} identity and coverage"
                        );
                    }
                }
                Err(code) => {
                    assert_eq!(sha.unwrap_err().code(), code, "{rev}");
                    assert_eq!(map.unwrap_err().code(), code, "{rev}");
                    if let Some(oracle) = &oracle {
                        assert_eq!(oracle[i]["error"], code, "{rev}");
                    }
                }
            }
        }
        assert_eq!(self.bytes(), before);
        assert!(!self.repo.root.join(".git/oah").exists());
    }
}

#[test]
fn revision_snapshot_uses_immutable_commit_data_and_preserves_files() {
    Fixture::new("sha1").unwrap().compare(false);
    if let Some(sha256) = Fixture::new("sha256") {
        sha256.compare(false);
    }
}

#[test]
fn revision_snapshot_resolves_selected_linked_worktree_head() {
    let fixture = Fixture::new("sha1").unwrap();
    let linked = fixture.repo.env.cwd().join("linked");
    fixture.repo.git([
        OsStr::new("worktree"),
        OsStr::new("add"),
        OsStr::new("--detach"),
        linked.as_os_str(),
        OsStr::new(&fixture.old),
    ]);
    let marker = fs::read(linked.join(".git")).unwrap();
    let before = fixture.bytes();
    let (session, id) = fixture.repo.open(&linked, None);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let linked_head = snapshot(&ctx, &id, "HEAD", LEGACY).unwrap();
    let main = snapshot(&ctx, &id, "main~1", LEGACY).unwrap();
    assert_eq!(linked_head.info.commit, fixture.old);
    assert_eq!(main.info.commit, fixture.new);
    assert_eq!(fs::read(linked.join(".git")).unwrap(), marker);
    assert_eq!(fixture.bytes(), before);
}

#[test]
#[ignore = "requires the pinned OAH_IMPACT_ORACLE v1.7.14 source and Python 3.14"]
fn revision_snapshot_matches_pinned_v1_7_14() {
    Fixture::new("sha1").unwrap().compare(true);
}

const ORACLE: &str = r#"
from hashlib import sha256
import json
from pathlib import Path
import sys

assert sys.version_info[:2] == (3, 14)
src = Path(sys.argv[1]).resolve() / 'src'
assert sha256((src / 'oah/impact/mapstore.py').read_bytes().replace(b'\r\n', b'\n')).hexdigest() == 'fa185e534d27dbe387e85046bec473ed40c95d7bfa99001489f30a2d04a3277f'
sys.path.insert(0, str(src))
from oah import __version__
from oah.impact import ImpactError, mapstore

assert __version__ == '1.7.14'
root = Path(sys.argv[2]).resolve()
results = []
for rev in sys.argv[3:]:
    try:
        info, data = mapstore.snapshot(root, rev)
        assert mapstore.resolve_rev(root, rev) == info.commit
        results.append(dict(info=info.to_json(), data=data))
    except ImpactError as err:
        results.append(dict(error=err.code))
print(json.dumps(results))
"#;

fn reference(fixture: &Fixture, refs: &[&str]) -> Value {
    let checkout = std::env::var_os("OAH_IMPACT_ORACLE").unwrap();
    let python = std::env::var_os("OAH_IMPACT_PYTHON").unwrap_or_else(|| "python3.14".into());
    let repo = &fixture.repo;
    let output = Command::new(python)
        .env_clear()
        .envs(repo.env.vars())
        .env("OAH_STATE_DIR", &fixture.state)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(repo.env.cwd())
        .args(["-c", ORACLE])
        .arg(checkout)
        .arg(&repo.root)
        .args(refs)
        .output()
        .unwrap();
    serde_json::from_slice(&success(output)).unwrap()
}
