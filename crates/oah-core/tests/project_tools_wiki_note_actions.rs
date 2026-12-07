// 위키 노트 열기 동작 검사: 텍스트 검색 결과·링크·모호한 후보·들어오는 링크의 열기 인자가 노트 읽기가 실제로 여는 것과 같고, 이름 충돌·긴 경로·잘린 목록에서는 증거로만 남는지 본다.
#![cfg(any(target_os = "macos", windows))]

use oah_core::fsx::skill_publish::ProjectRoot;
use oah_core::project_tools::wiki::{
    LinkState, WikiError, WikiNote, WikiNoteRequest, WikiSearchRequest, WikiSearchResult, note,
    search,
};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

struct Wiki {
    root: ProjectRoot,
    project: PathBuf,
    _temp: TempDir,
}

impl Wiki {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let (project, home) = (base.join("project"), base.join("home"));
        fs::create_dir(&project).unwrap();
        fs::create_dir(&home).unwrap();
        Self {
            root: ProjectRoot::open(&project, &home).unwrap(),
            project,
            _temp: temp,
        }
    }

    fn write(&self, rel: &str, text: &str) {
        let path = rel
            .split('/')
            .fold(self.project.clone(), |path, part| path.join(part));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn open(&self, note_path: &str) -> Result<WikiNote, WikiError> {
        note(
            &self.root,
            &WikiNoteRequest {
                dir: String::from("docs/wiki"),
                note: note_path.to_string(),
            },
        )
    }
}

impl Wiki {
    fn search(&self, query: &str) -> WikiSearchResult {
        search(
            &self.root,
            &WikiSearchRequest {
                dir: String::from("docs/wiki"),
                query: query.to_string(),
                max_hits: Some(200),
            },
        )
        .unwrap()
    }

    /// An offered action is genuine only when the reader opens exactly that spelling.
    fn opens_as_itself(&self, open: &str) -> bool {
        matches!(self.open(open), Ok(shown) if shown.path == open)
    }
}

/// A fullwidth `.md` (U+FF0E U+FF4D U+FF44): the same portable name as `.md`, a different spelling on disk.
const FW: &str = "\u{FF0E}\u{FF4D}\u{FF44}";

/// Every note holds "needle" on line 2 and links back to the index. Returns the 424-character Markdown path.
fn fixture(wiki: &Wiki) -> String {
    let long = format!(
        "{}/{}/{}/{}/retry.md",
        "l".repeat(100),
        "m".repeat(100),
        "n".repeat(100),
        "o".repeat(112)
    );
    assert_eq!(long.chars().count(), 424);
    let body = "# Note\nneedle here\n[[index]]\n";
    // Same-folder collision: ASCII and fullwidth .md in a/, beside an unrelated b/retry.md.
    wiki.write("docs/wiki/a/retry.md", body);
    wiki.write(&format!("docs/wiki/a/retry{FW}"), body);
    wiki.write("docs/wiki/b/retry.md", body);
    // A fullwidth .md that collides with nothing, and a Markdown path longer than the reader takes.
    wiki.write(&format!("docs/wiki/w/wide{FW}"), body);
    wiki.write(&format!("docs/wiki/{long}"), body);
    // Ancestor collisions with unambiguous leaves: two folders (x, fullwidth x), a file and a folder (z).
    wiki.write("docs/wiki/x/alpha.md", body);
    wiki.write("docs/wiki/\u{FF58}/beta.md", body);
    wiki.write("docs/wiki/z", "attachment");
    wiki.write("docs/wiki/\u{FF5A}/delta.md", body);
    // A link-like entry spelled like a folder: the walk never follows it, yet it shares the folder's name.
    wiki.write("docs/wiki/y/gamma.md", body);
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        wiki.project.join("docs/wiki/b"),
        wiki.project.join("docs/wiki/\u{FF59}"),
    )
    .unwrap();
    // The noncolliding Unicode control.
    wiki.write("docs/wiki/결정/노트.md", body);
    wiki.write(
        "docs/wiki/index.md",
        &format!(
            "# Index\nneedle\n[[retry]]\n[a](a/retry.md)\n[[alpha]]\n[[beta]]\n[[delta]]\n[[gamma]]\n[[노트]]\n[[wide]]\n[long]({long})\n"
        ),
    );
    long
}

