#[path = "design_records_replay/authority_fixture.rs"]
mod authority_fixture;
#[path = "design_records_replay/source_resolution.rs"]
mod source_resolution;

use authority_fixture::{A2, A7, AUTHORITY, R1, R3, Repo, add_booking, bad_histories, large_blobs};
use oah_core::Coded;
use oah_core::design_records::{
    AuthorityError, DesignError, DesignErrorKind, GitRefReader, RecordSource, load_design,
    load_project,
};
use oah_core::paths::Env;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const BINARY: &str = ".oah/designs/z-binary";
const EMPTY: &str = ".oah/designs/a-empty";
const EXECUTABLE: &str = ".oah/designs/한-script";
const LINK: &str = ".oah/designs/link";
const LF_NAME: &str = ".oah/designs/line\nbreak";
const AFTER_MOVE: &str = ".oah/designs/after-move";
const EXACT_LIMIT: &str = ".oah/designs/exact-limit";
const MISSING: &str = ".oah/designs/missing";
const OUTSIDE: &str = ".oah/designs-other/outside";
const OLD_BYTES: &[u8] = b"\x00\xff\r\n\r\n\x80";
const NEW_BYTES: &[u8] = b"after ref update";

fn basic_records(repo: &Repo) -> [String; 2] {
    repo.file(BINARY, OLD_BYTES);
    repo.file(EMPTY, b"");
    repo.file(OUTSIDE, b"outside of .oah/designs");
    let executable = repo.blob(b"executable\n");
    let link = repo.blob(b"a-empty");
    repo.stage(EXECUTABLE, "100755", &executable);
    repo.stage(LINK, "120000", &link);
    let lf_blob = repo.blob(b"not read via the released line-based protocol");
    let lf_leaf = LF_NAME.strip_prefix(".oah/designs/").unwrap();
    let commit_with_lf = || {
        let staged = repo.git(&["write-tree"], &[]);
        let designs = repo.git(&["ls-tree", "-z", &format!("{staged}:.oah/designs")], &[]);
        let designs = repo.git(
            &["mktree", "-z"],
            format!("{designs}100644 blob {lf_blob}\t{lf_leaf}\0").as_bytes(),
        );
        let outside = repo.git(&["rev-parse", &format!("{staged}:.oah/designs-other")], &[]);
        let oah = repo.git(
            &["mktree"],
            format!("040000 tree {designs}\tdesigns\n040000 tree {outside}\tdesigns-other\n")
                .as_bytes(),
        );
        let root = repo.git(&["mktree"], format!("040000 tree {oah}\t.oah\n").as_bytes());
        let commit = repo.git(&["commit-tree", &root, "-m", "Design records"], &[]);
        let entries = repo.git(&["ls-tree", "-r", "-z", &commit], &[]);
        let expected = format!("100644 blob {lf_blob}\t{LF_NAME}");
        assert!(
            entries.split('\0').any(|entry| entry == expected),
            "committed tree is missing the newline-bearing blob"
        );
        commit
    };
    let initial = commit_with_lf();
    repo.point(AUTHORITY, &initial);
    repo.file(BINARY, NEW_BYTES);
    repo.file(AFTER_MOVE, b"new leaf");
    let moved = commit_with_lf();
    repo.write_worktree_file(BINARY, b"dirty checkout");
    [initial, moved]
}

fn design_error(error: AuthorityError) -> DesignError {
    match error {
        AuthorityError::Design(error) => error,
        AuthorityError::RefUnavailable { .. } => panic!("{error}"),
    }
}

type Snapshot = BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)>;

fn snapshot(path: &Path) -> Snapshot {
    fn visit(root: &Path, dir: &Path, entries: &mut Snapshot) {
        for child in fs::read_dir(dir).unwrap() {
            let path = child.unwrap().path();
            // On Windows, directory enumeration can report transient mtimes after Git setup.
            let meta = fs::symlink_metadata(&path).unwrap();
            let bytes = meta.is_file().then(|| fs::read(&path).unwrap());
            entries.insert(
                path.strip_prefix(root).unwrap().into(),
                (meta.modified().unwrap(), bytes),
            );
            if meta.is_dir() {
                visit(root, &path, entries);
            }
        }
    }
    let mut entries = Snapshot::from([(
        PathBuf::from("."),
        (fs::metadata(path).unwrap().modified().unwrap(), None),
    )]);
    visit(path, path, &mut entries);
    entries
}

