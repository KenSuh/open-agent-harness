use std::collections::BTreeMap;
use std::ops::Range;

use super::{DesignProjectEdit, DesignProjectPlan, DesignProjectPlanError, PlanResult, refused};
use crate::design_records::{
    HistoryBudget, MAX_RECORD_BYTES, ProjectRecord, RecordSource, check_id, load_design,
    load_project, pages, pointer_path, project_record_path, read_texts,
};
use crate::intent::{python_repr, python_space};
use crate::lease_document::DesignDiagnostic;
use crate::wiki::markdown::{FenceTracker, strip_eol};

const INDEX_BEGIN: &str = "<!-- OAH:DESIGN_INDEX:BEGIN -->";
const INDEX_END: &str = "<!-- OAH:DESIGN_INDEX:END -->";

struct Head {
    title: String,
    row: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Strict,
    Recovery,
    Reconcile,
}

pub(super) fn plan<S: RecordSource>(
    plan: &mut DesignProjectPlan,
    source: &S,
    project: &ProjectRecord,
    current_page: Option<&[u8]>,
    index: (String, &[u8]),
    limit: usize,
    mode: Mode,
) -> PlanResult<usize>
where
    DesignProjectPlanError: From<S::Error>,
{
    let mut unchanged = 0;
    let block = match project_block(&plan.page, current_page) {
        Ok(block) => Some(block),
        Err(error) if mode == Mode::Strict => return Err(error),
        Err(error) => {
            plan.diagnostics.push(DesignDiagnostic::warning(
                error.code,
                error.message,
                Some(plan.page.clone()),
            ));
            None
        }
    };
    let names = heads(source, project)?;
    if let Some((old_rows, tail, eol)) = block {
        let mut preserved = BTreeMap::new();
        let prefix = format!("- [[{}--", project.id);
        for row in old_rows.split_inclusive('\n').map(strip_eol) {
            if let Some(suffix) = row.strip_prefix(&prefix) {
                preserved.entry(target(suffix)).or_insert(row);
            }
        }
        let mut rows = Vec::new();
        for (design, head) in &names {
            match head {
                Some(head) => rows.push(head.row.clone()),
                None => {
                    keep_warning(&mut plan.diagnostics, &project.id, design, "list");
                    if let Some(row) = preserved.get(design.as_str()) {
                        rows.push((*row).into());
                    }
                }
            }
        }
        unchanged += usize::from(!edit(
            &mut plan.edits,
            plan.page.clone(),
            current_page,
            pages::render_project_page(project, &rows, tail, eol),
        ));
    }
    Ok(unchanged + plan_index(plan, source, Some((project, &names)), index, limit, mode)?)
}

pub(super) fn plan_empty_index<S: RecordSource>(
    plan: &mut DesignProjectPlan,
    source: &S,
    index: (String, &[u8]),
    limit: usize,
) -> PlanResult<()>
where
    DesignProjectPlanError: From<S::Error>,
{
    plan_index(plan, source, None, index, limit, Mode::Reconcile)?;
    Ok(())
}

fn plan_index<S: RecordSource>(
    plan: &mut DesignProjectPlan,
    source: &S,
    current: Option<(&ProjectRecord, &Heads)>,
    (index_path, index): (String, &[u8]),
    limit: usize,
    mode: Mode,
) -> PlanResult<usize>
where
    DesignProjectPlanError: From<S::Error>,
{
    match build_index(index, limit, source, current, &mut plan.diagnostics, mode) {
        Ok(Some(after)) => Ok(usize::from(!edit(
            &mut plan.edits,
            index_path,
            Some(index),
            after,
        ))),
        Ok(None) => Ok(0),
        Err(error)
            if mode != Mode::Strict
                && matches!(error.code, "OAH_WIKI_INDEX_INVALID" | "OAH_CONFIG_INVALID") =>
        {
            plan.diagnostics.push(DesignDiagnostic::warning(
                error.code,
                error.message,
                Some(index_path),
            ));
            Ok(0)
        }
        Err(error) => Err(error),
    }
}

fn project_block<'a>(
    path: &str,
    bytes: Option<&'a [u8]>,
) -> PlanResult<(&'a str, &'a [u8], &'static str)> {
    let Some(data) = bytes else {
        return Ok(("", b"", "\n"));
    };
    if data.len() > MAX_RECORD_BYTES {
        return Err(DesignProjectPlanError::new(
            "OAH_DESIGN_PATH_INVALID",
            format!(
                "{path} is {} bytes, over the {MAX_RECORD_BYTES}-byte limit",
                data.len()
            ),
            69,
        ));
    }
    let (state, rows, tail, eol) = pages::project_page_block(data);
    match state {
        "marked" => Ok((rows, tail, eol)),
        "foreign" => Err(refused(
            "OAH_DESIGN_PAGE_FOREIGN",
            format!(
                "{path} has no `oah: design-project` mark, so oah leaves it alone; move it away, then retry"
            ),
        )),
        _ => Err(refused(
            "OAH_WIKI_INDEX_INVALID",
            format!(
                "{path} needs exactly one {} line followed by one {} line; fix the markers by hand, then retry",
                pages::LIST_BEGIN,
                pages::LIST_END
            ),
        )),
    }
}