/// The paths the reader refuses because a name in them is shared by portable key.
fn colliding() -> Vec<String> {
    let mut paths = vec![
        String::from("a/retry.md"),
        format!("a/retry{FW}"),
        String::from("x/alpha.md"),
        String::from("\u{FF58}/beta.md"),
        String::from("\u{FF5A}/delta.md"),
    ];
    if cfg!(unix) {
        paths.push(String::from("y/gamma.md"));
    }
    paths
}

/// G6: a text search hit carries an open path exactly when the note reader opens it, and that path is the hit's own
/// spelling. Hits without one keep their file, line, heading and text, in order.
#[test]
fn search_hit_actions_are_what_the_note_reader_opens() {
    let wiki = Wiki::new();
    let long = fixture(&wiki);
    let found = wiki.search("needle");
    assert!(!found.truncated);
    let wide = format!("w/wide{FW}");
    let mut expected: Vec<(String, Option<String>)> = vec![
        (String::from("a/retry.md"), None),
        (format!("a/retry{FW}"), None),
        (String::from("b/retry.md"), Some(String::from("b/retry.md"))),
        (String::from("index.md"), Some(String::from("index.md"))),
        (long.clone(), None),
        (wide.clone(), Some(wide.clone())),
        (String::from("x/alpha.md"), None),
        (
            String::from("y/gamma.md"),
            if cfg!(unix) {
                None
            } else {
                Some(String::from("y/gamma.md"))
            },
        ),
        (
            String::from("결정/노트.md"),
            Some(String::from("결정/노트.md")),
        ),
        (String::from("\u{FF58}/beta.md"), None),
        (String::from("\u{FF5A}/delta.md"), None),
    ];
    expected.sort();
    let mut shown: Vec<(String, Option<String>)> = found
        .hits
        .iter()
        .map(|hit| (hit.file.clone(), hit.open.clone()))
        .collect();
    shown.sort();
    assert_eq!(shown, expected);
    assert_eq!(found.hits.len(), expected.len());
    for hit in &found.hits {
        assert_eq!(
            hit.open.is_some(),
            wiki.open(&hit.file).is_ok(),
            "{:?}",
            hit.file
        );
        if let Some(open) = &hit.open {
            assert_eq!(open, &hit.file);
            assert!(wiki.opens_as_itself(open), "{open:?}");
        }
        assert_eq!(hit.line, 2, "{:?}", hit.file);
        let heading = if hit.file == "index.md" {
            "Index"
        } else {
            "Note"
        };
        assert_eq!(hit.heading.as_deref(), Some(heading));
        assert!(hit.context.contains("needle"));
    }
    // Hits keep the search's file order.
    let order: Vec<&str> = found.hits.iter().map(|hit| hit.file.as_str()).collect();
    assert_eq!(order.first(), Some(&"a/retry.md"));
    assert!(order.contains(&long.as_str()));
}

