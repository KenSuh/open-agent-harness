use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::app::{Session, project_open};
use crate::paths::{Env, canonical_folder, find_git};
use crate::tasks::{CancelToken, NoProgress};

use super::*;

const DIR: &str = "docs/notes";
const GLOBS: &[&str] = &["drafts/", "drafts/**", "**/skip?.md", "ignore[0-2].md"];
const CONFIG: &str = "[wiki]\ndir = 'docs/notes'\n[project_tools.wiki_index]\nexclude = ['drafts/', 'drafts/**', '**/skip?.md', 'ignore[0-2].md']\n";

struct Fixture {
    _temp: tempfile::TempDir,
    scratch: PathBuf,
    root: PathBuf,
    outside: PathBuf,
    env: Env,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let scratch = canonical_folder(temp.path()).unwrap();
        let root = scratch.join("project");
        let outside = scratch.join("private");
        let home = scratch.join("profile");
        for path in [&root, &outside, &home] {
            fs::create_dir(path).unwrap();
        }
        let mut env = Env::new(&scratch)
            .unwrap()
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("OAH_HOME", home.join(".oah"))
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "nul" } else { "/dev/null" },
            );
        for key in [
            "PATH",
            "SYSTEMROOT",
            "SYSTEMDRIVE",
            "WINDIR",
            "PATHEXT",
            "TMP",
            "TEMP",
        ] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        let output = Command::new(find_git(&env).unwrap())
            .env_clear()
            .envs(env.vars())
            .current_dir(&root)
            .args(["init", "--quiet", "--template="])
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        Self {
            _temp: temp,
            scratch,
            root,
            outside,
            env,
        }
    }

    fn select(&self, folder: &Path) -> (Session, String) {
        let session = Session::new(self.env.clone());
        let id = project_open(&session.ctx(&CancelToken::new(), &NoProgress), folder)
            .unwrap()
            .id;
        (session, id)
    }

    fn seed(&self) {
        write(self.root.join(".oah/config.toml"), CONFIG);
        write(
            self.root.join("docs/wiki/default.md"),
            "needle in default wiki",
        );
        for (path, content) in [
            ("a-child/alpha.md", "# Child\nneedle Straße\n"),
            ("a-child/INDEX.MD", "nested navigation needle"),
            ("a-child/log.md", "nested log needle"),
            (
                "a-child/read.md",
                "more lines: needle STRASSE\nneedle\nSTRASSE needle",
            ),
            (
                "a-root.md",
                "---\r\ntitle: 'Title 한글'\r\n---\r\n# Main #\r\n~~~\r\n# fenced needle\r\n~~~\r\n## Section ##\r\nNeedle Straße\r\nStraße Needle\r\nneedle x Straße 🦀\r\nneedle only\r\n",
            ),
            (
                "needle-path.md",
                "---\ntitle: File only\n---\n\n## Start\nbody",
            ),
            ("unicode.MD", "Ɤ ﬃ Σ ß 한글 🦀\nＸ ﬁ İ\n"),
            (
                "~reading\u{200d}list\u{fffd}.md",
                "needle with a name outside Desktop navigation",
            ),
            ("z-root.md", "needle Straße"),
            ("index.md", "protected needle"),
            ("LOG.md", "protected needle"),
            ("LOG_ARCHIVE_02.md", "protected needle"),
            ("index_archive_02.md", "protected needle"),
            ("a-child/skip1.md", "protected needle"),
            ("ignore2.md", "protected needle"),
            ("drafts/x.md", "protected needle"),
            (".hidden.md", "protected needle"),
            ("a-child/.hidden/p.md", "protected needle"),
            ("ARCHIVES/p.md", "protected needle"),
            ("a-child/Raw/p.md", "protected needle"),
            ("TeMPLATES/p.md", "protected needle"),
            ("attachment.txt", "protected needle"),
            ("empty.md", ""),
        ] {
            write(self.root.join(DIR).join(path), content);
        }
        write(
            self.root.join(DIR).join("corrupt.md"),
            b"needle \xf0\x9f\x92 invalid \xed\xa0\x80\n",
        );
        write(self.root.join(DIR).join("large.md"), vec![b'x'; 1_048_577]);
        write(self.outside.join("private.md"), "protected needle");
        directory_link(&self.outside, &self.root.join(DIR).join("linked-folder"));
        directory_link(&self.outside, &self.root.join("linked-wiki"));
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::symlink;

            symlink(
                self.outside.join("private.md"),
                self.root.join(DIR).join("linked.md"),
            )
            .unwrap();
            write(
                self.root.join(DIR).join("odd:filename.md"),
                "needle with a POSIX-only name",
            );
            write(
                self.root.join(DIR).join("discard\\name.md"),
                "protected needle",
            );
        }
        write(
            self.root.join(DIR).join("d/".repeat(15)).join("deep.md"),
            "deep needle",
        );
        write(
            self.root
                .join(DIR)
                .join("wide")
                .join("k".repeat(245))
                .join("m".repeat(245))
                .join("over-mirror-path.md"),
            "wide needle",
        );
    }
}

