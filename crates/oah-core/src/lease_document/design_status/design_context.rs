use std::fmt::Write;
use std::path::Path;

use serde_json::Value;

use super::{DOCUMENT_LIMIT, Judgment, Task, digest, judge, optional, python_space, unknown};
use crate::Coded;
use crate::config::{DEFAULT_WIKI_DIR, Portable, SourceConfig, portable_problem};
use crate::design_records::{
    DesignError, DesignErrorKind, DesignReadError, DesignSource, RecordSource, ResolvedDesign,
    RevisionInfo, WorktreeReader, resolve_project,
};
use crate::paths::Env;

pub(super) fn read(env: &Env, root: &Path, state: &Path, task: &Task) -> Judgment {
    let b = &task.binding;
    match with_context(
        env,
        root,
        state,
        &b.project,
        &b.design,
        |resolved, _, edited, _, _| judge(task, resolved, edited),
    ) {
        Ok(result) | Err(result) => result,
    }
}

pub(super) fn with_context<T>(
    env: &Env,
    root: &Path,
    state: &Path,
    project_id: &str,
    design: &str,
    use_context: impl FnOnce(
        &ResolvedDesign<'_>,
        &WorktreeReader,
        Option<String>,
        &'static str,
        &str,
    ) -> T,
) -> Result<T, Judgment> {
    let Ok(wiki) = wiki_dir(root) else {
        return Err(unknown("the repository wiki settings cannot be verified"));
    };
    let reader = match WorktreeReader::new(root, Some(&wiki)) {
        Ok(reader) => reader,
        Err(error) => return Err(diagnostic(error.into())),
    };
    for _ in 0..3 {
        let project = match resolve_project(env, &reader, project_id) {
            Ok(project) => project,
            Err(error) => return Err(diagnostic(error)),
        };
        let resolved = match project.resolve_design(design) {
            Ok(resolved) => resolved,
            Err(error) => return Err(diagnostic(error)),
        };
        let page = verify_contents(&resolved, &reader, &wiki);
        let recovery = pending(state, project_id, design);
        match resolved.local_unchanged() {
            Err(error) => return Err(diagnostic(error.into())),
            Ok(false) => continue,
            Ok(true) => {}
        }
        return match page {
            Err(error) => Err(diagnostic(error)),
            Ok(_) if recovery => Err(unknown(
                "an interrupted design write is pending; run oah design recover",
            )),
            Ok((edited, present)) => Ok(use_context(&resolved, &reader, edited, present, &wiki)),
        };
    }
    Err(unknown(format!(
        "{project_id}/{design} changed repeatedly while oah read its records and page; retry the read",
    )))
}

fn diagnostic(error: DesignReadError) -> Judgment {
    let state = match error.code() {
        "OAH_DESIGN_NOT_FOUND" => "missing",
        "OAH_DESIGN_CORRUPT" | "OAH_DESIGN_PATH_INVALID" => "invalid",
        _ => "unknown",
    };
    (state, error.message())
}

fn pending(state: &Path, project: &str, design: &str) -> bool {
    let data = match optional(state, "wiki/design-journal.json", DOCUMENT_LIMIT) {
        Ok(None) => return false,
        Ok(Some(bytes)) => serde_json::from_slice::<Value>(&bytes),
        Err(()) => return true,
    };
    match data {
        Ok(Value::Null) => false,
        Ok(Value::Object(data)) => {
            data.get("kind").is_some_and(|v| v == "unreadable")
                || (data.get("project").is_some_and(|v| v == project)
                    && data
                        .get("design")
                        .is_none_or(|v| v.is_null() || v == design))
        }
        _ => true,
    }
}

fn wiki_dir(root: &Path) -> Result<String, ()> {
    let raw = optional(root, ".oah/config.toml", DOCUMENT_LIMIT)?.unwrap_or_default();
    let config = SourceConfig::parse(raw, None, None).map_err(|_| ())?;
    let mut dir = DEFAULT_WIKI_DIR;
    if let Some(wiki) = config.file().values().get("wiki") {
        for (key, value) in wiki.as_table().ok_or(())?.iter() {
            match key {
                "dir" => dir = value.as_str().ok_or(())?,
                "link_roots"
                    if value.as_array().is_some_and(|items| {
                        items
                            .iter()
                            .all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                    }) => {}
                "index_line_limit"
                | "stale_days"
                | "rollover_trigger_bytes"
                | "rollover_target_bytes"
                    if value.as_integer().is_some_and(|n| n > 0) => {}
                "new_broken_links" if matches!(value.as_str(), Some("warn" | "block")) => (),
                _ => return Err(()),
            }
        }
    }
    if dir.trim().is_empty() || portable_problem(dir, Portable::Path).is_some() {
        return Err(());
    }
    Ok(dir.trim_end_matches('/').into())
}

