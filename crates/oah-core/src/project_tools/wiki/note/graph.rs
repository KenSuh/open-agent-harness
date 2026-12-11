use super::{
    Content, Link, LinkState, ProjectRoot, SEARCH_BYTES_MAX, SEARCH_FILE_BYTES_MAX,
    SEARCH_FILES_MAX, Walk, WikiError, join, locate, open_note, openable, plain, project_folder,
    read_text, rel_dir, rel_note, resolve_link, title_of,
};
use crate::project_tools::graph::{
    EDGE_LIMIT, GraphData, GraphEdge, GraphNode, GraphNote, GraphState, NODE_LIMIT,
};
use crate::project_tools::wiki::copy::local_markdown_path;
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const GRAPH_BYTES: usize = 4 << 20;
const LINK_SCAN_LIMIT: usize = 120_000;

pub(crate) fn graph(root: &ProjectRoot, dir: &str, selection: u64) -> Result<GraphData, WikiError> {
    let located = locate(&project_folder(root)?, &rel_dir(dir)?)?;
    if located.missing > 0 {
        return Ok(GraphData::unavailable(GraphState::Missing));
    }
    let dir = located.dir();
    let mut walk = Walk::default();
    walk.folder(&located.deepest, "", 0, false, true);
    let mut data = GraphData::unavailable(GraphState::Empty);
    data.truncated = walk.truncated || walk.skipped > 0;
    let mut sources = BTreeMap::new();
    let mut remaining = SEARCH_BYTES_MAX;
    let mut total_nodes = 0;
    for notes in &walk.notes {
        for (name, path) in &notes.files {
            if openable(&walk.index, path).is_none() {
                data.truncated = true;
                continue;
            }
            total_nodes += 1;
            if total_nodes > SEARCH_FILES_MAX || remaining == 0 {
                data.truncated = true;
                continue;
            }
            let Ok(Content::Bytes(bytes)) = notes
                .folder
                .read(name, remaining.min(SEARCH_FILE_BYTES_MAX))
            else {
                data.truncated = true;
                continue;
            };
            remaining -= bytes.len() as u64;
            let Ok(text) = String::from_utf8(bytes) else {
                data.truncated = true;
                continue;
            };
            sources.insert(path.as_str(), text);
        }
    }

    let mut budget = GRAPH_BYTES;
    let mut visible = BTreeMap::new();
    for (path, text) in &sources {
        let project_path = join(&dir, path);
        let id = format!("wiki:{selection}:{project_path}");
        let node = GraphNode {
            id: id.clone(),
            label: label(path, text),
            kind: "note".into(),
            group: path.split_once('/').map_or("", |(group, _)| group).into(),
            path: Some(project_path),
        };
        if data.nodes.len() == NODE_LIMIT || !reserve(&node, &mut budget) {
            data.truncated = true;
            break;
        }
        visible.insert(*path, id);
        data.nodes.push(node);
    }

    let (mut links_scanned, mut total_edges, mut unresolved) = (0, 0, 0);
    'notes: for (source, text) in &sources {
        let mut targets = BTreeSet::new();
        for link in markdown_links(text) {
            if links_scanned == LINK_SCAN_LIMIT {
                data.truncated = true;
                break 'notes;
            }
            links_scanned += 1;
            let resolved = resolve_link(&walk.index, source, &link, !walk.truncated);
            let target = match (resolved.state, resolved.path) {
                (LinkState::Note, Some(target)) if sources.contains_key(target.as_str()) => target,
                (LinkState::Note, Some(target)) if openable(&walk.index, &target).is_some() => {
                    continue;
                }
                (LinkState::File | LinkState::Folder, _) => continue,
                _ => {
                    unresolved += 1;
                    continue;
                }
            };
            if !targets.insert(target.clone()) {
                continue;
            }
            total_edges += 1;
            let (Some(source_id), Some(target_id)) =
                (visible.get(source), visible.get(target.as_str()))
            else {
                continue;
            };
            let edge = GraphEdge {
                source: source_id.clone(),
                target: target_id.clone(),
                relation: "link".into(),
                path: Some(join(&dir, source)),
                line: Some(link.line),
            };
            if data.edges.len() < EDGE_LIMIT && reserve(&edge, &mut budget) {
                data.edges.push(edge);
            }
        }
    }
    if !data.nodes.is_empty() {
        data.state = GraphState::Ready;
    }
    data.truncated |= total_edges > data.edges.len();
    data.total_nodes = Some(total_nodes);
    data.total_edges = Some(total_edges);
    data.unresolved_links = Some(unresolved);
    Ok(data)
}

pub(crate) fn graph_note(
    root: &ProjectRoot,
    dir: &str,
    path: &str,
) -> Result<GraphNote, WikiError> {
    let located = locate(&project_folder(root)?, &rel_dir(dir)?)?;
    let dir = located.dir();
    if located.missing > 0 {
        return Err(WikiError::Missing { dir });
    }
    let missing = || WikiError::NoteMissing {
        note: path.to_string(),
    };
    let relative = path.strip_prefix(&format!("{dir}/")).ok_or_else(missing)?;
    let opened = open_note(&located.deepest, &dir, &rel_note(relative)?)?;
    if opened.path != relative {
        return Err(missing());
    }
    let text = read_text(&dir, &opened)?;
    let (mut content, truncated) = plain(&text);
    if truncated {
        content.pop();
        content.push('…');
    }
    Ok(GraphNote {
        title: label(relative, &text),
        path: path.into(),
        content,
    })
}

fn label(path: &str, text: &str) -> String {
    title_of(text).unwrap_or_else(|| {
        let name = path.rsplit('/').next().unwrap_or(path);
        name.rsplit_once('.').map_or(name, |(stem, _)| stem).into()
    })
}

fn reserve(row: &impl Serialize, budget: &mut usize) -> bool {
    let Ok(encoded) = serde_json::to_vec(row) else {
        return false;
    };
    let Some(left) = budget.checked_sub(encoded.len() + 1) else {
        return false;
    };
    *budget = left;
    true
}

fn markdown_links(text: &str) -> impl Iterator<Item = Link> {
    let markdown = text.trim_start_matches('\u{feff}');
    let mut newlines = markdown
        .match_indices('\n')
        .map(|(offset, _)| offset)
        .peekable();
    let mut line = 1;
    Parser::new_ext(
        markdown,
        Options::ENABLE_WIKILINKS | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS,
    )
    .into_offset_iter()
    .filter_map(move |(event, range)| {
        let Event::Start(Tag::Link {
            link_type,
            dest_url,
            ..
        }) = event
        else {
            return None;
        };
        let wiki = matches!(link_type, LinkType::WikiLink { .. });
        let target = if wiki {
            dest_url.split('#').next()?.trim().to_string()
        } else {
            local_markdown_path(&dest_url)?
        };
        if target.is_empty() {
            return None;
        }
        while newlines.next_if(|offset| *offset < range.start).is_some() {
            line += 1;
        }
        Some(Link { line, target, wiki })
    })
}
