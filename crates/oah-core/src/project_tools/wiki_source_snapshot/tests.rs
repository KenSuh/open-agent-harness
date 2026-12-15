use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

use crate::app::{Session, project_open};
use crate::paths::{Env, find_git};
use crate::tasks::NoProgress;

use super::*;

#[path = "mirror_tests.rs"]
mod mirror_tests;

const WIKI: &str = "docs/wiki";
const RETRY: &str = "docs/wiki/retry-policy.md";
const POSTGRES: &str = "docs/wiki/decisions/0001-use-postgres.md";
const QUEUE: &str = "docs/wiki/decisions/2026/q1/0002-queue.md";
const CACHE: &str = "docs/wiki/결정/캐시-정책.md";
const SELECTED: &[&str] = &[POSTGRES, QUEUE, RETRY, CACHE];

struct Repo {
    _temp: tempfile::TempDir,
    root: PathBuf,
    env: Env,
}

impl Repo {
    fn new(format: &str) -> Option<Self> {
        #[cfg(unix)]
        let temp = tempfile::Builder::new()
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir()
            .unwrap();
        #[cfg(windows)]
        let temp = tempfile::tempdir().unwrap();
        let scratch = canonical_folder(temp.path()).unwrap();
        let root = scratch.join("worktree");
        let home = scratch.join("profile");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&home).unwrap();
        let mut env = Env::new(&scratch)
            .unwrap()
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "nul" } else { "/dev/null" },
            )
            .with("OAH_STATE_DIR", scratch.join("project-state"));
        for key in ["PATH", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "TMP", "TEMP"] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        let repo = Self {
            _temp: temp,
            root,
            env,
        };
        let init = repo.command(
            &repo.root,
            &[
                "init",
                "-q",
                "-b",
                "main",
                &format!("--object-format={format}"),
            ],
            None,
        );
        if !init.status.success() && format == "sha256" {
            let error = String::from_utf8_lossy(&init.stderr);
            if error.contains("unknown option") || error.contains("unsupported") {
                eprintln!("Git SHA-256 fixture unavailable: {error}");
                return None;
            }
        }
        success(init);
        Some(repo)
    }

    fn command(&self, root: &Path, args: &[impl AsRef<OsStr>], input: Option<&[u8]>) -> Output {
        let mut command = Command::new(find_git(&self.env).unwrap());
        command
            .env_clear()
            .envs(self.env.vars())
            .arg("-C")
            .arg(root)
            .args([
                "-c",
                "user.name=Wiki Source Test",
                "-c",
                "user.email=fixture@invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "maintenance.auto=false",
                "-c",
                "gc.auto=0",
            ])
            .args(args);
        if let Some(input) = input {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input).unwrap();
            child.wait_with_output().unwrap()
        } else {
            command.output().unwrap()
        }
    }

    fn git(&self, root: &Path, args: &[&str]) -> String {
        success(self.command(root, args, None))
    }

    fn blob(&self, bytes: &[u8]) -> String {
        success(self.command(&self.root, &["hash-object", "-w", "--stdin"], Some(bytes)))
    }

    fn stage(&self, mode: &str, oid: &str, path: impl AsRef<OsStr>) {
        success(self.command(
            &self.root,
            &[
                OsStr::new("-c"),
                OsStr::new("core.protectNTFS=false"),
                OsStr::new("update-index"),
                OsStr::new("--add"),
                OsStr::new("--cacheinfo"),
                OsStr::new(mode),
                OsStr::new(oid),
                path.as_ref(),
            ],
            None,
        ));
    }

    fn commit(&self, root: &Path, message: &str) -> String {
        self.git(root, &["commit", "-qm", message]);
        self.git(root, &["rev-parse", "HEAD"])
    }

    fn select(&self, path: &Path) -> (Session, String) {
        let session = Session::new(self.env.clone());
        let id = project_open(&session.ctx(&CancelToken::new(), &NoProgress), path)
            .unwrap()
            .id;
        (session, id)
    }

    fn seed(&self) -> String {
        for (path, body) in [
            (POSTGRES, "abc"),
            (QUEUE, "queue"),
            (RETRY, "# Retry\n"),
            (CACHE, "캐시"),
            ("docs/wiki/ARCHIVES/old.MD", "old"),
            ("docs/wiki/templates/t.md", "template"),
            ("docs/wiki/raw/hidden.md", "raw"),
            ("docs/wiki/.hidden/private.md", "hidden"),
            ("docs/wiki/sub/INDEX.md", "sub-index"),
            ("docs/wiki/index.md", "root-index"),
            ("docs/wiki/log.md", "log"),
            ("docs/wiki/LOG_ARCHIVE_001.MD", "old log"),
            ("docs/wiki/index_archive_001.md", "old index"),
            ("docs/wiki/diagram.png", "attachment"),
            ("docs/wiki/empty.md", ""),
            ("docs/empty/index.md", "# Index"),
            ("docs/other/alt.md", "another wiki"),
            ("docs/wikix/outside.md", "similar prefix"),
            ("docs/w[iki]/literal.md", "literal directory"),
        ] {
            self.stage("100644", &self.blob(body.as_bytes()), path);
        }
        self.commit(&self.root, "seed the committed wiki")
    }
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn globs(globs: &[&str]) -> Vec<String> {
    globs.iter().map(|&glob| glob.to_owned()).collect()
}