#[track_caller]
fn assert_unchanged(path: &Path, before: &Snapshot) {
    let after = snapshot(path);
    let mut changes = Vec::new();
    for (path, (mtime, bytes)) in before {
        if let Some((new_mtime, new_bytes)) = after.get(path) {
            if mtime != new_mtime {
                changes.push(format!("{path:?}: mtime {mtime:?} -> {new_mtime:?}"));
            }
            if bytes != new_bytes {
                changes.push(format!("{path:?}: file bytes changed"));
            }
        } else {
            changes.push(format!("{path:?}: removed"));
        }
    }
    for path in after.keys().filter(|path| !before.contains_key(*path)) {
        changes.push(format!("{path:?}: added"));
    }
    assert!(
        changes.is_empty(),
        "fixture changed:\n{}",
        changes.join("\n")
    );
}

#[test]
fn branches_are_exact_and_commits_are_required() {
    let repo = Repo::new();
    let [initial, _] = basic_records(&repo);
    for reference in [
        "refs/tags/authority",
        "refs/tags/refs/heads/absent",
        "refs/remotes/origin/authority",
    ] {
        repo.point(reference, &initial);
    }
    let tree = repo.git(&["rev-parse", &format!("{initial}^{{tree}}")], &[]);
    repo.write_worktree_file(".git/refs/heads/tree-only", format!("{tree}\n").as_bytes());
    let env = Env::from_process().unwrap();
    for reference in [
        "HEAD",
        "authority",
        "refs/tags/authority",
        "refs/remotes/origin/authority",
        "refs/heads/authority^0",
        "refs/heads/.hidden",
        "refs/heads/absent",
        "refs/heads/tree-only",
    ] {
        let error = GitRefReader::open(&env, repo.path(), reference).unwrap_err();
        assert!(
            matches!(error, AuthorityError::RefUnavailable { reference: seen, .. } if seen == reference)
        );
    }
    let reader = repo.reader(AUTHORITY);
    assert_eq!(reader.commit(), initial);
    assert_eq!(reader.read(MISSING).unwrap(), None);
    assert!(reader.list_dir(MISSING).unwrap().is_empty());
}

#[test]
fn binary_reads_are_pinned_and_do_not_write_to_the_repository() {
    let repo = Repo::new();
    let [initial, moved] = basic_records(&repo);
    repo.git(&["replace", &initial, &moved], &[]);
    let before = snapshot(repo.path());
    let mut env = Env::from_process().unwrap();
    env.set("GIT_DIR", repo.path().join("unrelated"));
    env.set("GIT_TRACE", repo.path().join("trace"));
    let reader = GitRefReader::open(&env, repo.path(), AUTHORITY).unwrap();
    assert_eq!(reader.commit(), initial);
    assert_eq!(
        reader.list_dir(".oah/designs/").unwrap(),
        ["a-empty", "line\nbreak", "link", "z-binary", "한-script"]
    );
    assert_eq!(reader.read(OUTSIDE).unwrap(), None);
    assert_eq!(reader.read(LF_NAME).unwrap(), None);
    assert_eq!(reader.read(EMPTY).unwrap(), Some(Vec::new()));
    assert_eq!(
        reader.read(EXECUTABLE).unwrap().as_deref(),
        Some(b"executable\n".as_slice())
    );
    let link = design_error(reader.read(LINK).unwrap_err());
    assert_eq!(link.code(), "OAH_DESIGN_PATH_INVALID");
    assert_eq!(link.problem, "is not a regular file");
    assert!(reader.list_dir(LINK).unwrap().is_empty());
    assert_unchanged(repo.path(), &before);

    repo.point(AUTHORITY, &moved);
    let after_update = snapshot(repo.path());
    assert_eq!(reader.read(AFTER_MOVE).unwrap(), None);
    assert_eq!(reader.read(BINARY).unwrap().as_deref(), Some(OLD_BYTES));
    let current = repo.reader(AUTHORITY);
    assert_eq!(current.commit(), moved);
    assert_eq!(current.read(BINARY).unwrap().as_deref(), Some(NEW_BYTES));
    assert_unchanged(repo.path(), &after_update);
}

