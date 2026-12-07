// 위키 노트 이웃 검사: 실제 폴더의 합성 위키에서 노트 열기, 링크 해석(확정·모호·없음·밖), 들어오는 링크, 많은 링크의 상한, 잘못된 경로와 유니코드를 본다.
#![cfg(any(target_os = "macos", windows))]

use oah_core::fsx::skill_publish::ProjectRoot;
use oah_core::project_tools::wiki::{
    BacklinkState, LinkState, NOTE_BACKLINKS_MAX, NOTE_LINKS_MAX, WikiError, WikiNoteCandidate,
    WikiNoteRequest, note,
};
use std::fs;
use std::path::PathBuf;
use std::time::Instant;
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

    fn open(&self, note_path: &str) -> Result<oah_core::project_tools::wiki::WikiNote, WikiError> {
        note(
            &self.root,
            &WikiNoteRequest {
                dir: String::from("docs/wiki"),
                note: note_path.to_string(),
            },
        )
    }
}

#[test]
fn a_note_opens_as_text_with_its_links_and_backlinks() {
    let wiki = Wiki::new();
    wiki.write(
        "docs/wiki/index.md",
        "# Index\n- [[출시 계획]]\n- [[retry]]\n- [guide](guide.md)\n",
    );
    wiki.write(
        "docs/wiki/결정/출시 계획.md",
        "---\ntitle: \"2026 출시 계획\"\n---\n# 출시\nSee [[retry]], [[gone]], [up](../../../README.md), \
         ![[d.png]], [index](../index.md) and [[index]] again [[index|twice]].\n`[[not-a-link]]`\n",
    );
    wiki.write("docs/wiki/결정/retry.md", "# Retry A\n[[출시 계획]]\n");
    wiki.write("docs/wiki/notes/retry.md", "# Retry B\n");
    wiki.write("docs/wiki/attachments/d.png", "png");
    wiki.write(
        "docs/wiki/guide.md",
        "Back to [plan](결정/출시%20계획.md).\n",
    );
    wiki.write(
        "docs/wiki/archive/old.md",
        "[[출시 계획]] from the archive\n",
    );
    let shown = wiki.open("결정/출시 계획.md").unwrap();
    assert_eq!(shown.path, "결정/출시 계획.md");
    assert_eq!(shown.title.as_deref(), Some("2026 출시 계획"));
    assert!(shown.revision.starts_with("sha256:") && shown.text.contains("# 출시"));
    let states: Vec<(String, LinkState, Option<String>, usize)> = shown
        .links
        .iter()
        .map(|link| {
            (
                link.target.clone(),
                link.state,
                link.path.clone(),
                link.count,
            )
        })
        .collect();
    assert_eq!(
        states,
        [
            // From the note's own folder first: 결정/retry.md is the link, not an ambiguous name.
            (
                String::from("retry"),
                LinkState::Note,
                Some(String::from("결정/retry.md")),
                1
            ),
            (String::from("gone"), LinkState::Missing, None, 1),
            (
                String::from("d.png"),
                LinkState::File,
                Some(String::from("attachments/d.png")),
                1
            ),
            // Three links lead to index.md: one entry, counted three times. On one line the [[name]] links are
            // read before the Markdown paths, so [[index]] names the entry.
            (
                String::from("index"),
                LinkState::Note,
                Some(String::from("index.md")),
                3
            ),
            (
                String::from("../../../README.md"),
                LinkState::Outside,
                None,
                1
            ),
        ]
    );
    let back: Vec<(&str, BacklinkState)> = shown
        .backlinks
        .iter()
        .map(|link| (link.path.as_str(), link.state))
        .collect();
    assert_eq!(
        back,
        [
            ("guide.md", BacklinkState::Confirmed),
            ("index.md", BacklinkState::Confirmed),
            ("결정/retry.md", BacklinkState::Confirmed),
        ]
    );
    assert_eq!(shown.backlinks[1].title.as_deref(), Some("Index"));
    // The archive is named, not read for backlinks.
    assert!(
        !shown
            .backlinks
            .iter()
            .any(|link| link.path.starts_with("archive/"))
    );

    // From the wiki root, [[retry]] is ambiguous: both candidates, and an uncertain backlink on each.
    let index = wiki.open("index.md").unwrap();
    let retry = index
        .links
        .iter()
        .find(|link| link.target == "retry")
        .unwrap();
    assert_eq!(retry.state, LinkState::Ambiguous);
    assert_eq!(
        retry.candidates,
        [
            WikiNoteCandidate {
                path: String::from("notes/retry.md"),
                open: Some(String::from("notes/retry.md")),
            },
            WikiNoteCandidate {
                path: String::from("결정/retry.md"),
                open: Some(String::from("결정/retry.md")),
            },
        ]
    );
    let other = wiki.open("notes/retry.md").unwrap();
    assert_eq!(other.backlinks.len(), 1);
    assert_eq!(
        (other.backlinks[0].path.as_str(), other.backlinks[0].state),
        ("index.md", BacklinkState::Ambiguous)
    );
}

