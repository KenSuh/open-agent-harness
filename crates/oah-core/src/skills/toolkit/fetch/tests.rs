use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::process::Command;
use tempfile::TempDir;

const BINARY: &[u8] = b"a\r\nb\n\0\x01\xff";
const FILE: &str = "skills/demo/한글 [skill].bin";
const RELEASE: &str = "a02ace8a61a86562eced2d32a093739584f47150";

struct Fixture {
    root: TempDir,
    source: PathBuf,
    env: Env,
    pin: String,
    head: String,
}

fn local_env(root: &Path) -> Env {
    let host = Env::from_process().unwrap();
    let mut env = Env::new(root).unwrap();
    for name in [
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "SYSTEMDRIVE",
        "PATHEXT",
        "TEMP",
        "TMP",
    ] {
        if let Some(value) = host.var(name) {
            env.set(name, value);
        }
    }
    let home = root.canonicalize().unwrap();
    env.with("HOME", &home)
        .with("LOCALAPPDATA", &home)
        .with("LC_ALL", "C")
}

fn git(env: &Env, cwd: &Path, args: &[&str]) -> String {
    let Resolution::Found(command) = resolve(env, "git", Rule::host()) else {
        panic!("toolkit fetch tests require Git");
    };
    let output = Command::new(&command.argv[0])
        .args(&command.argv[1..])
        .args([
            "-c",
            "user.name=Toolkit Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.filemode=false",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env_clear()
        .envs(git_env(env).unwrap().vars())
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let env = local_env(root.path());
        let source = root.path().join("upstream");
        fs::create_dir_all(source.join("skills/demo/nested")).unwrap();
        git(&env, &source, &["init", "-q", "-b", "main", "--template="]);
        fs::write(source.join("LICENSE"), b"fixture license\n").unwrap();
        git(&env, &source, &["add", "LICENSE"]);
        let pin = Self::commit(&env, &source);
        git(
            &env,
            &source,
            &["tag", "-a", "pinned", "-m", "annotated fixture"],
        );
        fs::write(source.join(FILE), BINARY).unwrap();
        fs::write(
            source.join("skills/demo/nested/run.sh"),
            b"#!/bin/sh\nexit 0\n",
        )
        .unwrap();
        fs::write(source.join("skills/demo-extra"), b"prefix neighbor\n").unwrap();
        fs::write(source.join(".gitattributes"), b"*.bin -text\n").unwrap();
        git(&env, &source, &["add", "."]);
        git(
            &env,
            &source,
            &["update-index", "--chmod=+x", "skills/demo/nested/run.sh"],
        );
        let target = git(&env, &source, &["rev-parse", ":LICENSE"]);
        git(
            &env,
            &source,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("120000,{target},skills/demo/link"),
            ],
        );
        git(
            &env,
            &source,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{pin},skills/demo/module"),
            ],
        );
        git(&env, &source, &["tag", "blob-tag", &target]);
        let head = Self::commit(&env, &source);
        Self {
            root,
            source,
            env,
            pin,
            head,
        }
    }

    fn commit(env: &Env, source: &Path) -> String {
        git(env, source, &["commit", "-qm", "fixture"]);
        git(env, source, &["rev-parse", "HEAD"])
    }

    fn fetch(&self, reference: &str, name: &str) -> Result<Tree, FetchError> {
        fetch(
            &self.env,
            self.source.to_str().unwrap(),
            reference,
            &self.root.path().join(name),
            FetchOptions::default(),
        )
    }
}