fn captured(
    session: &Session,
    id: &str,
    directory: &str,
    exclude: &[&str],
    commit: Option<&str>,
    limits: Limits,
) -> Result<Snapshot, Error> {
    let selection = Selection::new(directory, &globs(exclude))?;
    read(
        &session.ctx(&CancelToken::new(), &NoProgress),
        id,
        &selection,
        commit,
        limits,
    )
}

fn note_paths(snapshot: &Snapshot) -> Vec<&str> {
    snapshot
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect()
}

#[test]
fn real_git_formats_preserve_order_paths_oids_and_sizes() {
    for format in ["sha1", "sha256"] {
        let Some(repo) = Repo::new(format) else {
            continue;
        };
        let initial = repo.seed();
        repo.stage(
            "120000",
            &repo.blob(b"retry-policy.md"),
            "docs/wiki/linked.md",
        );
        repo.stage("160000", &initial, "docs/wiki/vendored");
        let latest = repo.commit(&repo.root, "link and gitlink");
        let (session, id) = repo.select(&repo.root);
        let snapshot = captured(&session, &id, r"docs\wiki//", &[], None, RELEASED_LIMITS).unwrap();
        assert_eq!(snapshot.worktree, repo.root);
        assert_eq!(snapshot.head, latest);
        assert_eq!(snapshot.commit, latest);
        assert_eq!(
            snapshot.tree,
            repo.git(&repo.root, &["rev-parse", "HEAD^{tree}"])
        );
        assert_eq!(snapshot.object_format, format);
        assert_eq!(
            note_paths(&snapshot),
            [POSTGRES, QUEUE, RETRY, "docs/wiki/sub/INDEX.md", CACHE]
        );
        for entry in &snapshot.entries {
            assert_eq!(
                entry.oid,
                repo.git(&repo.root, &["rev-parse", &format!("HEAD:{}", entry.path)])
            );
            assert_eq!(
                entry.size.to_string(),
                repo.git(&repo.root, &["cat-file", "-s", &entry.oid])
            );
        }
        assert_eq!(snapshot.total_bytes, 31);
        assert_eq!(
            snapshot.skipped,
            BTreeMap::from([
                ("archive", 3),
                ("attachment", 1),
                ("empty", 1),
                ("hidden", 1),
                ("navigation", 2),
                ("raw", 1),
                ("submodule", 1),
                ("symlink", 1),
                ("template", 1),
            ])
        );
        let origin = captured(&session, &id, WIKI, &[], Some(&initial), RELEASED_LIMITS).unwrap();
        assert_eq!(origin.digest, snapshot.digest);
        assert_ne!(origin.tree, snapshot.tree);
        let literal = captured(&session, &id, "docs/w[iki]", &[], None, RELEASED_LIMITS).unwrap();
        assert_eq!(note_paths(&literal), ["docs/w[iki]/literal.md"]);
    }
}

