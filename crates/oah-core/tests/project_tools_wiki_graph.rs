#![cfg(any(target_os = "macos", windows))]

use oah_core::app::graph::{GraphProject, GraphState, project_wiki_graph, project_wiki_graph_note};
use oah_core::app::{Session, project_open};
use oah_core::fsx::skill_publish::ProjectRoot;
use oah_core::paths::{Env, canonical_folder};
use oah_core::project_tools::wiki::{LinkState, WikiNoteRequest, note};
use oah_core::tasks::{CancelToken, NoProgress};
use std::fs;

#[test]
fn wiki_graph_resolves_actual_markdown_and_preserves_source_lines() {
    let temp = tempfile::tempdir().unwrap();
    let home = canonical_folder(temp.path()).unwrap();
    let project = home.join("project");
    let wiki = project.join("docs/wiki");
    for subdir in ["결정", "notes", "other"] {
        fs::create_dir_all(wiki.join(subdir)).unwrap();
    }
    fs::create_dir_all(wiki.join(["d"; 14].join("/"))).unwrap();
    fs::write(
        wiki.join("index.md"),
        "---\ntitle: Index\nfake: '[[notes/retry]]'\n---\n\
         [[출시 계획#섹션|Launch]]\n\
         [valid reference][ref]\n\
         [[retry]] and [[missing]]\n\
         `[[notes/retry]]`\n\
         ```markdown\n[[notes/retry]]\n```\n\
         \\[escaped](notes/retry.md)\n\
         <https://example.org/notes/retry.md>\n\n\
         <maintainer@example.org> and [email](mailto:maintainer@example.org)\n\n\
         \x20   [[notes/retry]]\n\n\
         [ref]: <other/space name.md>\n\
         [unused]: notes/retry.md\n",
    )
    .unwrap();
    fs::write(
        wiki.join("결정/출시 계획.md"),
        "# 출시 계획\n[Home](../index.md)\n",
    )
    .unwrap();
    fs::write(wiki.join("notes/retry.md"), "# First retry").unwrap();
    fs::write(wiki.join("other/retry.md"), "# Other retry").unwrap();
    fs::write(wiki.join("other/space name.md"), "# Reference").unwrap();
    let mut env = Env::from_process().unwrap();
    env.set(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, &home);
    env.set("GIT_CEILING_DIRECTORIES", &home);
    let session = Session::new(env);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    project_open(&ctx, &project).unwrap();
    let selected = GraphProject::current(&session).unwrap();
    let data = project_wiki_graph(&ctx, &selected).unwrap();
    assert_eq!(data.state, GraphState::Ready);
    assert_eq!(data.total_nodes, Some(5));
    assert!(data.truncated);
    assert_eq!(data.unresolved_links, Some(2));
    let node = |label| data.nodes.iter().find(|node| node.label == label).unwrap();
    let evidence: Vec<_> = data
        .edges
        .iter()
        .map(|edge| {
            (
                &edge.source,
                &edge.target,
                edge.path.as_deref().unwrap(),
                edge.line.unwrap(),
            )
        })
        .collect();
    assert_eq!(
        evidence,
        [
            (
                &node("Index").id,
                &node("출시 계획").id,
                "docs/wiki/index.md",
                5
            ),
            (
                &node("Index").id,
                &node("Reference").id,
                "docs/wiki/index.md",
                6
            ),
            (
                &node("출시 계획").id,
                &node("Index").id,
                "docs/wiki/결정/출시 계획.md",
                2
            ),
        ]
    );
    let panel = note(
        &ProjectRoot::open(&project, &home).unwrap(),
        &WikiNoteRequest {
            dir: "docs/wiki".into(),
            note: "index.md".into(),
        },
    )
    .unwrap();
    let panel_links: Vec<_> = panel
        .links
        .iter()
        .filter(|link| link.state == LinkState::Note)
        .map(|link| (link.path.as_deref().unwrap(), link.line))
        .collect();
    assert_eq!(
        panel_links,
        [("결정/출시 계획.md", 5), ("other/space name.md", 6)]
    );
    let path = node("출시 계획").path.as_deref().unwrap();
    let note = project_wiki_graph_note(&ctx, &selected, path).unwrap();
    assert_eq!(
        (note.title.as_str(), note.path.as_str()),
        ("출시 계획", path)
    );
    assert_eq!(note.content, "# 출시 계획\n[Home](../index.md)\n");
    fs::remove_file(wiki.join("결정/출시 계획.md")).unwrap();
    assert!(project_wiki_graph_note(&ctx, &selected, path).is_err());
    project_open(&ctx, &project).unwrap();
    assert!(project_wiki_graph(&ctx, &selected).is_err());
}

#[test]
fn wiki_graph_reaches_its_node_limit_and_reports_additional_notes() {
    let temp = tempfile::tempdir().unwrap();
    let home = canonical_folder(temp.path()).unwrap();
    let project = home.join("project");
    let wiki = project.join("docs/wiki");
    fs::create_dir_all(&wiki).unwrap();
    for index in 0..6001 {
        fs::write(wiki.join(format!("note-{index:04}.md")), "# Note\n").unwrap();
    }
    let mut env = Env::from_process().unwrap();
    env.set(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, &home);
    env.set("GIT_CEILING_DIRECTORIES", &home);
    let session = Session::new(env);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    project_open(&ctx, &project).unwrap();

    let data = project_wiki_graph(&ctx, &GraphProject::current(&session).unwrap()).unwrap();
    assert_eq!((data.nodes.len(), data.total_nodes), (6000, Some(6001)));
    assert!(data.truncated);
    assert_eq!(data.unparsed_files, Some(0));
}

#[test]
fn wiki_graph_counts_notes_it_cannot_parse_without_reporting_a_budget_limit() {
    let temp = tempfile::tempdir().unwrap();
    let home = canonical_folder(temp.path()).unwrap();
    let project = home.join("project");
    let wiki = project.join("docs/wiki");
    fs::create_dir_all(&wiki).unwrap();
    fs::write(wiki.join("note.md"), "# Note\n[[bad]]\n[[oversized]]\n").unwrap();
    fs::write(wiki.join("bad.md"), [0xff]).unwrap();
    fs::write(wiki.join("oversized.md"), vec![b'a'; (1 << 20) + 1]).unwrap();
    fs::create_dir_all(wiki.join("archive")).unwrap();
    fs::write(wiki.join("archive/ignored.md"), [0xff]).unwrap();
    let mut env = Env::from_process().unwrap();
    env.set(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, &home);
    env.set("GIT_CEILING_DIRECTORIES", &home);
    let session = Session::new(env);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    project_open(&ctx, &project).unwrap();

    let data = project_wiki_graph(&ctx, &GraphProject::current(&session).unwrap()).unwrap();
    assert_eq!(data.unparsed_files, Some(2));
    assert_eq!((data.nodes.len(), data.total_nodes), (1, Some(1)));
    assert_eq!(data.unresolved_links, Some(0));
    assert!(!data.truncated);
}
