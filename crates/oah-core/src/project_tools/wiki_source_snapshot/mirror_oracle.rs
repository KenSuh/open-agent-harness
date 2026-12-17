use super::*;

#[test]
#[ignore = "requires CPython 3.14.4 and the published OAH_WIKI_SNAPSHOT_ORACLE checkout"]
fn staged_generations_match_the_published_writer_and_reader() {
    let checkout = PathBuf::from(std::env::var_os("OAH_WIKI_SNAPSHOT_ORACLE").unwrap());
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        let prepared = f.prepare();
        assert_eq!(reopen(&f, &prepared).len(), 2);
        let mirror = f.generation.join("mirror");
        let dates = f.repo.git(
            &mirror,
            &["show", "-s", "--format=%ad%n%cd", "--date=raw", "HEAD"],
        );
        let reference = f.generation.with_file_name("g-oracle");
        private_dir(&reference);
        let output = Command::new("python3.14")
            .args(["-I", "-S", "-B", "-c", ORACLE])
            .arg(&checkout)
            .arg(&f.repo.root)
            .arg(&f.generation)
            .arg(&reference)
            .arg(&f.snapshot.commit)
            .arg(format!("{SALT:016x}"))
            .arg(dates)
            .env_clear()
            .envs(f.repo.env.vars())
            .output()
            .unwrap();
        let comparison: Value = serde_json::from_str(&success(output)).unwrap();
        assert_eq!(&comparison["manifest"], prepared.manifest(), "{format}");
        assert_eq!(comparison["hashes"].as_object().unwrap().len(), 2);
        assert_eq!(comparison["paths"], json!([RETRY, CACHE]));
        eprintln!(
            "{format}: 1.7.14 matched manifest bytes, raw note hashes, and semantic reopen paths"
        );
    }
}

const ORACLE: &str = r#"
import hashlib, json, pathlib, subprocess, sys
checkout, repo, native, reference, commit, salt, dates = sys.argv[1:]
assert sys.implementation.name == "cpython" and sys.version_info[:3] == (3, 14, 4)
release = "a02ace8a61a86562eced2d32a093739584f47150"
source = "src/oah/project_tools_wiki_index.py"
def git(*args):
    return subprocess.check_output(["git", "--no-replace-objects", "--no-optional-locks", "-C", checkout, *args])
assert git("rev-parse", "HEAD").strip().decode() == release
assert not git("status", "--porcelain", "--untracked-files=all", "--ignored=matching", "--", "src")
assert (pathlib.Path(checkout) / source).read_bytes() == git("show", f"{release}:{source}")
sys.path.insert(0, str(pathlib.Path(checkout) / "src"))
from oah import project_tools_wiki_index as wiki
assert pathlib.Path(wiki.__file__).resolve() == (pathlib.Path(checkout) / source).resolve()

place = wiki._place(repo, None, None, stateless=True)
selection = wiki._selection(place, {"wiki_dir": "docs/wiki", "exclude": ["drafts/"]})
limits, timeouts = wiki.Limits(), wiki.Timeouts()
snapshot = wiki._snapshot(place, wiki._resolve_commit(place, commit, timeouts), selection, limits, timeouts)
author, committer = dates.splitlines()
wiki._MIRROR_AUTHOR.update(GIT_AUTHOR_DATE="@" + author, GIT_COMMITTER_DATE="@" + committer)
wiki.secrets.token_hex = lambda width: salt if width == 8 else None
oracle_run = wiki._Run((), "", wiki._Generation(pathlib.Path(reference)), timeouts)
native_run = wiki._Run((), "", wiki._Generation(pathlib.Path(native)), timeouts)
written = wiki._phase_mirror(place, snapshot, oracle_run)
assert native_run.gen.manifest.read_bytes() == oracle_run.gen.manifest.read_bytes()

def hashes(run):
    manifest = wiki._record(run.gen.manifest)
    result = {}
    for entry in manifest["entries"]:
        raw = (run.gen.mirror / (entry["id"] + ".md")).read_bytes()
        assert len(raw) == entry["size"]
        assert wiki._blob_oid(raw, snapshot.object_format) == entry["oid"]
        result[entry["path"]] = hashlib.sha256(raw).hexdigest()
    return result

reference_hashes = hashes(oracle_run)
assert hashes(native_run) == reference_hashes
rows = [{"slug": "wiki/" + e["id"], "text": "stable text"} for e in written["entries"]]
wiki._tool_json = lambda *_: ({"results": rows}, "")
active = {"manifest_digest": snapshot.digest}
reference_result = wiki._answer(place, oracle_run, active, selection, "stable", 10, limits)
assert wiki._answer(place, native_run, active, selection, "stable", 10, limits) == reference_result
print(json.dumps({"manifest": wiki._record(oracle_run.gen.manifest), "hashes": reference_hashes,
                  "paths": [row["path"] for row in reference_result["results"]]}))
"#;