fn write(path: PathBuf, data: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

#[cfg(target_os = "macos")]
fn directory_link(target: &Path, name: &Path) {
    std::os::unix::fs::symlink(target, name).unwrap();
}

#[cfg(windows)]
fn directory_link(target: &Path, name: &Path) {
    junction::create(target, name).unwrap();
}

fn selection(directory: &str, globs: &[&str]) -> Result<Selection, Error> {
    Selection::new(
        directory,
        &globs
            .iter()
            .map(|glob| (*glob).to_owned())
            .collect::<Vec<_>>(),
    )
}

fn inventory(top: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    use sha2::{Digest, Sha256};

    let mut entries = BTreeMap::new();
    let mut pending = vec![top.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let meta = path.symlink_metadata().unwrap();
            let linked = meta.file_type().is_symlink();
            #[cfg(windows)]
            let linked = {
                use std::os::windows::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                linked || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            };
            let identity = if linked {
                [
                    b"link:",
                    fs::read_link(&path).unwrap().as_os_str().as_encoded_bytes(),
                ]
                .concat()
            } else if meta.is_dir() {
                pending.push(path.clone());
                b"directory".to_vec()
            } else {
                Sha256::digest(fs::read(&path).unwrap()).to_vec()
            };
            entries.insert(path.strip_prefix(top).unwrap().to_owned(), identity);
        }
    }
    entries
}

#[test]
fn uncommitted_scope_uses_the_released_selection_and_leaves_protected_files_unchanged() {
    let f = Fixture::new();
    f.seed();
    let before = inventory(&f.scratch);
    let (session, id) = f.select(&f.root.join(DIR));
    let cancel = CancelToken::new();
    let no_process = f.env.clone().with("PATH", "");
    let ctx = Ctx {
        env: &no_process,
        ..session.ctx(&cancel, &NoProgress)
    };
    let scope = selection(r"docs\notes//", GLOBS).unwrap();
    let result = search(
        &ctx,
        &id,
        &scope,
        "\u{1d} --Needle\tSTRASSE\u{3000}",
        Some(50),
    )
    .unwrap();
    assert_eq!(result.query, "Needle STRASSE");
    assert_eq!(
        (
            &result.results[0].path[..],
            result.results[0].line,
            result.results[0].score
        ),
        ("docs/notes/a-child/alpha.md", 2, 1.0)
    );
    assert!(
        search(&ctx, &id, &scope, "protected", None)
            .unwrap()
            .results
            .is_empty()
    );
    let only_path = search(&ctx, &id, &scope, "needle-path", None).unwrap();
    let hit = &only_path.results[0];
    assert_eq!(
        (&hit.title[..], &hit.heading[..], hit.line, hit.score),
        ("File only", "Start", 5, 0.6)
    );
    let bounded = search_with_limits(
        &ctx,
        &id,
        &scope,
        "needle",
        None,
        Limits {
            files: 2,
            ..RELEASED_LIMITS
        },
    )
    .unwrap();
    assert_eq!(bounded.notes, 2);
    assert!(bounded.truncated);
    assert!(
        bounded
            .results
            .iter()
            .all(|hit| !hit.path.contains("a-child/"))
    );
    for dir in ["missing", "linked-wiki"] {
        let result = search(&ctx, &id, &selection(dir, &[]).unwrap(), "needle", None).unwrap();
        assert_eq!(
            (result.notes, result.truncated, result.results.len()),
            (0, false, 0)
        );
    }
    assert_eq!(inventory(&f.scratch), before);
}

