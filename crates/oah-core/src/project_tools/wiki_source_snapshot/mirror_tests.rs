use super::*;
use crate::project_tools::wiki_active_generation::select_records;
use crate::project_tools::wiki_generation_mirror::{Cause, Prepared, prepare};
use crate::project_tools::wiki_manifest::validate_manifest;
use crate::project_tools::wiki_mirror_reader::verify_mirror;
use crate::project_tools::wiki_state::open_state;
use crate::project_tools::wiki_state_acquisition::{
    open_private_generation, read_generation_manifest,
};

#[cfg(windows)]
#[path = "../windows_fixture_owner.rs"]
mod fixture_owner;

const SALT: u64 = 0x1234_5678_9abc_def0;
const FIRST: &[u8] = b"# Original\r\n\xff\0stable text\r\n";
const SECOND: &[u8] = "두 번째 노트\n".as_bytes();
const EXCLUDE: &[&str] = &["drafts/"];

struct Fixture {
    repo: Repo,
    session: Session,
    snapshot: Snapshot,
    generation: PathBuf,
}

impl Fixture {
    fn new(format: &str) -> Self {
        let repo = Repo::new(format).expect("the mirror fixtures require both Git object formats");
        for (path, body) in [
            (RETRY, FIRST),
            (CACHE, SECOND),
            ("docs/wiki/drafts/omitted.md", b"excluded".as_slice()),
        ] {
            repo.stage("100644", &repo.blob(body), path);
        }
        let commit = repo.commit(&repo.root, "historical notes");
        repo.stage("100644", &repo.blob(b"new committed bytes"), RETRY);
        repo.commit(&repo.root, "new note");
        let (session, id) = repo.select(&repo.root);
        let snapshot =
            captured(&session, &id, WIKI, EXCLUDE, Some(&commit), RELEASED_LIMITS).unwrap();
        let edited = repo.root.join(RETRY);
        fs::create_dir_all(edited.parent().unwrap()).unwrap();
        fs::write(edited, b"dirty working tree").unwrap();
        let index = repo.root.with_file_name("index");
        private_dir(&index);
        let generations = index.join("generations");
        private_dir(&generations);
        let generation = generations.join("g-stage");
        private_dir(&generation);
        Self {
            repo,
            session,
            snapshot,
            generation,
        }
    }

    fn prepare(&self) -> Prepared {
        let untouched = self.generation.with_file_name("unrelated");
        let isolated = self
            .repo
            .env
            .clone()
            .with("GIT_DIR", &untouched)
            .with("GIT_WORK_TREE", &untouched)
            .with("GIT_CONFIG_COUNT", "1")
            .with("GIT_CONFIG_KEY_0", "core.autocrlf")
            .with("GIT_CONFIG_VALUE_0", "true");
        let cancel = CancelToken::new();
        let ctx = Ctx {
            env: &isolated,
            ..self.session.ctx(&cancel, &NoProgress)
        };
        let generation = self.generation.as_path();
        #[cfg(windows)]
        let verbatim = generation.canonicalize().unwrap();
        #[cfg(windows)]
        let generation = if self.snapshot.object_format == "sha256" {
            &verbatim
        } else {
            generation
        };
        prepare(&ctx, &self.snapshot, generation, SALT).unwrap()
    }
}

fn private_dir(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    }
    #[cfg(windows)]
    crate::fsx::create_test_private_directory(path).unwrap();
}