#[test]
fn branches_tags_and_pins_preserve_modes_and_bytes_without_checkout() {
    let f = Fixture::new();
    let tree = f.fetch("main", "branch").unwrap();
    assert_eq!(tree.commit(), f.head);
    for (reference, scratch) in [("pinned", "tag"), (&f.pin, "pin")] {
        let pinned = f.fetch(reference, scratch).unwrap();
        assert_eq!(pinned.commit(), f.pin);
        assert!(pinned.entries("skills").unwrap().is_empty());
    }

    let rows = tree.entries("skills/demo").unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (row.mode.as_str(), row.path.as_str()))
            .collect::<Vec<_>>(),
        [
            ("120000", "skills/demo/link"),
            ("160000", "skills/demo/module"),
            ("100755", "skills/demo/nested/run.sh"),
            ("100644", FILE)
        ]
    );
    assert_eq!(tree.read(&rows[0].oid).unwrap(), b"fixture license\n");
    assert!(rows[1].oid.is_empty());
    assert_eq!(tree.size(&rows[3].oid).unwrap(), BINARY.len() as u64);
    assert_eq!(tree.read(&rows[3].oid).unwrap(), BINARY);
    assert_eq!(
        tree.entries(FILE).unwrap(),
        [Entry {
            mode: "100644".into(),
            oid: rows[3].oid.clone(),
            path: FILE.into()
        }]
    );
    let direct = tree.children("skills/demo/").unwrap();
    assert_eq!(direct[1].oid, f.pin);
    assert_eq!(
        (&*direct[2].mode, &*direct[2].path),
        ("040000", "skills/demo/nested")
    );
    assert_eq!(tree.children("").unwrap().last().unwrap().mode, "040000");
    assert!(tree.children("missing").unwrap().is_empty());

    let scratch = f.root.path().join("branch");
    let contents = scratch
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(contents, [".git"]);
    assert!(!scratch.join(".git/index").exists());
    assert!(!scratch.join(".git/modules").exists());
    assert!(scratch.join(".git/shallow").is_file());
    assert!(!scratch.join(".git/hooks").exists());
    assert!(!scratch.join(".git").read_dir().unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("oah-git-home-")
    }));
    fs::write(scratch.join(".git/FETCH_HEAD"), format!("{}\n", f.pin)).unwrap();
    assert_eq!(tree.commit(), f.head);
    assert_eq!(tree.entries("skills/demo").unwrap(), rows);
}

#[test]
fn fetches_into_canonical_scratch_and_reads_its_objects() {
    let f = Fixture::new();
    let scratch = f.root.path().join("canonical scratch");
    fs::create_dir(&scratch).unwrap();
    let scratch = fs::canonicalize(scratch).unwrap();
    let tree = fetch(
        &f.env,
        f.source.to_str().unwrap(),
        "main",
        &scratch,
        FetchOptions::default(),
    )
    .unwrap();
    assert_eq!(tree.commit(), f.head);
    let entries = tree.entries(FILE).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(tree.read(&entries[0].oid).unwrap(), BINARY);
    assert!(scratch.join(".git/FETCH_HEAD").is_file());
}

#[cfg(unix)]
#[test]
fn fetches_hostless_file_url_into_existing_empty_scratch() {
    let f = Fixture::new();
    let scratch = f.root.path().join("empty");
    fs::create_dir(&scratch).unwrap();
    let source = format!("file://{}", f.source.display());
    let tree = fetch(&f.env, &source, "main", &scratch, FetchOptions::default()).unwrap();
    assert_eq!(tree.commit(), f.head);
}

#[test]
fn refuses_invalid_sources_and_unusable_scratch() {
    let f = Fixture::new();
    for source in [
        "",
        "../upstream",
        "http://example.invalid/repo",
        "https://user@example.invalid/repo",
        "https://example.invalid:443/repo",
        "https://example.invalid/repo?query",
        "https://example.invalid/repo#fragment",
        "file://remote/repo",
        "ssh://example.invalid/repo",
    ] {
        let scratch = f.root.path().join("invalid");
        assert_eq!(
            fetch(&f.env, source, "main", &scratch, FetchOptions::default())
                .unwrap_err()
                .code(),
            CATALOG_INVALID
        );
        assert!(!scratch.exists());
    }
    for source in [
        "https://example.invalid/repo",
        "HTTPS://EXAMPLE.INVALID/repo",
        "https://[::1]/repo",
        "https://example.invalid/repo?#",
        "file:///local/repo",
        f.source.to_str().unwrap(),
    ] {
        validate_repository(source).unwrap();
    }
    let occupied = f.root.path().join("occupied");
    fs::create_dir(&occupied).unwrap();
    fs::write(occupied.join("keep"), b"keep").unwrap();
    let error = f.fetch("main", "occupied").unwrap_err();
    assert_eq!(
        error.to_string(),
        "OAH_SKILLS_FETCH_FAILED: scratch directory is not empty; retry with a fresh temporary directory"
    );
    assert_eq!(fs::read(occupied.join("keep")).unwrap(), b"keep");
    assert!(!occupied.join(".git").exists());

    for (reference, scratch, message) in [
        ("missing", "missing", "couldn't find remote ref missing"),
        ("blob-tag", "blob-tag", "reading FETCH_HEAD failed"),
    ] {
        let error = f.fetch(reference, scratch).unwrap_err();
        assert_eq!(error.code(), FETCH_FAILED);
        assert!(error.message().contains(message), "{error}");
    }
    let tree = f.fetch("main", "objects").unwrap();
    let unknown = "0".repeat(40);
    assert!(
        tree.read(&unknown)
            .unwrap_err()
            .message()
            .starts_with(&format!("reading blob {unknown} failed:"))
    );
    assert!(
        tree.read(tree.commit())
            .unwrap_err()
            .message()
            .contains("failed")
    );
    assert!(tree.read("FETCH_HEAD:LICENSE").is_err());
}