#[test]
fn refuses_bad_input_cancellation_and_a_replaced_root() {
    let f = Fixture::new();
    let (session, id) = f.select(&f.root);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let scope = selection(DIR, &[]).unwrap();
    for bad in ["", "..", ".hidden/wiki", "docs/RAW", "C:/wiki", "/wiki"] {
        assert_eq!(selection(bad, &[]).unwrap_err(), Error::Selection);
    }
    assert_eq!(selection(DIR, &["..", "**"]).unwrap_err(), Error::Selection);
    assert_eq!(
        search(&ctx, &id, &scope, " -- \u{1f}", None).unwrap_err(),
        Error::EmptyQuery
    );
    assert_eq!(
        search(&ctx, &id, &scope, "needle", Some(0)).unwrap_err(),
        Error::InvalidLimit
    );
    assert_eq!(
        search(&ctx, "other-worktree", &scope, "needle", None).unwrap_err(),
        Error::Changed
    );
    let stopped = CancelToken::new();
    stopped.cancel();
    assert_eq!(
        search(
            &session.ctx(&stopped, &NoProgress),
            &id,
            &scope,
            "needle",
            None
        )
        .unwrap_err(),
        Error::Cancelled
    );
    fs::rename(&f.root, f.scratch.join("moved")).unwrap();
    write(f.root.join(DIR).join("replacement.md"), "needle");
    assert_eq!(
        search(&ctx, &id, &scope, "needle", None).unwrap_err(),
        Error::Changed
    );
    let (plain, plain_id) = f.select(&f.outside);
    assert_eq!(
        search(
            &plain.ctx(&cancel, &NoProgress),
            &plain_id,
            &scope,
            "needle",
            None
        )
        .unwrap_err(),
        Error::Worktree
    );
}

#[test]
fn hard_link_contents_stay_unread() {
    let f = Fixture::new();
    let source = f.outside.join("secret.txt");
    write(source.clone(), "protected");
    let linked = f.root.join(DIR).join("looks-regular.md");
    fs::create_dir_all(linked.parent().unwrap()).unwrap();
    fs::hard_link(source, linked).unwrap();
    let (session, id) = f.select(&f.root);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let result = search(&ctx, &id, &selection(DIR, &[]).unwrap(), "protected", None).unwrap();
    assert!(result.results.is_empty());
}