fn normal(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut result = text
        .trim_end_matches(['\n', '\r'])
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    result.push('\n');
    Some(result)
}

fn parts(
    source: DesignSource<'_>,
    info: &RevisionInfo,
    mut page: Option<&mut String>,
) -> Result<(), DesignReadError> {
    let names = std::iter::once("design").chain(
        info.parts
            .keys()
            .map(String::as_str)
            .filter(|name| *name != "design"),
    );
    for (pos, name) in names.enumerate() {
        let text = part_text(source, info, name)?;
        if let Some(out) = page.as_mut() {
            if pos != 0 {
                out.push('\n');
            }
            write!(out, "<!-- OAH:DESIGN_PART {name} -->\n\n{text}").unwrap();
        }
    }
    Ok(())
}

pub(super) fn part_text(
    source: DesignSource<'_>,
    info: &RevisionInfo,
    name: &str,
) -> Result<String, DesignReadError> {
    let path = format!(
        ".oah/designs/{}/{}/revisions/r{}/{name}.md",
        info.project, info.design, info.revision
    );
    let corrupt = |problem: &str| DesignError {
        kind: DesignErrorKind::Corrupt,
        path: path.clone(),
        problem: problem.into(),
    };
    let bytes = match source {
        DesignSource::Authority(reader) => reader.read(&path)?,
        DesignSource::Worktree(reader) => reader.read(&path)?,
    }
    .ok_or_else(|| corrupt("is missing, but its revision names it"))?;
    normal(&bytes)
        .filter(|text| digest(text.as_bytes()) == info.parts[name])
        .ok_or_else(|| corrupt("does not match the digest its revision recorded").into())
}

fn verify_contents(
    resolved: &ResolvedDesign<'_>,
    reader: &WorktreeReader,
    wiki: &str,
) -> Result<(Option<String>, &'static str), DesignReadError> {
    let record = &resolved.record;
    let current = record.current();
    parts(resolved.source, current, None)?;
    if let Some(accepted) = record.accepted()
        && accepted.revision != current.revision
    {
        parts(
            resolved.source,
            record
                .revision(&accepted.revision)
                .expect("verified acceptance"),
            None,
        )?;
    }
    let project = &current.project;
    let design = &current.design;
    let path = format!("{wiki}/designs/{project}/{project}--{design}.md");
    let Some(bytes) = reader.read_page(&path)? else {
        return Ok((None, "missing"));
    };
    let (Some(page), Some(local)) = (normal(&bytes), resolved.local_record()) else {
        return Ok((Some(path), "edited"));
    };
    let mut markers = page
        .lines()
        .filter_map(|line| line.strip_prefix("<!-- OAH:DESIGN revision="));
    let Some(info) = markers
        .next()
        .and_then(|line| line.split_once(' '))
        .and_then(|(revision, _)| revision.parse::<u32>().ok())
        .and_then(|revision| local.revision(&revision.into()))
    else {
        return Ok((Some(path), "edited"));
    };
    let marker = format!(
        "<!-- OAH:DESIGN revision={} digest={} format=1 -->\n",
        info.revision, info.digest
    );
    let Some((head, body)) = page.split_once(&marker) else {
        return Ok((Some(path), "edited"));
    };
    let current_title = head == page_header(info, &local.project.title);
    if markers.next().is_some()
        || !(current_title
            || local
                .project
                .former_titles
                .iter()
                .any(|title| head == page_header(info, title)))
    {
        return Ok((Some(path), "edited"));
    }
    let mut expected = String::new();
    parts(DesignSource::Worktree(reader), info, Some(&mut expected))?;
    if body != expected {
        return Ok((Some(path), "edited"));
    }
    Ok((
        None,
        if current_title && info.revision == local.current().revision {
            "clean"
        } else {
            "stale"
        },
    ))
}

fn clean(text: &str, fallback: &str) -> String {
    let text = text.replace(['[', ']', '|'], "");
    let cleaned = text
        .split(python_space)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        fallback.into()
    } else {
        cleaned
    }
}

fn page_header(info: &RevisionInfo, project_title: &str) -> String {
    let project = &info.project;
    let design = &info.design;
    let title = clean(&info.title, design);
    let alias = clean(project_title, project);
    let reason = clean(&info.reason, "saved");
    let date: String = info.at.chars().take(10).collect();
    let revision = &info.revision;
    let quoted = Value::String(format!("{title} (design {project}/{design})"));
    format!(
        "---\ntitle: {quoted}\ndate: {date}\nsources: [\".oah/designs/{project}/{design}/revisions/r{revision}/revision.json\"]\ntags: [design]\noah: design-page\n---\n# {title}\n\nDesign `{project}/{design}` of [[designs/{project}|{alias}]], revision {revision}, saved {date}: {reason}\noah writes this page from the design record. Edit the text below the markers, then ask the AI to save it as a new revision. The project page shows whether it is accepted.\n\n"
    )
}