#[test]
fn pinned_linked_worktree_uses_its_own_head_and_ancestry() {
    let repo = Repo::new("sha1").unwrap();
    let before = repo.seed();
    let linked = repo.root.with_file_name("linked");
    repo.git(
        &repo.root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            linked.to_str().unwrap(),
        ],
    );
    let path = linked.join(RETRY);
    fs::write(&path, "from the linked checkout\n").unwrap();
    repo.git(&linked, &["add", RETRY]);
    let linked_head = repo.commit(&linked, "linked worktree note");
    let (linked_session, linked_id) = repo.select(&linked);
    let (main_session, main_id) = repo.select(&repo.root);
    assert_ne!(main_id, linked_id);
    let main = captured(&main_session, &main_id, WIKI, &[], None, RELEASED_LIMITS).unwrap();
    let second = captured(
        &linked_session,
        &linked_id,
        WIKI,
        &[],
        None,
        RELEASED_LIMITS,
    )
    .unwrap();
    assert_eq!(main.commit, before);
    assert_eq!(second.commit, linked_head);
    assert_ne!(main.digest, second.digest);
    assert_eq!(
        captured(
            &main_session,
            &main_id,
            WIKI,
            &[],
            Some(&linked_head),
            RELEASED_LIMITS
        )
        .unwrap_err(),
        Error::NoSnapshot
    );
    assert_eq!(
        captured(
            &linked_session,
            &linked_id,
            WIKI,
            &[],
            Some(&before),
            RELEASED_LIMITS
        )
        .unwrap()
        .digest,
        main.digest
    );

    let selection = Selection::new(WIKI, &[]).unwrap();
    let cancel = CancelToken::new();
    let env = repo
        .env
        .clone()
        .with("GIT_DIR", repo.root.join(".git"))
        .with("GIT_COMMON_DIR", "unexpected");
    let ctx = Ctx {
        env: &env,
        ..linked_session.ctx(&cancel, &NoProgress)
    };
    assert_eq!(
        read(&ctx, &linked_id, &selection, None, RELEASED_LIMITS)
            .unwrap()
            .head,
        linked_head
    );
    assert_eq!(
        read(&ctx, &main_id, &selection, None, RELEASED_LIMITS).unwrap_err(),
        Error::Worktree
    );

    let other = repo.root.with_file_name("other-linked");
    repo.git(
        &repo.root,
        &["worktree", "add", "--detach", "-q", other.to_str().unwrap()],
    );
    fs::copy(other.join(".git"), linked.join(".git")).unwrap();
    assert_eq!(
        read(&ctx, &linked_id, &selection, None, RELEASED_LIMITS).unwrap_err(),
        Error::Worktree
    );
}