fn history_error(repo: &Repo, reference: &str) -> AuthorityError {
    let reader = repo.reader(reference);
    let project = load_project(&reader, "acme").unwrap();
    load_design(&reader, &project, "booking").unwrap_err()
}

#[test]
fn both_history_groups_check_modes_before_blob_limits() {
    let repo = Repo::new();
    add_booking(&repo);
    let [exact, oversized] = large_blobs(&repo);
    repo.stage(EXACT_LIMIT, "100644", &exact);
    let clean = repo.commit();
    repo.point(AUTHORITY, &clean);
    let source = repo.reader(AUTHORITY);
    let project = load_project(&source, "acme").unwrap();
    let design = load_design(&source, &project, "booking").unwrap();
    assert_eq!(design.chain().len(), 3);
    assert_eq!(design.acceptances().len(), 2);
    let at_limit = source.read(EXACT_LIMIT).unwrap().unwrap();
    assert_eq!(at_limit.len(), 32 * 1024 * 1024);
    assert!(at_limit.iter().all(|&byte| byte == b'x'));
    drop(at_limit);

    let [revisions, acceptances] = bad_histories(&repo, &clean, &oversized);
    for (commit, earlier, later) in [(revisions, R1, R3), (acceptances, A2, A7)] {
        repo.point(AUTHORITY, &commit);
        let error = design_error(history_error(&repo, AUTHORITY));
        assert_eq!(error.path, format!("{AUTHORITY}:{later}"));
        assert_eq!(error.problem, "is not a regular file");
        let size_error = design_error(repo.reader(AUTHORITY).read(earlier).unwrap_err());
        assert_eq!(size_error.path, format!("{AUTHORITY}:{earlier}"));
        assert_eq!(
            size_error.problem,
            "is 33554433 bytes, over the 33554432-byte limit"
        );
    }
}

#[cfg(unix)]
#[test]
fn invalid_utf8_names_keep_valid_ancestors_visible() {
    let repo = Repo::new();
    let oid = repo.blob(b"data");
    repo.stage(b".oah/designs/odd-\xff", "100644", &oid);
    repo.stage(b".oah/designs/revisions/r21/odd-\xfe", "100644", &oid);
    repo.point(AUTHORITY, &repo.commit());
    let source = repo.reader(AUTHORITY);
    assert_eq!(source.list_dir(".oah/designs").unwrap(), ["revisions"]);
    assert_eq!(source.list_dir(".oah/designs/revisions").unwrap(), ["r21"]);
    assert!(
        source
            .list_dir(".oah/designs/revisions/r21")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn directory_count_and_tree_output_are_bounded() {
    let repo = Repo::new();
    let blob = repo.blob(b"");
    for suffix in [String::new(), "x".repeat(220)] {
        let mut input = Vec::new();
        for i in 0..=65_536 {
            write!(&mut input, "100644 blob {blob}\t{i:05}{suffix}\0").unwrap();
        }
        let registry = repo.git(&["mktree", "-z"], &input);
        let oah = repo.git(
            &["mktree"],
            format!("040000 tree {registry}\tdesigns\n").as_bytes(),
        );
        let root = repo.git(&["mktree"], format!("040000 tree {oah}\t.oah\n").as_bytes());
        let commit = repo.git(&["commit-tree", &root, "-m", "many leaves"], &[]);
        repo.point(AUTHORITY, &commit);
        let result = GitRefReader::open(&Env::from_process().unwrap(), repo.path(), AUTHORITY);
        if suffix.is_empty() {
            let error = design_error(result.unwrap().list_dir(".oah/designs").unwrap_err());
            assert_eq!(error.kind, DesignErrorKind::Limit);
            assert_eq!(error.problem, "too many design directory entries");
        } else {
            assert!(
                matches!(result, Err(AuthorityError::RefUnavailable { problem, .. })
                if problem == "git ls-tree: it printed more than expected")
            );
        }
    }
}

#[path = "design_records_replay/authority_replay.rs"]
mod replay;

#[path = "design_records_replay/authority_history.rs"]
mod history;

#[cfg(unix)]
#[path = "design_records_replay/authority_pinning.rs"]
mod pinning;