#[test]
#[ignore = "requires CPython 3.14.4 and the pinned OAH_WIKI_LEXICAL_ORACLE checkout"]
fn released_text_search_matches_exactly_on_disposable_worktrees() {
    let checkout = std::env::var_os("OAH_WIKI_LEXICAL_ORACLE").expect("set the release checkout");
    let f = Fixture::new();
    f.seed();
    let before = inventory(&f.scratch);
    let (session, project) = f.select(&f.root.join(DIR));
    let (plain, plain_id) = f.select(&f.outside);
    let cancel = CancelToken::new();
    let no_process = f.env.clone().with("PATH", "");
    let ctx = Ctx {
        env: &no_process,
        ..session.ctx(&cancel, &NoProgress)
    };
    let plain_ctx = Ctx {
        env: &no_process,
        ..plain.ctx(&cancel, &NoProgress)
    };
    let cases = [
        (
            " --Needle\u{1d}STRASSE\u{a0}",
            DIR,
            GLOBS,
            None,
            RELEASED_LIMITS,
        ),
        ("needle", DIR, GLOBS, Some(2), RELEASED_LIMITS),
        ("needle", DIR, GLOBS, Some(200), RELEASED_LIMITS),
        ("protected", DIR, GLOBS, None, RELEASED_LIMITS),
        ("protected", DIR, &[][..], None, RELEASED_LIMITS),
        ("needle-path", DIR, GLOBS, None, RELEASED_LIMITS),
        (
            "needle o p q r s t ❄️ outside the first eight",
            DIR,
            GLOBS,
            None,
            RELEASED_LIMITS,
        ),
        (
            "ꞟ ffi σ ss 한글 🦀 I\u{307}",
            DIR,
            GLOBS,
            None,
            RELEASED_LIMITS,
        ),
        ("ɤ FFI σ ss 한글 🦀", DIR, GLOBS, None, RELEASED_LIMITS),
        (
            "needle",
            DIR,
            GLOBS,
            None,
            Limits {
                files: 2,
                ..RELEASED_LIMITS
            },
        ),
        (
            "needle",
            DIR,
            GLOBS,
            None,
            Limits {
                files: 0,
                ..RELEASED_LIMITS
            },
        ),
        (
            "needle",
            DIR,
            GLOBS,
            None,
            Limits {
                file_bytes: 15,
                ..RELEASED_LIMITS
            },
        ),
        (
            "needle",
            DIR,
            GLOBS,
            None,
            Limits {
                total_bytes: 12,
                ..RELEASED_LIMITS
            },
        ),
        (
            "needle",
            DIR,
            GLOBS,
            None,
            Limits {
                total_bytes: 400,
                ..RELEASED_LIMITS
            },
        ),
        (
            "needle 🦀🦀\u{3000}Later",
            DIR,
            GLOBS,
            Some(6),
            Limits {
                query_chars: 8,
                snippet_chars: 17,
                ..RELEASED_LIMITS
            },
        ),
        ("needle", "docs/wiki", &[][..], None, RELEASED_LIMITS),
        ("needle", "linked-wiki", &[][..], None, RELEASED_LIMITS),
        ("needle", "gone", &[][..], None, RELEASED_LIMITS),
        ("needle", "./docs/notes", GLOBS, None, RELEASED_LIMITS),
        ("needle", "docs/ARCHIVE", GLOBS, None, RELEASED_LIMITS),
        ("needle", DIR, &["../bad"][..], None, RELEASED_LIMITS),
        ("-- \u{1f}", DIR, GLOBS, None, RELEASED_LIMITS),
        ("needle", DIR, GLOBS, Some(0), RELEASED_LIMITS),
        ("needle", DIR, GLOBS, Some(-1), RELEASED_LIMITS),
    ];
    let mut inputs = Vec::new();
    let mut native = Vec::new();
    for (query, directory, globs, limit, limits) in cases {
        inputs.push(json!({"query": query, "selection": {"wiki_dir": directory, "exclude": globs}, "limit": limit, "limits": {
            "max_files": limits.files, "max_file_bytes": limits.file_bytes, "max_total_bytes": limits.total_bytes,
            "max_results": limits.results, "snippet_chars": limits.snippet_chars, "max_query_chars": limits.query_chars,
        }}));
        let result = selection(directory, globs).and_then(|selection| {
            search_with_limits(&ctx, &project, &selection, query, limit, limits)
        });
        native.push(normalize(result));
    }
    inputs.push(
        json!({"query": "needle", "selection": {"wiki_dir": DIR}, "plain": true, "limits": {}}),
    );
    native.push(normalize(search(
        &plain_ctx,
        &plain_id,
        &selection(DIR, &[]).unwrap(),
        "needle",
        None,
    )));
    let config = crate::config::ConfigFile::from_bytes(
        &f.root.join(".oah/config.toml"),
        Some(CONFIG.as_bytes().to_vec()),
    )
    .unwrap();
    let config = crate::config::ProjectTools::read(&config).unwrap();
    let supplied = Selection::new(
        &config.wiki.dir.value,
        &config.managed.wiki_index.exclude.value,
    )
    .unwrap();
    inputs.push(json!({"query": "needle", "selection": {"wiki_dir": config.wiki.dir.value, "exclude": config.managed.wiki_index.exclude.value}, "limits": {}}));
    native.push(normalize(search(&ctx, &project, &supplied, "needle", None)));
    inputs.push(json!({"query": "needle", "limits": {}}));
    native.push(normalize(search(
        &ctx,
        &project,
        &Selection::new(&config.wiki.dir.value, &[]).unwrap(),
        "needle",
        None,
    )));
    assert_eq!(
        inventory(&f.scratch),
        before,
        "native search changed the fixture"
    );
    let mut python = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(checkout)
        .arg(&f.root)
        .arg(&f.outside)
        .env_clear()
        .envs(f.env.vars())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    python
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&inputs).unwrap())
        .unwrap();
    let output = python.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "oracle exited with {}",
        output.status
    );
    let released: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(native.len(), released.len());
    for (i, ((ours, theirs), input)) in native.into_iter().zip(released).zip(inputs).enumerate() {
        assert_eq!(ours, theirs, "case {i} {input}");
    }
    assert_eq!(
        inventory(&f.scratch),
        before,
        "release search changed the fixture"
    );
}