#[test]
fn limits_and_refusals_do_not_publish_a_partial_selection() {
    let repo = Repo::new("sha1").unwrap();
    let (session, id) = repo.select(&repo.root);
    let plain =
        |dir, commit: Option<&str>, limits| captured(&session, &id, dir, &[], commit, limits);
    assert_eq!(
        plain(WIKI, None, RELEASED_LIMITS).unwrap_err(),
        Error::NoSnapshot
    );
    let head = repo.seed();
    for dir in ["docs/empty", "docs/absent"] {
        assert_eq!(
            plain(dir, None, RELEASED_LIMITS).unwrap_err(),
            Error::NoNotes
        );
    }
    for bad in [
        "HEAD",
        &head[..12],
        &"f".repeat(40),
        &"A".repeat(40),
        &"a".repeat(64),
    ] {
        assert_eq!(
            plain(WIKI, Some(bad), RELEASED_LIMITS).unwrap_err(),
            Error::NoSnapshot
        );
    }
    assert_eq!(
        plain(
            WIKI,
            None,
            Limits {
                max_files: 4,
                ..RELEASED_LIMITS
            }
        )
        .unwrap_err(),
        Error::TooLarge
    );
    assert_eq!(
        plain(
            WIKI,
            None,
            Limits {
                max_total_bytes: 30,
                ..RELEASED_LIMITS
            }
        )
        .unwrap_err(),
        Error::TooLarge
    );
    let exact = plain(
        WIKI,
        None,
        Limits {
            max_files: 5,
            max_total_bytes: 31,
            ..RELEASED_LIMITS
        },
    )
    .unwrap();
    assert_eq!(exact.entries.len(), 5);
    let path_and_size = plain(
        WIKI,
        None,
        Limits {
            max_path_bytes: RETRY.len(),
            max_file_bytes: 8,
            ..RELEASED_LIMITS
        },
    )
    .unwrap();
    assert_eq!(note_paths(&path_and_size), [RETRY]);
    assert_eq!(path_and_size.skipped["path_too_long"], 3);
    let sizes = plain(
        WIKI,
        None,
        Limits {
            max_file_bytes: 5,
            ..RELEASED_LIMITS
        },
    )
    .unwrap();
    assert_eq!(note_paths(&sizes), [POSTGRES, QUEUE]);
    assert_eq!(sizes.skipped["too_large"], 3);
    let cancel = CancelToken::new();
    cancel.cancel();
    let selection = Selection::new(WIKI, &[]).unwrap();
    assert_eq!(
        read(
            &session.ctx(&cancel, &NoProgress),
            &id,
            &selection,
            None,
            RELEASED_LIMITS
        )
        .unwrap_err(),
        Error::Cancelled
    );

    let cancel = CancelToken::new();
    let repo_git = Git::open(
        &repo.env,
        &repo.root,
        &repo.root.join(".git"),
        &cancel,
        Instant::now() + DEADLINE,
    )
    .unwrap();
    assert_eq!(
        repo_git.list(&exact.tree, "docs/wiki/", 12),
        Err(Error::GitOutputLimit)
    );
    let oid = &exact.entries[0].oid;
    fs::remove_file(
        repo.root
            .join(".git/objects")
            .join(&oid[..2])
            .join(&oid[2..]),
    )
    .unwrap();
    assert!(matches!(
        plain(WIKI, None, RELEASED_LIMITS),
        Err(Error::GitFailed | Error::GitOutput)
    ));
}

#[test]
fn a_metadata_only_commit_preserves_the_digest_and_a_note_edit_changes_it() {
    let repo = Repo::new("sha1").unwrap();
    let first = repo.seed();
    let (session, id) = repo.select(&repo.root);
    let snapshot = || captured(&session, &id, WIKI, &["unused/**"], None, RELEASED_LIMITS).unwrap();
    let initial = snapshot();
    repo.stage("100755", &repo.blob(b"abc"), POSTGRES);
    repo.stage("100644", &repo.blob(b"new log"), "docs/wiki/log.md");
    let mode_change = repo.commit(&repo.root, "change executable bit and navigation");
    let metadata = snapshot();
    assert_eq!(metadata.head, mode_change);
    assert_ne!(metadata.tree, initial.tree);
    assert_eq!(metadata.entries, initial.entries);
    assert_eq!(metadata.digest, initial.digest);
    repo.stage("100755", &repo.blob(b"xyz"), POSTGRES);
    let changed = repo.commit(&repo.root, "edit a note without changing its size");
    let edited = snapshot();
    assert_eq!(edited.total_bytes, metadata.total_bytes);
    assert_ne!(edited.digest, metadata.digest);
    repo.git(&repo.root, &["replace", &changed, &first]);
    assert_eq!(snapshot().digest, edited.digest);
}