#[test]
fn isolated_git_and_deadlines() {
    let f = Fixture::new();
    let source = f.source.to_str().unwrap();
    let home = f
        .root
        .path()
        .canonicalize()
        .unwrap()
        .join("outside-git-home");
    fs::create_dir(&home).unwrap();
    fs::write(
        home.join(".gitconfig"),
        format!("[url \"file:///missing\"]\n insteadOf = {source}\n"),
    )
    .unwrap();
    let env = f
        .env
        .clone()
        .with("HOME", &home)
        .with("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .with("GIT_DIR", f.source.join(".git"))
        .with("GIT_WORK_TREE", &f.source)
        .with("GIT_TEMPLATE_DIR", &home)
        .with("GIT_SSL_NO_VERIFY", "1")
        .with("https_proxy", "http://proxy.invalid:8080");
    let clean = git_env(&env).unwrap();
    for name in [
        "HOME",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_TEMPLATE_DIR",
        "GIT_SSL_NO_VERIFY",
    ] {
        assert!(clean.var(name).is_none(), "{name}");
    }
    assert_eq!(clean.var("GIT_CONFIG_GLOBAL"), Some(OsStr::new(NULL)));
    assert_eq!(
        clean.var("https_proxy"),
        Some(OsStr::new("http://proxy.invalid:8080"))
    );
    let scratch = f.root.path().join("proxy-refusal");
    let env = env.with("https_proxy", "http://fixture:fixture@proxy.invalid:8080");
    let error = fetch(&env, source, "main", &scratch, FetchOptions::default()).unwrap_err();
    assert!(
        error
            .message()
            .starts_with("https_proxy is not a credential-free proxy;")
    );
    assert!(!error.message().contains("fixture"));
    assert!(!scratch.exists());

    let env = env.without("https_proxy");
    let options = FetchOptions {
        deadline: Some(Instant::now()),
        ..FetchOptions::default()
    };
    assert!(
        fetch(&env, source, "main", &scratch, options)
            .unwrap_err()
            .message()
            .contains("deadline expired")
    );
    assert!(!scratch.exists());
    let options = FetchOptions {
        timeout: Duration::ZERO,
        ..FetchOptions::default()
    };
    assert!(
        fetch(&env, source, "main", &scratch, options)
            .unwrap_err()
            .message()
            .starts_with("fetching main from")
    );
    let mut tree = fetch(
        &env,
        source,
        "main",
        Path::new("isolated"),
        FetchOptions::default(),
    )
    .unwrap();
    assert_eq!(tree.commit(), f.head);
    tree.git.deadline = Some(Instant::now());
    assert!(
        tree.children("")
            .unwrap_err()
            .message()
            .contains("deadline expired")
    );
}

#[cfg(unix)]
#[test]
fn git_subprocess_is_bounded_by_fetch_timeout() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    let Resolution::Found(real) = resolve(&f.env, "git", Rule::host()) else {
        panic!("toolkit fetch tests require Git");
    };
    let bin = f.root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let stand_in = bin.join("git");
    fs::write(
        stand_in.with_extension("path"),
        real.source.as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    fs::write(
        &stand_in,
        r#"#!/bin/sh
[ -d "$HOME" ] && [ "$HOME" = "$USERPROFILE" ] &&
    [ "$HOME" = "$CURL_HOME" ] && [ "$HOME" = "$XDG_CONFIG_HOME" ] &&
    [ -z "$(/bin/ls -A "$HOME")" ] || exit 99
redirects=
for arg do
    if [ "$arg" = http.followRedirects=false ]; then redirects=off; fi
    if [ "$arg" = fetch ]; then
        [ "$redirects" = off ] || exit 98
        exec /bin/sleep 10
    fi
done
exec "$(/bin/cat "$0.path")" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&stand_in, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(f.env.var("PATH").unwrap())),
    )
    .unwrap();
    let env = f.env.clone().with("PATH", path);
    let start = Instant::now();
    let err = fetch(
        &env,
        f.source.to_str().unwrap(),
        "main",
        Path::new("slow"),
        FetchOptions {
            timeout: Duration::from_millis(200),
            follow_redirects: false,
            deadline: None,
        },
    )
    .unwrap_err();
    assert!(
        err.message()
            .contains("timed out; check your network connection and retry"),
        "{err}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

fn observation(result: Result<Tree, FetchError>, subpath: &str) -> Value {
    let tree = match result {
        Ok(tree) => tree,
        Err(error) => return json!({"error": error.to_string()}),
    };
    let entries = |rows: Vec<Entry>| -> Vec<Value> {
        rows.into_iter()
            .map(|row| json!([row.mode, row.oid, row.path]))
            .collect()
    };
    let hashes: Vec<_> = tree
        .entries(subpath)
        .unwrap()
        .into_iter()
        .filter(|entry| !entry.oid.is_empty())
        .map(|entry| {
            let hash: String = Sha256::digest(tree.read(&entry.oid).unwrap())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            json!([entry.path, tree.size(&entry.oid).unwrap(), hash])
        })
        .collect();
    json!({"commit": tree.commit(), "all": entries(tree.entries("").unwrap()),
        "selected": entries(tree.entries(subpath).unwrap()), "top": entries(tree.children("").unwrap()),
        "children": entries(tree.children(subpath).unwrap()), "blobs": hashes})
}

#[test]
#[ignore = "requires CPython 3.14.4 and the pinned v1.7.14 checkout via OAH_TOOLKIT_FETCH_ORACLE"]
fn released_python_oracle() {
    let checkout = PathBuf::from(std::env::var_os("OAH_TOOLKIT_FETCH_ORACLE").unwrap());
    let f = Fixture::new();
    assert_eq!(git(&f.env, &checkout, &["rev-parse", "HEAD"]), RELEASE);
    assert_eq!(
        git(&f.env, &checkout, &["rev-parse", "v1.7.14^{commit}"]),
        RELEASE
    );
    assert!(git(&f.env, &checkout, &["status", "--porcelain", "--", "src"]).is_empty());
    let python_home = f.root.path().canonicalize().unwrap().join("python-home");
    fs::create_dir(&python_home).unwrap();
    let local = f.source.to_str().unwrap();
    let release = checkout.to_str().unwrap();
    let cases = [
        (local, "main", "skills/demo"),
        (local, "pinned", "skills/demo"),
        (local, &f.pin, "skills/demo"),
        (local, "missing", "skills"),
        ("relative/repo", "main", ""),
        (local, "main", "occupied"),
        (release, "v1.7.14", "skills/humanize-korean"),
        (release, RELEASE, "skills/humanize-korean"),
    ];
    for (i, (repository, reference, subpath)) in cases.into_iter().enumerate() {
        let native = f.root.path().join(format!("case-{i}/native"));
        let oracle = f.root.path().join(format!("case-{i}/oracle"));
        if subpath == "occupied" {
            for scratch in [&native, &oracle] {
                fs::create_dir_all(scratch).unwrap();
                fs::write(scratch.join("keep"), b"keep").unwrap();
            }
        }
        let output = Command::new("python3.14")
            .args(["-I", "-S", "-B", "-c", PYTHON_ORACLE])
            .arg(&checkout)
            .arg(&oracle)
            .args([repository, reference, subpath])
            .env_clear()
            .envs(f.env.vars())
            .env("HOME", &python_home)
            .env("USERPROFILE", &python_home)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "case {i}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected: Value = serde_json::from_slice(&output.stdout).unwrap();
        let actual = observation(
            fetch(
                &f.env,
                repository,
                reference,
                &native,
                FetchOptions::default(),
            ),
            subpath,
        );
        assert_eq!(actual, expected, "case {i}: {reference}");
    }
    println!("8 Rust/Python toolkit fetch cases matched released v1.7.14");
}

const PYTHON_ORACLE: &str = r#"
import hashlib, json, pathlib, sys
checkout, scratch, repository, reference, subpath = sys.argv[1:]
assert sys.implementation.name == "cpython" and sys.version_info[:3] == (3, 14, 4)
sys.path.insert(0, str(pathlib.Path(checkout) / "src"))
from oah.toolkit import fetch
assert pathlib.Path(fetch.__file__).resolve() == (pathlib.Path(checkout) / "src/oah/toolkit/fetch.py").resolve()
try:
    tree = fetch.fetch(repository, reference, pathlib.Path(scratch))
except (fetch.CatalogError, fetch.FetchError) as error:
    print(json.dumps({"error": str(error)}))
else:
    print(json.dumps({
        "commit": tree.commit, "all": tree.entries(""), "selected": tree.entries(subpath),
        "top": tree.children(""), "children": tree.children(subpath),
        "blobs": [(name, tree.size(blob), hashlib.sha256(tree.read(blob)).hexdigest())
                  for _, blob, name in tree.entries(subpath) if blob],
    }))
"#;