fn normalize(result: Result<Answer, Error>) -> Value {
    let code = match result {
        Ok(answer) => {
            return serde_json::from_str(&serde_json::to_string(&answer).unwrap()).unwrap();
        }
        Err(Error::Selection) => "OAH_WIKI_INDEX_SELECTION",
        Err(Error::EmptyQuery | Error::InvalidLimit) => "OAH_WIKI_INDEX_USAGE",
        Err(Error::Worktree) => "OAH_WIKI_INDEX_NOT_A_REPO",
        Err(other) => panic!("unexpected native refusal: {other:?}"),
    };
    json!({"schema": 1, "ok": false, "action": "text_search", "code": code})
}

const ORACLE: &str = r#"
import json
import pathlib
import subprocess
import sys
import unicodedata

checkout, worktree, plain = map(pathlib.Path, sys.argv[1:])
pin = 'a02ace8a61a86562eced2d32a093739584f47150'
git = ['git', '--no-replace-objects', '--no-optional-locks', '-C', str(checkout)]
assert subprocess.check_output(git + ['rev-parse', 'HEAD']).decode().strip() == pin
assert not subprocess.check_output(git + ['status', '--porcelain', '--untracked-files=all', '--ignored=matching', '--', 'src'])
assert (sys.implementation.name, sys.version_info[:3]) == ('cpython', (3, 14, 4))
assert unicodedata.unidata_version == '16.0.0'
sys.path.insert(0, str(checkout / 'src'))
from oah import paths, project_tools_wiki_index as wiki

original = paths.run_git
allowed = {
    ('rev-parse', '--show-toplevel'),
    ('rev-parse', '--path-format=absolute', '--git-common-dir'),
    ('symbolic-ref', '--quiet', '--short', 'HEAD'),
    ('rev-parse', '--verify', '--quiet', 'HEAD'),
}

def discovery(cwd, *args):
    assert args in allowed, args
    assert cwd in (worktree, plain), cwd
    return original(cwd, *args)

def forbidden(*args, **kwargs):
    raise AssertionError('text search called an index or provider')

paths.run_git = discovery
wiki._run_tool = wiki._ollama = wiki._load_state = forbidden

results = []
for case in json.load(sys.stdin):
    root = plain if case.pop('plain', False) else worktree
    limits = wiki.Limits(**case.pop('limits'))
    answer = wiki.text_search(root, limits=limits, **case)
    if not answer['ok']:
        assert answer.pop('message')
    results.append(answer)
json.dump(results, sys.stdout, ensure_ascii=True)
"#;