#[test]
fn source_globs_follow_case_sensitive_folder_prefixes() {
    let cases: &[(&[&str], &[&str])] = &[
        (&["decisions/**"], &[POSTGRES, QUEUE]),
        (&["decisions"], &[POSTGRES, QUEUE]),
        (&["decisions/"], &[POSTGRES, QUEUE]),
        (&["decisions/*"], &[POSTGRES, QUEUE]),
        (&["decisions/*.md"], &[POSTGRES]),
        (&["decisions/**/*.md"], &[POSTGRES, QUEUE]),
        (&["**/0002-queue.md"], &[QUEUE]),
        (&["**/retry-policy.md"], &[RETRY]),
        (&["decisions/20??/q[0-9]"], &[QUEUE]),
        (&["decisions/20??/q[!0-9]"], &[]),
        (&["*.md"], &[RETRY]),
        (&["**/*.md"], SELECTED),
        (&["**"], SELECTED),
        (&["결정/**"], &[CACHE]),
        (&["Decisions/**"], &[]),
        (&["retry-policy"], &[]),
        (&["retry**"], &[RETRY]),
        (&["0001-use-postgres.md"], &[]),
        (
            &["decisions/0001-use-postgres.md", "결정/캐시-정책.md"],
            &[POSTGRES, CACHE],
        ),
    ];
    for &(raw, expected) in cases {
        let exclude = Exclusions::new(&globs(raw)).unwrap();
        let matched: Vec<_> = SELECTED
            .iter()
            .copied()
            .filter(|path| {
                let parts: Vec<_> = path["docs/wiki/".len()..].split('/').collect();
                exclude.matches(&parts)
            })
            .collect();
        assert_eq!(matched, expected, "{raw:?}");
    }
    let normal = Exclusions::new(&globs(&["", "drafts/", "drafts", "a/**", ""])).unwrap();
    assert_eq!(normal.globs, ["drafts", "a/**"]);
    let adversarial = Exclusions::new(&[format!("{}*b", "*a".repeat(60))]).unwrap();
    assert!(!adversarial.matches(&[&"a".repeat(200)]));
    for (glob, part, expected) in [
        ("[z-a]", "z", false),
        ("[!z-a]", "z", true),
        ("[]]", "]", true),
        ("[[]", "[", true),
        ("[a", "[a", true),
        ("[-a]", "-", true),
        ("[é-ê]", "ê", true),
        ("[a&&b]", "&", true),
    ] {
        assert_eq!(
            Exclusions::new(&globs(&[glob])).unwrap().matches(&[part]),
            expected,
            "{glob}"
        );
    }
}

#[test]
fn only_the_selected_gitlink_is_allowed_outside_the_prefix() {
    let exclude = Exclusions::new(&[]).unwrap();
    let oid = "1".repeat(40);
    let parse = |header: &str, path: &str| {
        entry(
            format!("{header}\t{path}").as_bytes(),
            "docs/wiki/",
            &exclude,
            oid.len(),
            RELEASED_LIMITS,
        )
    };
    let gitlink = format!("160000 commit {oid} -");
    assert_eq!(parse(&gitlink, "docs/wiki"), Ok(Err("other")));
    assert_eq!(parse(&gitlink, "docs/wiki/vendor"), Ok(Err("submodule")));
    for path in ["docs", "docs/wikix", "docs/elsewhere", "docs/Wiki"] {
        assert_eq!(parse(&gitlink, path), Err(Error::GitOutput), "{path:?}");
    }
    for header in [
        format!("100644 blob {oid} 1"),
        format!("120000 blob {oid} 1"),
        format!("040000 tree {oid} -"),
        format!("160000 blob {oid} -"),
        format!("160000 commit {oid} 0"),
        gitlink.replace(&oid, "invalid"),
    ] {
        assert_eq!(
            parse(&header, "docs/wiki"),
            Err(Error::GitOutput),
            "{header:?}"
        );
    }
}