pub(super) fn edit(
    edits: &mut Vec<DesignProjectEdit>,
    path: String,
    before: Option<&[u8]>,
    after: Vec<u8>,
) -> bool {
    if before == Some(&after) {
        return false;
    }
    edits.push(DesignProjectEdit {
        path,
        before: before.map(<[u8]>::to_vec),
        after,
    });
    true
}

pub(super) fn project_names<S: RecordSource>(source: &S, mode: Mode) -> PlanResult<Vec<String>>
where
    DesignProjectPlanError: From<S::Error>,
{
    let mut projects = Vec::new();
    for name in source.list_dir(".oah/designs")? {
        if check_id(&name, "project").is_err() {
            continue;
        }
        match source.read(&project_record_path(&name)) {
            Ok(None) => continue,
            Err(_) if mode == Mode::Reconcile => {
                source.list_dir(&format!(".oah/designs/{name}"))?;
            }
            _ => (),
        }
        projects.push(name);
    }
    Ok(projects)
}

pub(super) fn design_names<S: RecordSource>(source: &S, project: &str) -> PlanResult<Vec<String>>
where
    DesignProjectPlanError: From<S::Error>,
{
    let mut names = source.list_dir(&format!(".oah/designs/{project}"))?;
    names.retain(|name| {
        check_id(name, "design").is_ok()
            && !matches!(source.read(&pointer_path(project, name)), Ok(None))
    });
    Ok(names)
}

type Heads = BTreeMap<String, Option<Head>>;

fn heads<S: RecordSource>(source: &S, project: &ProjectRecord) -> PlanResult<Heads>
where
    DesignProjectPlanError: From<S::Error>,
{
    let names = design_names(source, &project.id)?;
    Ok(names
        .into_iter()
        .map(|name| {
            let head = (|| {
                let record = load_design(source, project, &name).ok()?;
                let mut budget = HistoryBudget::new();
                if let Some(accepted) = record
                    .accepted()
                    .and_then(|item| record.revision(&item.revision))
                    .filter(|item| item.revision != record.current().revision)
                {
                    read_texts(source, accepted, &mut budget).ok()?;
                }
                read_texts(source, record.current(), &mut budget).ok()?;
                Some(Head {
                    title: record.current().title.clone(),
                    row: pages::list_line(&record),
                })
            })();
            (name, head)
        })
        .collect())
}

fn keep_warning(
    diagnostics: &mut Vec<DesignDiagnostic>,
    project: &str,
    design: &str,
    section: &str,
) {
    diagnostics.push(DesignDiagnostic::warning(
        "OAH_DESIGN_CORRUPT",
        format!("{project}/{design} does not verify; its {section} line is kept as it was"),
        None,
    ));
}

fn target(link: &str) -> &str {
    link.split(['|', ']']).next().unwrap_or_default()
}

fn link_line(prefix: &str, target: &str, title: &str, limit: usize) -> PlanResult<String> {
    let bare = format!("{prefix}[[{target}]]");
    if bare.len() > limit {
        return Err(refused(
            "OAH_CONFIG_INVALID",
            format!(
                "[wiki] index_line_limit={limit} cannot hold the index line {}. Set index_line_limit to at least {} in .oah/config.toml and retry.",
                python_repr(&bare),
                bare.len()
            ),
        ));
    }
    let room = (limit - bare.len()).saturating_sub(1);
    let alias = pages::clean(title, "");
    if room == 0 || alias.is_empty() {
        return Ok(bare);
    }
    if alias.chars().count() <= room {
        return Ok(format!("{prefix}[[{target}|{alias}]]"));
    }
    if room == 1 {
        return Ok(bare);
    }
    let limit = alias
        .char_indices()
        .nth(room - 1)
        .expect("alias is longer than room")
        .0;
    Ok(format!(
        "{prefix}[[{target}|{}…]]",
        alias[..limit].trim_end_matches(python_space)
    ))
}

