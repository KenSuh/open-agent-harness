use std::path::Path;

use num_bigint::BigUint;
use serde_json::Value;

use super::{DOCUMENT_LIMIT, Judgment, Task, judge, optional, unknown};
use crate::Coded;
use crate::config::{DEFAULT_WIKI_DIR, Portable, SourceConfig, portable_problem};
use crate::design_records::pages::{normal, part_order, render_design_header, render_design_parts};
use crate::design_records::{
    DesignReadError, DesignRecord, DesignSource, MAX_DIGITS, RecordSource, ResolvedDesign,
    ResolvedProject, RevisionInfo, WorktreeReader, checked_part, resolve_project,
};
use crate::paths::Env;
use crate::wiki::notes::{Field, parse_frontmatter};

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
    with_observed_context(
        env,
        root,
        state,
        project_id,
        design,
        |resolved, reader, page, recovery, wiki| {
            if recovery {
                return Err(unknown(
                    "an interrupted design write is pending; run oah design recover",
                ));
            }
            let edited = matches!(page.state, "edited" | "foreign");
            Ok(use_context(
                resolved,
                reader,
                edited.then_some(page.path),
                if edited { "edited" } else { page.state },
                wiki,
            ))
        },
    )?
}

pub(super) fn with_observed_context<T>(
    env: &Env,
    root: &Path,
    state: &Path,
    project_id: &str,
    design: &str,
    use_context: impl FnOnce(&ResolvedDesign<'_>, &WorktreeReader, Page, bool, &str) -> T,
) -> Result<T, Judgment> {
    read_consistently(
        env,
        root,
        (project_id, None),
        design,
        |resolved, reader, wiki| {
            for name in part_order(resolved.record.current()) {
                part_text(resolved.source, resolved.record.current(), name)?;
            }
            if let Some(accepted) = resolved.record.accepted()
                && accepted.revision != resolved.record.current().revision
            {
                let info = resolved
                    .record
                    .revision(&accepted.revision)
                    .expect("verified acceptance");
                for name in part_order(info) {
                    part_text(resolved.source, info, name)?;
                }
            }
            let page = verify_page(resolved, reader, wiki)?;
            Ok((page, pending(state, project_id, design)))
        },
        |resolved, reader, wiki, (page, recovery)| {
            use_context(resolved, reader, page, recovery, wiki)
        },
    )
    .map_err(diagnostic)
}

pub(super) fn read_consistently<T, U>(
    env: &Env,
    root: &Path,
    project: (&str, Option<&ResolvedProject<'_>>),
    design: &str,
    read: impl Fn(&ResolvedDesign<'_>, &WorktreeReader, &str) -> Result<T, DesignReadError>,
    finish: impl FnOnce(&ResolvedDesign<'_>, &WorktreeReader, &str, T) -> U,
) -> Result<U, DesignReadError> {
    let wiki = wiki_dir(root).map_err(|()| {
        DesignReadError::unknown("the repository wiki settings cannot be verified".into())
    })?;
    let reader = WorktreeReader::new(root, Some(&wiki))?;
    read_resolved(
        env,
        &reader,
        project,
        design,
        |resolved| read(resolved, &reader, &wiki),
        |resolved, contents| finish(resolved, &reader, &wiki, contents),
    )
}

pub(super) fn read_resolved<T, U>(
    env: &Env,
    reader: &WorktreeReader,
    project: (&str, Option<&ResolvedProject<'_>>),
    design: &str,
    read: impl Fn(&ResolvedDesign<'_>) -> Result<T, DesignReadError>,
    finish: impl FnOnce(&ResolvedDesign<'_>, T) -> U,
) -> Result<U, DesignReadError> {
    let (project_id, mut registration) = project;
    for _ in 0..3 {
        let fresh;
        let project = match registration.take() {
            Some(project) => project,
            None => {
                fresh = resolve_project(env, reader, project_id)?;
                &fresh
            }
        };
        let resolved = project.resolve_design(design)?;
        let contents = read(&resolved);
        if resolved.local_unchanged()? {
            return contents.map(|contents| finish(&resolved, contents));
        }
    }
    Err(DesignReadError::unknown(format!(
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

pub(super) fn wiki_dir(root: &Path) -> Result<String, ()> {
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

pub(super) fn part_text(
    source: DesignSource<'_>,
    info: &RevisionInfo,
    name: &str,
) -> Result<String, DesignReadError> {
    let path = format!(
        ".oah/designs/{}/{}/revisions/r{}/{name}.md",
        info.project, info.design, info.revision
    );
    let bytes = match source {
        DesignSource::Authority(reader) => reader.read(&path)?,
        DesignSource::Worktree(reader) => reader.read(&path)?,
    };
    Ok(checked_part(&path, bytes, &info.parts[name])?)
}

pub(super) struct Page {
    pub path: String,
    pub state: &'static str,
    pub revision: Option<BigUint>,
}

pub(super) fn verify_page(
    resolved: &ResolvedDesign<'_>,
    reader: &WorktreeReader,
    wiki: &str,
) -> Result<Page, DesignReadError> {
    let current = resolved.record.current();
    let (project, design) = (&current.project, &current.design);
    let path = format!("{wiki}/designs/{project}/{project}--{design}.md");
    let bytes = reader.read_page(&path)?;
    classify_page(
        path,
        bytes.as_deref(),
        resolved.local_record(),
        |info, name| part_text(DesignSource::Worktree(reader), info, name),
    )
}

pub(super) fn classify_page<E>(
    path: String,
    bytes: Option<&[u8]>,
    local: Option<&DesignRecord<'_>>,
    mut text_for: impl FnMut(&RevisionInfo, &str) -> Result<String, E>,
) -> Result<Page, E> {
    let mut page = Page {
        path,
        state: "missing",
        revision: None,
    };
    let Some(bytes) = bytes else {
        return Ok(page);
    };
    page.state = "foreign";
    let Some(text) = normal(bytes) else {
        return Ok(page);
    };
    if !parse_frontmatter(&text).is_some_and(|meta| {
        matches!(meta.get("oah"),
        Some(Field::Scalar(value)) if value == "design-page")
    }) {
        return Ok(page);
    }
    page.state = "edited";
    let mut markers = text.split('\n').filter_map(|line| {
        let (revision, rest) = line
            .strip_prefix("<!-- OAH:DESIGN revision=")?
            .split_once(" digest=")?;
        let digest = rest.strip_suffix(" format=1 -->")?;
        if !crate::design_records::valid_digest(digest)
            || revision.is_empty()
            || revision.len() > MAX_DIGITS
            || !revision.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        Some((revision.parse::<BigUint>().ok()?, digest))
    });
    let Some((revision, digest)) = markers.next() else {
        return Ok(page);
    };
    if markers.next().is_some() {
        return Ok(page);
    }
    let info = local.and_then(|record| record.revision(&revision));
    page.revision = Some(revision);
    let (Some(local), Some(info)) = (local, info.filter(|info| info.digest == digest)) else {
        return Ok(page);
    };
    let project = local.project;
    for (position, title) in std::iter::once(&project.title)
        .chain(project.former_titles.iter().rev())
        .enumerate()
    {
        let mut expected = render_design_header(project, title, info);
        if text.starts_with(&expected) {
            render_design_parts(&mut expected, info, |name| text_for(info, name))?;
            if expected == text {
                page.state = if position == 0 && info.revision == local.current().revision {
                    "clean"
                } else {
                    "stale"
                };
            }
            break;
        }
    }
    Ok(page)
}