#[test]
fn invalid_selection_and_exclusion_inputs_fail_closed() {
    for dir in [
        "../outside",
        "/etc",
        "docs/../..",
        ".git/hooks",
        r"C:\wiki",
        "-rf",
        "",
        " ",
        ".wiki",
        "docs/.private",
        "docs/wiki/RAW",
        "docs/wiki/Archive",
        "templates/wiki",
        "docs//wiki",
        "docs/\tunsafe",
    ] {
        assert_eq!(
            Selection::new(dir, &[]).unwrap_err(),
            Error::Selection,
            "{dir:?}"
        );
    }
    for bad in [
        "/etc/**",
        "../**",
        "a/../b",
        "./a",
        "a//b",
        r"a\b",
        "~/notes",
        "C:/notes/**",
        "notes:old/**",
        "a/ ",
        "a./b",
        "con/**",
        "a/NUL.md",
        "a\x01b",
        "a<b",
        "a\"b",
        "a|b",
        &"x".repeat(513),
    ] {
        assert_eq!(
            Selection::new(WIKI, &globs(&["drafts/**", bad])).unwrap_err(),
            Error::Selection,
            "{bad:?}"
        );
    }
    let patterns: Vec<_> = (0..101)
        .map(|number| format!("folder-{number}/**"))
        .collect();
    assert!(Selection::new(WIKI, &patterns[..100]).is_ok());
    assert_eq!(
        Selection::new(WIKI, &patterns).unwrap_err(),
        Error::Selection
    );
    assert_eq!(
        Selection::new(WIKI, &vec![String::new(); 4097]).unwrap_err(),
        Error::Selection
    );
}

#[cfg(unix)]
fn raw_names(repo: &Repo) {
    use std::os::unix::ffi::OsStrExt;

    let oid = repo.blob(b"note");
    for raw in [
        b"docs/wiki/\xff.md".as_slice(),
        b"docs/wiki/line\nbreak.md",
        b"docs/wiki/tab\tname.md",
        b"docs/wiki/slash\\name.md",
    ] {
        repo.stage("100644", &oid, OsStr::from_bytes(raw));
    }
}

#[cfg(unix)]
#[test]
fn raw_tree_names_are_split_on_nul_without_lossy_decoding() {
    let repo = Repo::new("sha1").unwrap();
    repo.seed();
    raw_names(&repo);
    repo.commit(&repo.root, "raw Git paths");
    let (session, id) = repo.select(&repo.root);
    let snapshot = captured(
        &session,
        &id,
        WIKI,
        &["decisions/**"],
        None,
        RELEASED_LIMITS,
    )
    .unwrap();
    assert_eq!(snapshot.skipped["unsafe_name"], 4);
    assert_eq!(snapshot.skipped["excluded"], 2);
    assert_eq!(
        note_paths(&snapshot),
        [RETRY, "docs/wiki/sub/INDEX.md", CACHE]
    );
}

#[cfg(unix)]
#[test]
fn cancellation_during_the_tree_read_returns_no_snapshot() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let repo = Repo::new("sha1").unwrap();
    repo.seed();
    let (session, id) = repo.select(&repo.root);
    let bin = repo.root.with_file_name("test-bin");
    fs::create_dir_all(bin.join("real")).unwrap();
    symlink(find_git(&repo.env).unwrap(), bin.join("real/git")).unwrap();
    let wrapper = bin.join("git");
    fs::write(
        &wrapper,
        r##"#!/bin/sh
for arg do
    if [ "$arg" = ls-tree ]; then
        : > read-started
        exec /bin/sleep 30
    fi
done
exec "$(/usr/bin/dirname "$0")/real/git" "$@"
"##,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let paths = std::iter::once(bin).chain(std::env::split_paths(repo.env.var("PATH").unwrap()));
    let env = repo
        .env
        .clone()
        .with("PATH", std::env::join_paths(paths).unwrap());
    let cancel = CancelToken::new();
    let setup = cancel.clone();
    let ready = repo.root.join("read-started");
    let canceller = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        setup.cancel();
        ready.exists()
    });
    let ctx = Ctx {
        env: &env,
        ..session.ctx(&cancel, &NoProgress)
    };
    let selection = Selection::new(WIKI, &[]).unwrap();
    let result = read(&ctx, &id, &selection, None, RELEASED_LIMITS);
    assert!(canceller.join().unwrap(), "{result:?}");
    assert_eq!(result.unwrap_err(), Error::Cancelled);
}