/// G7: names that share a portable key, in the same folder or in a folder above, offer no action through search,
/// direct links, ambiguous candidates or backlinks, and no action ever names another spelling. The noncolliding
/// Unicode note and fullwidth .md still open.
#[test]
fn colliding_names_offer_no_action_and_never_another_spelling() {
    let wiki = Wiki::new();
    let long = fixture(&wiki);
    for path in colliding() {
        assert!(
            matches!(wiki.open(&path), Err(WikiError::Unsafe { .. })),
            "{path:?}"
        );
    }
    let wide = format!("w/wide{FW}");
    assert!(wiki.opens_as_itself(&wide) && wiki.opens_as_itself("결정/노트.md"));

    // Search: every colliding file is still a hit, without an action.
    let found = wiki.search("needle");
    for path in colliding() {
        let hit = found.hits.iter().find(|hit| hit.file == path).unwrap();
        assert_eq!(hit.open, None, "{path:?}");
    }

    let shown = wiki.open("index.md").unwrap();
    let link = |target: &str| {
        shown
            .links
            .iter()
            .find(|link| link.target == target)
            .unwrap_or_else(|| panic!("{target:?}"))
    };
    // Direct links: the written ASCII path leads to a shared name and has no action; it never opens the fullwidth one.
    let direct = link("a/retry.md");
    assert_eq!(
        (direct.state, direct.open.as_deref()),
        (LinkState::Note, None)
    );
    for target in ["alpha", "beta", "delta"] {
        assert_eq!(link(target).state, LinkState::Note, "{target:?}");
        assert_eq!(link(target).open, None, "{target:?}");
    }
    if cfg!(unix) {
        assert_eq!(link("gamma").open, None);
    }
    assert_eq!(link("노트").open.as_deref(), Some("결정/노트.md"));
    assert_eq!(link("wide").open.as_deref(), Some(wide.as_str()));

    // Ambiguous candidates: the shared name is listed as evidence; the unrelated b/retry.md still opens.
    let retry = link("retry");
    assert_eq!(retry.state, LinkState::Ambiguous);
    let candidates: Vec<(&str, Option<&str>)> = retry
        .candidates
        .iter()
        .map(|candidate| (candidate.path.as_str(), candidate.open.as_deref()))
        .collect();
    let survivor = format!("a/retry{FW}");
    assert_eq!(
        candidates,
        [
            (survivor.as_str(), None),
            ("b/retry.md", Some("b/retry.md")),
            (long.as_str(), None),
        ]
    );

    // Backlinks: both spellings of a/retry link here and are listed; neither has an action.
    let backlinks: Vec<(&str, Option<&str>)> = shown
        .backlinks
        .iter()
        .map(|link| (link.path.as_str(), link.open.as_deref()))
        .collect();
    for path in colliding() {
        assert!(backlinks.contains(&(path.as_str(), None)), "{path:?}");
    }
    assert!(backlinks.contains(&("b/retry.md", Some("b/retry.md"))));
    assert!(backlinks.contains(&("결정/노트.md", Some("결정/노트.md"))));
    assert!(backlinks.contains(&(wide.as_str(), Some(wide.as_str()))));

    // Every action anywhere is its own display spelling and opens as itself; every refused path has none.
    let mut actions: Vec<(String, Option<String>)> = Vec::new();
    actions.extend(
        found
            .hits
            .iter()
            .map(|hit| (hit.file.clone(), hit.open.clone())),
    );
    for link in &shown.links {
        if let Some(path) = &link.path {
            actions.push((path.clone(), link.open.clone()));
        }
        for candidate in &link.candidates {
            actions.push((candidate.path.clone(), candidate.open.clone()));
        }
    }
    actions.extend(
        shown
            .backlinks
            .iter()
            .map(|link| (link.path.clone(), link.open.clone())),
    );
    for (path, open) in &actions {
        match open {
            Some(open) => {
                assert_eq!(open, path);
                assert!(wiki.opens_as_itself(open), "{open:?}");
            }
            None => assert!(!wiki.opens_as_itself(path), "{path:?}"),
        }
    }
}

/// A folder listing cut at the walk's bound cannot prove a name unique: its notes stay hits without an action and the
/// search says it is partial, though the reader's own larger lookup still opens the note.
#[test]
fn a_truncated_folder_offers_no_action_and_reports_partial_coverage() {
    let wiki = Wiki::new();
    wiki.write("docs/wiki/big/a.md", "# A\nneedle\n");
    let big = wiki.project.join("docs/wiki/big");
    for n in 0..10_000 {
        fs::write(big.join(format!("f{n:05}.txt")), "").unwrap();
    }
    let found = wiki.search("needle");
    assert!(found.truncated);
    let hit = found
        .hits
        .iter()
        .find(|hit| hit.file == "big/a.md")
        .unwrap();
    assert_eq!(hit.open, None);
    assert!(wiki.opens_as_itself("big/a.md"));
}
