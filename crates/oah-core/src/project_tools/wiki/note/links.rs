use crate::project_tools::wiki::copy::{Link, local_markdown_path};
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};

pub(super) fn markdown_links(text: &str) -> impl Iterator<Item = Link> {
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
        let Event::Start(
            Tag::Link {
                link_type,
                dest_url,
                ..
            }
            | Tag::Image {
                link_type,
                dest_url,
                ..
            },
        ) = event
        else {
            return None;
        };
        let (target, wiki) = match link_type {
            LinkType::Email | LinkType::Autolink => return None,
            LinkType::WikiLink { .. } => (dest_url.split('#').next()?.trim().to_string(), true),
            LinkType::Inline
            | LinkType::Reference
            | LinkType::ReferenceUnknown
            | LinkType::Collapsed
            | LinkType::CollapsedUnknown
            | LinkType::Shortcut
            | LinkType::ShortcutUnknown => (local_markdown_path(&dest_url)?, false),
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