#[test]
#[ignore = "requires CPython 3.14.4 and the published OAH_WIKI_SNAPSHOT_ORACLE checkout"]
fn real_git_snapshots_match_the_published_runner() {
    let checkout = PathBuf::from(std::env::var_os("OAH_WIKI_SNAPSHOT_ORACLE").unwrap());
    for format in ["sha1", "sha256"] {
        let Some(repo) = Repo::new(format) else {
            continue;
        };
        let (session, id) = repo.select(&repo.root);
        compare_oracle(
            &repo,
            &checkout,
            &session,
            &id,
            &[(WIKI, &[], None, RELEASED_LIMITS)],
        );
        let older = repo.seed();
        repo.stage(
            "120000",
            &repo.blob(b"retry-policy.md"),
            "docs/wiki/linked.md",
        );
        repo.stage("160000", &older, "docs/wiki/vendored");
        let note = repo.blob(b"# Whitespace\n");
        repo.stage("100644", &note, " /root.md");
        repo.stage("100644", &note, "docs/ /nested/ /note.md");
        #[cfg(unix)]
        raw_names(&repo);
        let head = repo.commit(&repo.root, "excluded modes and unusual paths");
        compare_oracle(
            &repo,
            &checkout,
            &session,
            &id,
            &[
                (WIKI, &[], None, RELEASED_LIMITS),
                (WIKI, &[], Some(&older), RELEASED_LIMITS),
                (WIKI, &[], Some(&head), RELEASED_LIMITS),
                (WIKI, &[], Some("HEAD"), RELEASED_LIMITS),
                (
                    WIKI,
                    &[],
                    Some("ffffffffffffffffffffffffffffffffffffffff"),
                    RELEASED_LIMITS,
                ),
                (
                    r"docs\wiki//",
                    &["", "decisions/20??/q[0-9]", "결정/**", "결정/**"],
                    None,
                    RELEASED_LIMITS,
                ),
                (WIKI, &["decisions/**", "drafts/"], None, RELEASED_LIMITS),
                (WIKI, &["**", "drafts/"], None, RELEASED_LIMITS),
                (WIKI, &["drafts/**", "a/../bad"], None, RELEASED_LIMITS),
                (WIKI, &["**/[!z-a]*", "a"], None, RELEASED_LIMITS),
                ("docs/other", &[], None, RELEASED_LIMITS),
                ("docs/w[iki]", &[], None, RELEASED_LIMITS),
                ("docs/absent", &[], None, RELEASED_LIMITS),
                ("docs/empty", &[], None, RELEASED_LIMITS),
                ("docs/wiki/RAW", &[], None, RELEASED_LIMITS),
                ("docs/wiki/vendored", &[], None, RELEASED_LIMITS),
                (" ", &[], None, RELEASED_LIMITS),
                (" /", &[], None, RELEASED_LIMITS),
                (r" \", &[], None, RELEASED_LIMITS),
                ("  /", &[], None, RELEASED_LIMITS),
                ("docs/ ", &[], None, RELEASED_LIMITS),
                ("docs/ /nested", &[], None, RELEASED_LIMITS),
                ("docs/ /nested/ ", &[], None, RELEASED_LIMITS),
                (
                    WIKI,
                    &[],
                    None,
                    Limits {
                        max_files: 4,
                        ..RELEASED_LIMITS
                    },
                ),
                (
                    WIKI,
                    &[],
                    None,
                    Limits {
                        max_total_bytes: 30,
                        ..RELEASED_LIMITS
                    },
                ),
                (
                    WIKI,
                    &[],
                    None,
                    Limits {
                        max_files: 5,
                        max_total_bytes: 31,
                        ..RELEASED_LIMITS
                    },
                ),
                (
                    WIKI,
                    &[],
                    None,
                    Limits {
                        max_path_bytes: RETRY.len(),
                        max_file_bytes: 8,
                        ..RELEASED_LIMITS
                    },
                ),
                (
                    WIKI,
                    &[],
                    None,
                    Limits {
                        max_file_bytes: 5,
                        ..RELEASED_LIMITS
                    },
                ),
            ],
        );
        eprintln!("{format}: release 1.7.14 matched the gitlink and whitespace selections");
    }
}

type Case<'a> = (&'a str, &'a [&'a str], Option<&'a str>, Limits);