fn build_index<S: RecordSource>(
    bytes: &[u8],
    limit: usize,
    source: &S,
    current: Option<(&ProjectRecord, &Heads)>,
    diagnostics: &mut Vec<DesignDiagnostic>,
    mode: Mode,
) -> PlanResult<Option<Vec<u8>>>
where
    DesignProjectPlanError: From<S::Error>,
{
    let (text, span) = read_index(bytes)?;
    let eol = if text
        .split_inclusive('\n')
        .next()
        .is_some_and(|line| line.ends_with("\r\n"))
    {
        "\r\n"
    } else {
        "\n"
    };
    let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut group = None;
    if let Some((begin, end)) = &span {
        for row in text[begin.end..end.start]
            .split_inclusive('\n')
            .map(strip_eol)
        {
            if let Some(link) = row.strip_prefix("- [[designs/") {
                let name = target(link);
                groups.entry(name).or_default().push(row);
                group = Some(name);
            } else if let Some(name) = group.filter(|_| row.starts_with("  - ")) {
                groups.entry(name).or_default().push(row);
            } else {
                group = None;
            }
        }
    }

    let mut projects = project_names(source, mode)?;
    if let Some((project, _)) = current
        && let Err(index) = projects.binary_search(&project.id)
    {
        projects.insert(index, project.id.clone());
    }
    if projects.is_empty() && span.is_none() {
        return Ok(None);
    }
    let mut rendered = format!("{INDEX_BEGIN}{eol}Designs:{eol}");
    for name in projects {
        let old = groups
            .get(name.as_str())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut line = |line: &str| {
            rendered.push_str(line);
            rendered.push_str(eol);
        };
        if let Some((project, current_heads)) = current.filter(|(project, _)| name == project.id) {
            index_rows(&mut line, limit, project, current_heads, old, diagnostics)?;
        } else if let Ok(other) = load_project(source, &name) {
            let designs = heads(source, &other)?;
            index_rows(&mut line, limit, &other, &designs, old, diagnostics)?;
        } else {
            for row in old {
                line(row);
            }
        }
    }
    rendered.push_str(INDEX_END);
    match span {
        Some((begin, end)) => {
            if text[end.clone()].ends_with('\n') {
                rendered.push_str(eol);
            }
            Ok(Some(
                [&text[..begin.start], &rendered, &text[end.end..]]
                    .concat()
                    .into_bytes(),
            ))
        }
        None => {
            let mut output = text.to_owned();
            if !output.is_empty() && !output.ends_with('\n') {
                output.push_str(eol);
            }
            if !output
                .trim_matches(|ch: char| ch.is_ascii_whitespace() || ch == '\x0b')
                .is_empty()
                && !output
                    .strip_suffix(eol)
                    .is_some_and(|prefix| prefix.ends_with(eol))
            {
                output.push_str(eol);
            }
            output.push_str(&rendered);
            output.push_str(eol);
            Ok(Some(output.into_bytes()))
        }
    }
}

type IndexSpan = (Range<usize>, Range<usize>);

pub(super) fn read_index(bytes: &[u8]) -> PlanResult<(&str, Option<IndexSpan>)> {
    let invalid = |message| refused("OAH_WIKI_INDEX_INVALID", message);
    let text = std::str::from_utf8(bytes).map_err(|error| {
        invalid(format!(
            "index.md is not valid UTF-8 ({}); fix its encoding and retry",
            crate::error::python_utf8_error(bytes, error)
        ))
    })?;
    let mut begins = Vec::new();
    let mut ends = Vec::new();
    let mut fences = FenceTracker::default();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let span = offset..offset + line.len();
        offset = span.end;
        if !fences.feed(line) {
            match strip_eol(line).trim_end_matches(python_space) {
                INDEX_BEGIN => begins.push(span),
                INDEX_END => ends.push(span),
                _ => (),
            }
        }
    }
    let span = match (begins.as_slice(), ends.as_slice()) {
        ([], []) if fences.is_open() => return Err(invalid("index.md ends inside a code fence; close it before oah appends the design block. Nothing was written.".into())),
        ([], []) => None,
        ([begin], [end]) if begin.start < end.start => Some((begin.clone(), end.clone())),
        _ => return Err(invalid(format!("index.md needs exactly one {INDEX_BEGIN} line followed by one {INDEX_END} line, or neither; it has {} and {}. Nothing was written. Fix the markers by hand, then retry", begins.len(), ends.len()))),
    };
    Ok((text, span))
}

fn index_rows(
    mut line: impl FnMut(&str),
    limit: usize,
    project: &ProjectRecord,
    designs: &BTreeMap<String, Option<Head>>,
    old: &[&str],
    diagnostics: &mut Vec<DesignDiagnostic>,
) -> PlanResult<()> {
    let id = &project.id;
    line(&link_line(
        "- ",
        &format!("designs/{id}"),
        &project.title,
        limit,
    )?);
    for (design, head) in designs {
        let stem = format!("{id}--{design}");
        if let Some(head) = head {
            line(&link_line("  - ", &stem, &head.title, limit)?);
        } else {
            keep_warning(diagnostics, id, design, "index");
            let prefix = format!("  - [[{stem}");
            for row in old.iter().filter(|row| {
                row.strip_prefix(&prefix)
                    .is_some_and(|end| end.starts_with('|') || end.starts_with("]]"))
            }) {
                line(row);
            }
        }
    }
    Ok(())
}
