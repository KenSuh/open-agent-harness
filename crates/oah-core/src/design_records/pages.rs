use std::fmt::Write as _;

use super::{DesignRecord, ProjectRecord, RevisionInfo};
use crate::intent::python_space;
use crate::wiki::{
    markdown::{FenceTracker, strip_eol},
    notes::{Field, parse_frontmatter},
};

pub(crate) const LIST_BEGIN: &str = "<!-- OAH:DESIGN_LIST:BEGIN -->";
pub(crate) const LIST_END: &str = "<!-- OAH:DESIGN_LIST:END -->";

pub(crate) fn normal(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut result = text
        .trim_end_matches(['\n', '\r'])
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    result.push('\n');
    Some(result)
}

pub(crate) fn part_order(info: &RevisionInfo) -> impl Iterator<Item = &str> {
    std::iter::once("design").chain(
        info.parts
            .keys()
            .map(String::as_str)
            .filter(|name| *name != "design"),
    )
}

pub(crate) fn clean(text: &str, fallback: &str) -> String {
    let text = text.replace(['[', ']', '|'], "");
    let cleaned = text
        .split(python_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    if cleaned.is_empty() {
        fallback.into()
    } else {
        cleaned.join(" ")
    }
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("a string can always be serialized")
}

pub(crate) fn render_design_page<E>(
    project: &ProjectRecord,
    info: &RevisionInfo,
    text: impl FnMut(&str) -> Result<String, E>,
) -> Result<String, E> {
    let mut page = render_design_header(project, &project.title, info);
    render_design_parts(&mut page, info, text)?;
    Ok(page)
}

pub(crate) fn render_design_header(
    project: &ProjectRecord,
    project_title: &str,
    info: &RevisionInfo,
) -> String {
    let project_id = &project.id;
    let design = &info.design;
    let revision = &info.revision;
    let title = clean(&info.title, design);
    let alias = clean(project_title, project_id);
    let reason = clean(&info.reason, "saved");
    let date = &info.at[..10];
    let heading = quoted(&format!("{title} (design {project_id}/{design})"));
    let manifest = quoted(&format!(
        ".oah/designs/{project_id}/{design}/revisions/r{revision}/revision.json"
    ));
    let digest = &info.digest;
    format!(
        "---\ntitle: {heading}\ndate: {date}\nsources: [{manifest}]\ntags: [design]\n\
         oah: design-page\n---\n# {title}\n\n\
         Design `{project_id}/{design}` of [[designs/{project_id}|{alias}]], revision {revision}, saved {date}: {reason}\n\
         oah writes this page from the design record. Edit the text below the markers, then ask the AI to \
         save it as a new revision. The project page shows whether it is accepted.\n\n\
         <!-- OAH:DESIGN revision={revision} digest={digest} format=1 -->\n",
    )
}

pub(crate) fn render_design_parts<E>(
    page: &mut String,
    info: &RevisionInfo,
    mut text: impl FnMut(&str) -> Result<String, E>,
) -> Result<(), E> {
    for (position, name) in part_order(info).enumerate() {
        if position > 0 {
            page.push('\n');
        }
        write!(page, "<!-- OAH:DESIGN_PART {name} -->\n\n{}", text(name)?).unwrap();
    }
    Ok(())
}

pub(crate) fn read_project_page(data: &[u8]) -> (&'static str, &[u8], &'static str) {
    let (state, _, tail, eol) = project_page_block(data);
    (state, tail, eol)
}

pub(crate) fn project_page_block(data: &[u8]) -> (&'static str, &str, &[u8], &'static str) {
    let Some(metadata) = normal(data) else {
        return ("foreign", "", b"", "\n");
    };
    let marked = parse_frontmatter(&metadata).is_some_and(
        |meta| matches!(meta.get("oah"), Some(Field::Scalar(value)) if value == "design-project"),
    );
    if !marked {
        return ("foreign", "", b"", "\n");
    }
    let text = std::str::from_utf8(data).expect("UTF-8 checked above");
    let eol = if text
        .split_inclusive('\n')
        .next()
        .is_some_and(|line| line.ends_with("\r\n"))
    {
        "\r\n"
    } else {
        "\n"
    };
    let mut fences = FenceTracker::default();
    let mut begin = None;
    let mut block = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        offset += line.len();
        if fences.feed(line) {
            continue;
        }
        match strip_eol(line).trim_end_matches(python_space) {
            LIST_BEGIN if begin.is_none() => begin = Some(offset),
            LIST_END if begin.is_some() && block.is_none() => {
                block = begin.map(|start| (&text[start..offset - line.len()], &data[offset..]));
            }
            LIST_BEGIN | LIST_END => return ("unreadable", "", b"", eol),
            _ => {}
        }
    }
    block.map_or(("unreadable", "", b"", eol), |(rows, tail)| {
        ("marked", rows, tail, eol)
    })
}

pub(crate) fn list_line(record: &DesignRecord<'_>) -> String {
    let project = &record.project.id;
    let current = record.current();
    let design = &current.design;
    let alias = clean(&current.title, design);
    let status = match (record.status(), record.accepted()) {
        ("accepted", _) => "accepted".into(),
        (_, Some(accepted)) => format!("draft; accepted revision {}", accepted.revision),
        _ => "draft; nothing accepted yet".into(),
    };
    format!(
        "- [[{project}--{design}|{alias}]]: revision {}, {status} ({})",
        current.revision,
        &current.at[..10]
    )
}

pub(crate) fn render_project_page(
    project: &ProjectRecord,
    rows: &[String],
    tail: &[u8],
    eol: &str,
) -> Vec<u8> {
    let id = &project.id;
    let title = clean(&project.title, id);
    let heading = quoted(&format!("{title} (project {id})"));
    let record = quoted(&format!(".oah/designs/{id}/project.json"));
    let date = &project.created_at[..10];
    let branch = project
        .authority
        .strip_prefix("refs/heads/")
        .unwrap_or(&project.authority);
    let header = format!(
        "---\ntitle: {heading}\ndate: {date}\nsources: [{record}]\ntags: [design-project]\n\
         oah: design-project\n---\n# {title}\n\n\
         Designs of project `{id}`, changed on branch `{branch}`. oah writes this page down to the end marker; \
         add your own notes below it.\n\n{LIST_BEGIN}",
    );
    let mut output = Vec::new();
    for line in header
        .split('\n')
        .chain(rows.iter().map(String::as_str))
        .chain([LIST_END])
    {
        output.extend_from_slice(line.as_bytes());
        output.extend_from_slice(eol.as_bytes());
    }
    output.extend_from_slice(tail);
    output
}