fn compare_oracle(repo: &Repo, checkout: &Path, session: &Session, id: &str, cases: &[Case<'_>]) {
    let requests: Vec<_> = cases.iter().map(|&(wiki_dir, exclude, commit, limits)| json!({
        "selection": { "wiki_dir": wiki_dir, "exclude": exclude },
        "commit": commit,
        "limits": {
            "max_files": limits.max_files, "max_file_bytes": limits.max_file_bytes,
            "max_total_bytes": limits.max_total_bytes, "max_path_bytes": limits.max_path_bytes,
        },
    })).collect();
    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(checkout)
        .arg(&repo.root)
        .arg(serde_json::to_string(&requests).unwrap())
        .env_clear()
        .envs(repo.env.vars())
        .output()
        .unwrap();
    let reference: Vec<Value> = serde_json::from_str(&success(output)).unwrap();
    assert_eq!(reference.len(), cases.len());
    for ((dir, exclude, commit, limits), reference) in cases.iter().copied().zip(reference) {
        let actual = match captured(session, id, dir, exclude, commit, limits) {
            Ok(found) => json!({
                "worktree": found.worktree, "head": found.head, "tree": found.tree,
                "commit": found.commit, "wiki_dir": found.wiki_dir, "object_format": found.object_format,
                "entries": found.entries, "digest": found.digest, "total_bytes": found.total_bytes,
                "skipped": found.skipped, "exclude": found.exclude,
            }),
            Err(error) => json!({ "error": match error {
                Error::Selection => "OAH_WIKI_INDEX_SELECTION",
                Error::NoNotes => "OAH_WIKI_INDEX_NO_NOTES",
                Error::NoSnapshot => "OAH_WIKI_INDEX_NO_SNAPSHOT",
                Error::TooLarge => "OAH_WIKI_INDEX_TOO_LARGE",
                other => panic!("unexpected native refusal: {other:?}"),
            }}),
        };
        assert_eq!(actual, reference, "{dir} {exclude:?} {commit:?}");
    }
}

const ORACLE: &str = r#"
import dataclasses, json, pathlib, subprocess, sys
checkout, repo, requests = sys.argv[1:]
assert sys.implementation.name == "cpython" and sys.version_info[:3] == (3, 14, 4)
release = "a02ace8a61a86562eced2d32a093739584f47150"
source = "src/oah/project_tools_wiki_index.py"
fixtures = "tests/test_project_tools_wiki_index.py"
def git(*args):
    return subprocess.check_output(["git", "--no-replace-objects", "--no-optional-locks", "-C", checkout, *args])
assert git("rev-parse", "HEAD").strip().decode() == release
assert not git("status", "--porcelain", "--untracked-files=all", "--ignored=matching", "--", "src")
for path in (source, fixtures):
    assert (pathlib.Path(checkout) / path).read_bytes() == git("show", f"{release}:{path}")
sys.path.insert(0, str(pathlib.Path(checkout) / "src"))
from oah import project_tools_wiki_index as wiki
assert pathlib.Path(wiki.__file__).resolve() == (pathlib.Path(checkout) / source).resolve()
place = wiki._place(repo, None, None, stateless=True)
timeouts = wiki.Timeouts()
results = []
for request in json.loads(requests):
    try:
        selection = wiki._selection(place, request["selection"])
        commit = wiki._resolve_commit(place, request["commit"], timeouts)
        snapshot = dataclasses.asdict(wiki._snapshot(place, commit, selection, wiki.Limits(**request["limits"]), timeouts))
        tree = wiki._git(place.root, "rev-parse", commit + "^{tree}", timeout=timeouts.git)
        assert tree.returncode == 0 and not tree.timed_out
        results.append(dict(snapshot, worktree=str(place.root), head=place.head, tree=tree.stdout.strip()))
    except wiki.Refusal as refusal:
        results.append({"error": refusal.code})
print(json.dumps(results))
"#;