#[test]
fn an_ambiguous_folder_candidate_is_spelled_as_a_folder() {
    let wiki = Wiki::new();
    wiki.write("docs/wiki/a/retry.md/inside.md", "# Inside\n");
    wiki.write("docs/wiki/b/retry.md", "# B\n");
    wiki.write("docs/wiki/from.md", "[[retry]]\n");
    let shown = wiki.open("from.md").unwrap();
    let link = &shown.links[0];
    assert_eq!(link.state, LinkState::Ambiguous);
    // The folder is shown with a trailing /; whether it opens comes from the index, not from that spelling.
    assert_eq!(
        link.candidates,
        [
            WikiNoteCandidate {
                path: String::from("a/retry.md/"),
                open: None,
            },
            WikiNoteCandidate {
                path: String::from("b/retry.md"),
                open: Some(String::from("b/retry.md")),
            },
        ]
    );
    assert_eq!(link.candidates_total, 2);
    let back = wiki.open("b/retry.md").unwrap();
    assert_eq!(back.backlinks[0].state, BacklinkState::Ambiguous);
}

/// Every Open argument the answer offers is one the note reader accepts, and every refused path stays listed without
/// one. The ambiguous `[[retry]]` covers an ordinary note, a Unicode compatibility spelling of `.md`, an attachment, a
/// folder named like a note and a Markdown path longer than the reader takes; the long note is also a direct link and a
/// backlink.
#[test]
fn note_actions_are_what_the_note_reader_opens() {
    let wiki = Wiki::new();
    let long = format!(
        "{}/{}/{}/{}/retry.md",
        "l".repeat(100),
        "m".repeat(100),
        "n".repeat(100),
        "o".repeat(112)
    );
    assert_eq!(long.chars().count(), 424);
    wiki.write("docs/wiki/b/retry.md", "# Ordinary\n");
    wiki.write(
        "docs/wiki/a/retry\u{FF0E}\u{FF4D}\u{FF44}",
        "# Wide\n[[index]]\n",
    );
    wiki.write("docs/wiki/c/retry", "attachment");
    wiki.write("docs/wiki/d/retry.md/inside.md", "# Inside\n");
    wiki.write(&format!("docs/wiki/{long}"), "# Long\n[[index]]\n");
    wiki.write(
        "docs/wiki/index.md",
        &format!(
            "# Index\n[[retry]]\n[long]({long})\n[ordinary](b/retry.md)\n[folder](d/retry.md)\n"
        ),
    );
    let shown = wiki.open("index.md").unwrap();
    let opens = |path: &str| wiki.open(path).is_ok();

    let retry = shown
        .links
        .iter()
        .find(|link| link.target == "retry")
        .unwrap();
    assert_eq!(retry.state, LinkState::Ambiguous);
    let listed: Vec<(&str, Option<&str>)> = retry
        .candidates
        .iter()
        .map(|candidate| (candidate.path.as_str(), candidate.open.as_deref()))
        .collect();
    let wide = "a/retry\u{FF0E}\u{FF4D}\u{FF44}";
    assert_eq!(
        listed,
        [
            (wide, Some(wide)),
            ("b/retry.md", Some("b/retry.md")),
            ("c/retry", None),
            ("d/retry.md/", None),
            (long.as_str(), None),
        ]
    );
    assert_eq!(retry.candidates_total, 5);
    for candidate in &retry.candidates {
        // The reader is asked with the shown path: an action exists exactly when the reader opens it.
        assert_eq!(
            candidate.open.is_some(),
            opens(&candidate.path),
            "{:?}",
            candidate.path
        );
        if let Some(open) = &candidate.open {
            assert!(opens(open), "{open:?}");
        }
    }
    for link in shown.links.iter().filter(|link| link.path.is_some()) {
        let path = link.path.as_deref().unwrap();
        assert_eq!(link.open.is_some(), opens(path), "{path:?}");
    }
    // The written target is bounded for display; the link is found by where it leads.
    let direct = shown
        .links
        .iter()
        .find(|link| link.path.as_deref() == Some(long.as_str()))
        .unwrap();
    assert_eq!(
        (direct.state, direct.open.as_deref()),
        (LinkState::Note, None)
    );
    let folder = shown
        .links
        .iter()
        .find(|link| link.target == "d/retry.md")
        .unwrap();
    assert_eq!(
        (folder.state, folder.open.as_deref()),
        (LinkState::Folder, None)
    );

    let backlinks: Vec<(&str, Option<&str>)> = shown
        .backlinks
        .iter()
        .map(|link| (link.path.as_str(), link.open.as_deref()))
        .collect();
    assert_eq!(backlinks, [(wide, Some(wide)), (long.as_str(), None)]);
    for link in &shown.backlinks {
        assert_eq!(link.open.is_some(), opens(&link.path), "{:?}", link.path);
    }
}

