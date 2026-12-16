use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use oah_core::{design_sources::SourceReader, paths::Env};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const AT: &str = "2020-01-02T03:04:05+00:00";
const ABSENT: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const STAMP: &str = "0123456789abcdef0123456789abcdef";

fn hash(bytes: impl AsRef<[u8]>) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Fixture {
    _repo: tempfile::TempDir,
    env: Env,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let repo = tempfile::tempdir().unwrap();
        let mut env = Env::new(repo.path()).unwrap();
        for key in [
            "PATH",
            "PATHEXT",
            "SYSTEMROOT",
            "WINDIR",
            "TMP",
            "TEMP",
            "TMPDIR",
        ] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        let state = repo.path().join("state");
        env.set("OAH_STATE_DIR", &state);
        env.set("HOME", repo.path());
        env.set("USERPROFILE", repo.path());
        env.set("GIT_CONFIG_NOSYSTEM", "1");
        env.set(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
        env.set("GIT_ALLOW_PROTOCOL", "");
        let git = Command::new("git")
            .current_dir(env.cwd())
            .env_clear()
            .envs(env.vars())
            .args(["init", "-q", "--template="])
            .output()
            .unwrap();
        assert!(
            git.status.success(),
            "{}",
            String::from_utf8_lossy(&git.stderr)
        );
        Self {
            _repo: repo,
            env,
            state,
        }
    }

    fn write(&self, rel: &str, data: impl AsRef<[u8]>) {
        let path = self.state.join("sources").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn json(&self, rel: &str, value: &Value) {
        self.write(rel, serde_json::to_vec(value).unwrap());
    }

    fn addressed(&self, kind: &str, suffix: &str, data: &[u8]) -> String {
        let hash = hash(data);
        self.write(&format!("{kind}/{}/{hash}{suffix}", &hash[..2]), data);
        hash
    }

    fn snapshot(&self, spec: &Value, content: &str, release: Value, license: Value) -> String {
        let mut verification = spec.clone();
        let fields = verification.as_object_mut().unwrap();
        for key in ["id", "registration", "registered_at", "for", "spec_digest"] {
            fields.remove(key);
        }
        let content_key = format!("sha256:{}", hash(content));
        let body = json!({
            "version": 1, "kind": "oah-source-snapshot", "spec": verification,
            "spec_digest": spec["spec_digest"], "content_key": content_key, "verified": true,
            "files": [], "notices": [], "problems": [], "observed": {"release": release},
            "license": license,
        });
        format!(
            "sha256:{}",
            self.addressed("snapshots", ".json", &serde_json::to_vec(&body).unwrap())
        )
    }

    fn license(&self, bytes: &[u8]) -> Value {
        let sha = self.addressed("blobs", "", bytes);
        json!({
            "files": [{"path": "LICENSE", "blob": &sha[..40], "sha256": sha, "size": bytes.len()}],
            "scopes": [{"path": "src", "level": "", "files": ["LICENSE"], "nested": []}],
            "notices": [], "declared": null, "problems": [],
        })
    }

    fn compare(&self, case: &str, filter: Option<(&str, &str)>, allow: &[&str]) -> Value {
        let before = inventory(&self.state);
        let reader = SourceReader::open(&self.env).unwrap();
        let native = match reader.proposals(filter) {
            Ok(report) => serde_json::to_value(report).unwrap(),
            Err(error) => json!({"error": error.to_string()}),
        };
        assert_eq!(
            inventory(&self.state),
            before,
            "{case}: native changed state"
        );

        if let Some(source) = std::env::var_os("OAH_SOURCE_PROPOSALS_ORACLE_SRC") {
            let python = std::env::var_os("OAH_SOURCE_PROPOSALS_ORACLE_PYTHON").unwrap();
            let reference = Command::new(python)
                .current_dir(self.env.cwd())
                .env_clear()
                .envs(self.env.vars())
                .env("PYTHONPATH", source)
                .env("PYTHONIOENCODING", "utf-8")
                .args([
                    "-B",
                    "-c",
                    r#"
import json, os, sys
from oah.design.sources.check import Sources
from oah.design.sources.model import SourceError

sources = Sources(os.environ['OAH_STATE_DIR'], settings={'license_allow': json.loads(sys.argv[1])})
try:
    proposals, findings = sources.proposals(design=tuple(sys.argv[2:]) or None)
except SourceError as exc:
    result = {'error': str(exc)}
else:
    result = {'proposals': [item.to_json() for item in proposals],
              'findings': [item.to_json() for item in findings]}
print(json.dumps(result))
"#,
                ])
                .arg(serde_json::to_string(allow).unwrap())
                .args(filter.into_iter().flat_map(|(uid, name)| [uid, name]))
                .output()
                .unwrap();
            assert!(
                reference.status.success(),
                "{case}: {}",
                String::from_utf8_lossy(&reference.stderr)
            );
            assert_eq!(
                native,
                serde_json::from_slice::<Value>(&reference.stdout).unwrap(),
                "{case}"
            );
            assert_eq!(
                inventory(&self.state),
                before,
                "{case}: oracle changed state"
            );
            println!("v1.7.14 matched {case}");
        }
        native
    }
}

fn inventory(root: &Path) -> BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)> {
    fn walk(root: &Path, path: &Path, out: &mut BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)>) {
        if !path.exists() {
            return;
        }
        let meta = path.metadata().unwrap();
        out.insert(
            path.strip_prefix(root).unwrap().into(),
            (
                meta.modified().unwrap(),
                meta.is_file().then(|| fs::read(path).unwrap()),
            ),
        );
        if meta.is_dir() {
            for entry in path.read_dir().unwrap() {
                walk(root, &entry.unwrap().path(), out);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn registration(id: &str, track: &str) -> Value {
    let release = track == "release";
    let mut spec = json!({
        "provider": if release { "github" } else { "http" },
        "locator": if release { format!("https://github.com/example/{id}") }
                   else { format!("https://docs.example.invalid/{id}") },
        "track": track, "tag_prefix": if release { "pkg@" } else { "" },
        "channel": if release { "prerelease" } else { "stable" }, "ref": "", "paths": [],
        "manifest_path": null, "release_order": if release { "published" } else { "" },
        "selection_policy": release.then_some("release-selection-v2"),
        "verification_policy": "source-verification-v1",
    });
    spec["spec_digest"] = json!(format!(
        "sha256:{}",
        hash(serde_json::to_vec(&spec).unwrap())
    ));
    spec["id"] = json!(id);
    spec["registration"] = json!(STAMP);
    spec["registered_at"] = json!(AT);
    spec["for"] = json!([]);
    spec
}

fn head(spec: &Value, target: &str) -> Value {
    json!({
        "version": 1, "kind": "oah-source-head", "id": spec["id"], "registration": STAMP,
        "spec_digest": spec["spec_digest"], "generation": 3, "attempted_at": AT,
        "confirmed_at": AT, "outcome": "changed", "problems": [], "failure": null,
        "retry_after": null, "verified": {"snapshot": target, "at": AT}, "discovered": null,
        "seen": null, "observation": null, "selection": null,
    })
}

fn release(tag: &str, metadata: &str, pre: bool) -> Value {
    json!({
        "id": 2, "tag": tag, "tag_object": null, "commit": "2".repeat(40), "tree": "3".repeat(40),
        "prerelease": pre, "published_at": AT, "metadata_digest": metadata, "notes": null,
        "release_observation": ABSENT, "selection": ABSENT,
    })
}

fn reference(spec: &Value, from: &str) -> Value {
    json!({"id": spec["id"], "locator": spec["locator"], "spec_digest": spec["spec_digest"], "snapshot": from})
}

fn association(uid: &str, name: &str, sources: Vec<Value>) -> Value {
    json!({
        "version": 1, "kind": "oah-source-association", "project_uid": uid, "design": name, "project": "display",
        "current": {"revision": 2, "digest": ABSENT}, "accepted": {"revision": 1, "digest": ABSENT},
        "sources": sources, "generation": 3, "observed_at": AT, "policy": ABSENT, "conflict": null,
    })
}

#[test]
fn proposals_and_findings_match_saved_v1_7_14_state() {
    let f = Fixture::new();
    let allow = ["MIT"];
    let all = |case| f.compare(case, None, &allow);
    assert_eq!(
        all("absent state"),
        json!({"proposals": [], "findings": []})
    );
    assert!(!f.state.exists());

    let release_spec = registration("release", "release");
    let meta_spec = registration("metadata", "release");
    let docs = registration("docs", "doc");
    let missing = registration("missing", "doc");
    let corrupt = registration("corrupt", "doc");
    let discovered = registration("discovered", "doc");
    let registry = json!({
        "version": 1, "kind": "oah-sources-registry", "sources": {
            "release": release_spec, "metadata": meta_spec, "docs": docs, "missing": missing,
            "corrupt": corrupt, "discovered": discovered, "bad-registry-entry": 42,
        },
    });
    f.json("registry.json", &registry);

    let mit_text =
        include_str!("../../../LICENSE").replace("open-agent-harness contributors", "Acme");
    let mit = f.license(mit_text.as_bytes());
    let gpl = f.license(b"GNU GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007\n");
    let old_release = release("pkg@v1.5.0+build.01", ABSENT, false);
    let new_release = release("pkg@v1.6.0-rc.1", ABSENT, true);
    let old = f.snapshot(&release_spec, "old", old_release.clone(), mit.clone());
    let new = f.snapshot(&release_spec, "new", new_release, gpl);
    let meta_old = f.snapshot(&meta_spec, "meta old", old_release.clone(), mit.clone());
    let mut new_metadata = old_release;
    new_metadata["metadata_digest"] = json!("sha256:".to_owned() + &"2".repeat(64));
    let meta_new = f.snapshot(&meta_spec, "meta new", new_metadata, mit);
    let doc_old = f.snapshot(&docs, "doc old", Value::Null, Value::Null);
    let doc_new = f.snapshot(&docs, "doc new", Value::Null, Value::Null);
    let doc_same_key = f.snapshot(&discovered, "doc new", Value::Null, Value::Null);
    let corrupt_snapshot = format!("sha256:{}", f.addressed("snapshots", ".json", b"{}"));

    f.json("heads/release.json", &head(&release_spec, &new));
    f.json("heads/metadata.json", &head(&meta_spec, &meta_new));
    f.json("heads/docs.json", &head(&docs, &doc_new));
    let mut missing_head = head(&missing, ABSENT);
    missing_head["problems"] = json!(["path-missing", "ref-missing"]);
    f.json("heads/missing.json", &missing_head);
    f.write("heads/corrupt.json", b"{}");
    let mut discovered_head = head(&discovered, &doc_same_key);
    discovered_head["discovered"] = json!({"snapshot": corrupt_snapshot, "at": AT});
    f.json("heads/discovered.json", &discovered_head);

    let mut wrong = reference(&docs, &doc_old);
    wrong["spec_digest"] = json!(ABSENT);
    let mut null_snapshot = reference(&docs, ABSENT);
    null_snapshot.as_object_mut().unwrap().remove("snapshot");
    let mut designs = json!({"version": 1, "kind": "oah-sources-designs", "designs": {
        "a-key": association("uid-é", "대시", vec![
            reference(&meta_spec, &meta_old), reference(&release_spec, &old), wrong,
            reference(&docs, &doc_old), reference(&docs, &doc_new), reference(&docs, &doc_same_key),
            reference(&docs, ABSENT), reference(&docs, &corrupt_snapshot), null_snapshot,
            reference(&missing, ABSENT), reference(&corrupt, ABSENT), reference(&discovered, ABSENT),
            json!({"id": "bad-registry-entry"}), json!({"id": "unregistered"}),
        ]),
        "m-key": {"version": 1, "kind": "oah-source-association", "generation": true, "sources": []},
        "z-key": association("uid-2", "dashboard", vec![reference(&docs, &doc_old)]),
    }});
    f.json("designs.json", &designs);
    let first = all("mixed state and ordering");
    let proposals = first["proposals"].as_array().unwrap();
    assert_eq!(proposals.len(), 7);
    assert_eq!(proposals[0]["kind"], "release-metadata-changed");
    assert_eq!(proposals[0]["labels"], json!(["semver-pre"]));
    assert_eq!(proposals[1]["kind"], "new-release");
    assert_eq!(
        proposals[1]["labels"],
        json!(["semver-minor", "prerelease", "license eligible -> excluded"])
    );
    assert_eq!(proposals[2]["kind"], "content-changed");
    assert_eq!(proposals[5]["from_snapshot"], "None");
    assert_eq!(proposals[6]["uid"], "uid-2");
    let kinds: Vec<_> = first["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "locator-mismatch",
            "snapshot-missing",
            "snapshot-missing",
            "snapshot-missing",
            "attention",
            "state-corrupt",
            "state-corrupt",
            "unregistered",
            "unregistered",
            "state-corrupt"
        ]
    );

    let key = |index: usize| proposals[index]["key"].as_str().unwrap();
    f.json(
        "dismissals.json",
        &json!({"version": 1, "dismissed": {
            (key(0)): [], (key(1)): {"reason": "deferred for review", "at": AT}, (key(2)): true,
            (key(3)): {"reason": 7},
        }}),
    );
    let dismissed = all("dismissed and malformed dismissal entries");
    assert_eq!(dismissed["proposals"][0]["status"], "open");
    assert_eq!(dismissed["proposals"][1]["reason"], "deferred for review");
    assert_eq!(dismissed["proposals"][2]["status"], "dismissed");
    assert_eq!(dismissed["proposals"][3]["reason"], 7);
    assert_eq!(
        dismissed["proposals"][1]["assessment"]["jev"],
        "unused(not-assessed)"
    );

    let filter = Some(("uid-2", "dashboard"));
    let filtered = f.compare("design by UID and key", filter, &allow);
    assert_eq!(filtered["proposals"], json!([dismissed["proposals"][6]]));
    assert_eq!(filtered["findings"].as_array().unwrap().len(), 1);
    let no_match = f.compare(
        "display name is not a UID",
        Some(("display", "dashboard")),
        &allow,
    );
    assert_eq!(no_match["proposals"], json!([]));
    assert_eq!(no_match["findings"], filtered["findings"]);

    designs["designs"]["a-key"]["generation"] = json!(4);
    designs["designs"]["a-key"]["observed_at"] = Value::Null;
    f.json("designs.json", &designs);
    assert_eq!(
        all("association digest ignores publication metadata"),
        dismissed
    );
    fs::create_dir(f.env.cwd().join(".oah")).unwrap();
    fs::write(
        f.env.cwd().join(".oah/config.toml"),
        "[sources]\nlicense_allow = []\n",
    )
    .unwrap();
    let policy = f.compare(
        "current license policy reclassifies both snapshots",
        None,
        &[],
    );
    assert_eq!(
        policy["proposals"][1]["labels"],
        json!(["semver-minor", "prerelease"])
    );
    assert_eq!(policy["proposals"][1]["key"], key(1));
    fs::remove_file(f.env.cwd().join(".oah/config.toml")).unwrap();

    designs["designs"]["a-key"]["sources"]
        .as_array_mut()
        .unwrap()
        .insert(0, Value::Null);
    f.json("designs.json", &designs);
    let malformed = SourceReader::open(&f.env).unwrap().proposals(None).unwrap();
    assert_eq!(malformed.proposals.len(), proposals.len());
    assert_eq!(malformed.findings[0].kind, "state-corrupt");
    assert!(
        malformed.findings[0]
            .detail
            .contains("malformed source reference")
    );

    f.json("registry.json", &json!({"version": 9}));
    let invalid_registry = all("registry envelope is a read error");
    assert!(
        invalid_registry["error"]
            .as_str()
            .unwrap()
            .contains("registry.json")
    );
    f.json("dismissals.json", &json!({"version": 1, "dismissed": []}));
    let invalid_dismissals = all("malformed dismissal envelope precedes registry error");
    assert_eq!(invalid_dismissals["findings"][0]["kind"], "state-corrupt");
    assert!(
        invalid_dismissals["findings"][0]["detail"]
            .as_str()
            .unwrap()
            .starts_with("dismissals.json:")
    );
    f.write("designs.json", b"{\"version\":1,\"version\":1}");
    let invalid_designs = all("malformed association cache precedes dismissal finding");
    assert!(
        invalid_designs["findings"][0]["detail"]
            .as_str()
            .unwrap()
            .starts_with("designs.json:")
    );
}
