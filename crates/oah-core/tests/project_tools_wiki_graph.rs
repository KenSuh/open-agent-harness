#![cfg(any(target_os = "macos", windows))]

use oah_core::app::graph::{GraphProject, GraphState, project_wiki_graph, project_wiki_graph_note};
use oah_core::app::{Session, project_open};
use oah_core::paths::{Env, canonical_folder};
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
    fs::write(
        wiki.join("index.md"),
        "---\ntitle: Index\nfake: '[[notes/retry]]'\n---\n\
         [[결정/출시 계획#섹션|Launch]]\n\
         [valid reference][ref]\n\
         [[retry]] and [[missing]]\n\
         `[[notes/retry]]`\n\
         ```markdown\n[[notes/retry]]\n```\n\
         \\[escaped](notes/retry.md)\n\
         <https://example.org/notes/retry.md>\n\n\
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