fn reopen(f: &Fixture, prepared: &Prepared) -> Vec<(String, String)> {
    let parent = open_state(f.generation.parent().unwrap()).unwrap();
    let directory = open_private_generation(&parent, "g-stage").unwrap();
    let manifest: Value =
        serde_json::from_slice(&read_generation_manifest(&directory).unwrap()).unwrap();
    assert_eq!(&manifest, prepared.manifest());
    let current = json!({
        "schema": 1, "rule": 1, "generation": "g-stage", "model": {},
        "worktree": f.snapshot.worktree, "commit": f.snapshot.commit, "wiki_dir": WIKI, "exclude": ["drafts"],
        "manifest_digest": f.snapshot.digest, "files": 2, "bytes": FIRST.len() + SECOND.len(),
    });
    let selected = select_records(Some(&current), None, |name| name == "g-stage");
    let checked = validate_manifest(
        &selected,
        &manifest,
        f.snapshot.worktree.to_str().unwrap(),
        WIKI,
        RELEASED_LIMITS,
    )
    .unwrap();
    let hits: Vec<_> = manifest["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| json!({"slug": format!("wiki/{}", entry["id"].as_str().unwrap())}))
        .collect();
    let hits = serde_json::to_string(&hits).unwrap();
    let resolved = checked.resolve(&hits, "", WIKI, |_| false).unwrap();
    let mirror = prepared.directory().folder("mirror").unwrap();
    #[cfg(unix)]
    let mirror = mirror.handle();
    #[cfg(windows)]
    let mirror = &mirror;
    let verified = verify_mirror(
        &resolved,
        mirror,
        RELEASED_LIMITS.max_file_bytes,
        RELEASED_LIMITS.max_total_bytes,
    )
    .unwrap();
    verified
        .iter()
        .map(|item| (item.row.path.to_owned(), item.text.to_string()))
        .collect()
}

#[test]
fn reopens_exact_historical_bytes_in_both_source_formats() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        let prepared = f.prepare();
        let manifest = prepared.manifest();
        assert_eq!(manifest["salt"], "123456789abcdef0");
        assert_eq!(manifest["source"]["object_format"], format);
        assert_eq!(manifest["source"]["commit"], f.snapshot.commit);
        assert_ne!(manifest["source"]["commit"], f.snapshot.head);
        let files = manifest["entries"].as_array().unwrap();
        let mirror = f.generation.join("mirror");
        assert_eq!(fs::read_dir(&mirror).unwrap().count(), 3);
        for (file, (path, bytes)) in files.iter().zip([(RETRY, FIRST), (CACHE, SECOND)]) {
            assert_eq!(file["path"], path);
            let name = format!("{}.md", file["id"].as_str().unwrap());
            assert_eq!(fs::read(mirror.join(&name)).unwrap(), bytes);
            #[cfg(target_os = "macos")]
            assert_private_file(&mirror.join(&name));
            let git_blob = f.repo.command(
                &mirror,
                &["cat-file", "blob", &format!("HEAD:{name}")],
                None,
            );
            assert!(git_blob.status.success(), "{:?}", git_blob.stderr);
            assert_eq!(git_blob.stdout, bytes);
        }
        assert_eq!(
            manifest["mirror_commit"],
            f.repo.git(&mirror, &["rev-parse", "HEAD"])
        );
        assert_eq!(
            reopen(&f, &prepared),
            [
                (
                    RETRY.to_owned(),
                    String::from_utf8_lossy(FIRST).into_owned()
                ),
                (
                    CACHE.to_owned(),
                    String::from_utf8_lossy(SECOND).into_owned()
                ),
            ]
        );
        assert!(!f.generation.with_file_name("unrelated").exists());
        #[cfg(target_os = "macos")]
        for name in ["manifest.json", "gitconfig"] {
            assert_private_file(&f.generation.join(name));
        }
        eprintln!("{format}: prepared, reacquired manifest, and reopened historical bytes");
    }
}

#[test]
fn readback_refuses_same_length_changes_to_a_committed_note() {
    #[cfg(windows)]
    if fixture_owner::ran_in_user_owned_child() {
        return;
    }
    use crate::project_tools::wiki_generation_mirror::{Note, verify_notes};

    let f = Fixture::new("sha1");
    let prepared = f.prepare();
    let entry = &f.snapshot.entries[0];
    let salt = format!("{SALT:016x}");
    let note = Note::new(entry, &salt, FIRST);
    let name = format!(
        "{}.md",
        prepared.manifest()["entries"][0]["id"].as_str().unwrap()
    );
    let mirror = prepared.directory().folder("mirror").unwrap();
    let mut changed = FIRST.to_vec();
    changed[0] = b'!';
    fs::write(f.generation.join("mirror").join(name), changed).unwrap();
    let result = verify_notes(
        &CancelToken::new(),
        Instant::now() + DEADLINE,
        &mirror,
        &f.snapshot,
        &[note],
    );
    assert!(matches!(result, Err(Cause::ChangedNote)), "{result:?}");
}

#[cfg(target_os = "macos")]
fn assert_private_file(path: &Path) {
    use std::os::unix::fs::PermissionsExt;

    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o7777,
        0o600,
        "{path:?}"
    );
}

#[path = "mirror_faults.rs"]
mod faults;

#[path = "mirror_oracle.rs"]
mod oracle;