#[test]
fn a_confirmed_backlink_cites_the_first_line_that_confirmed_it() {
    let wiki = Wiki::new();
    wiki.write("docs/wiki/a/retry.md", "# A\n");
    wiki.write("docs/wiki/b/retry.md", "# B\n");
    wiki.write(
        "docs/wiki/from.md",
        "[[retry]]\n[[b/retry]]\n[[b/retry]]\n[[retry]]\n",
    );
    let shown = wiki.open("b/retry.md").unwrap();
    let link = &shown.backlinks[0];
    assert_eq!(
        (link.state, link.line, link.count),
        (BacklinkState::Confirmed, 2, 4)
    );
}

#[test]
fn bad_missing_and_unreadable_notes_are_refused_with_a_reason() {
    let wiki = Wiki::new();
    wiki.write("docs/wiki/index.md", "# Index\n");
    fs::write(wiki.project.join("docs/wiki/binary.md"), [0xff, 0xfe, 0x00]).unwrap();
    for bad in [
        "../secret.md",
        "/etc/passwd.md",
        "a\\b.md",
        "notes.txt",
        ".obsidian/x.md",
        "",
    ] {
        assert!(
            matches!(wiki.open(bad), Err(WikiError::NoteInvalid { .. })),
            "{bad:?}"
        );
    }
    assert!(matches!(
        wiki.open("gone.md"),
        Err(WikiError::NoteMissing { .. })
    ));
    assert!(matches!(
        wiki.open("binary.md"),
        Err(WikiError::NoteUnreadable { .. })
    ));
    let missing = note(
        &wiki.root,
        &WikiNoteRequest {
            dir: String::from("no/such/wiki"),
            note: String::from("index.md"),
        },
    );
    assert!(matches!(missing, Err(WikiError::Missing { .. })));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            wiki.project.join("docs/wiki/index.md"),
            wiki.project.join("docs/wiki/linked.md"),
        )
        .unwrap();
        assert!(matches!(
            wiki.open("linked.md"),
            Err(WikiError::Unsafe { .. })
        ));
    }
}

#[test]
fn many_links_and_many_backlinks_stay_within_the_answer_bounds() {
    let wiki = Wiki::new();
    let fanout = NOTE_LINKS_MAX + 700;
    let hub: String = (0..fanout)
        .map(|n| format!("- [[note-{n:04}]]\n"))
        .collect();
    wiki.write("docs/wiki/hub.md", &hub);
    for n in 0..fanout {
        // Every note links back to the hub, so the hub has more backlinks than one answer lists.
        wiki.write(
            &format!("docs/wiki/notes/{:02}/note-{n:04}.md", n % 40),
            &format!("# Note {n}\n[[hub]]\n"),
        );
    }
    let started = Instant::now();
    let shown = wiki.open("hub.md").unwrap();
    let took = started.elapsed();
    assert_eq!(
        (shown.links.len(), shown.links_total),
        (NOTE_LINKS_MAX, fanout)
    );
    assert!(shown.links.iter().all(|link| link.state == LinkState::Note));
    assert_eq!(
        (shown.backlinks.len(), shown.backlinks_total),
        (NOTE_BACKLINKS_MAX, fanout)
    );
    assert_eq!(shown.files_scanned, fanout);
    assert!(!shown.scan_truncated);
    eprintln!(
        "WIKI_NOTE_FANOUT notes={} links={} backlinks={} took_ms={}",
        fanout + 1,
        shown.links_total,
        shown.backlinks_total,
        took.as_millis()
    );
}
