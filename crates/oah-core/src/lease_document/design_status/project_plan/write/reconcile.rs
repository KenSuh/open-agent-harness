use std::collections::HashSet;
use std::fmt::Write;

use super::super::{DesignProjectPlan, noop};
use super::{
    DesignDiagnostic, DesignProjectAction, PlanResult, ProjectWrite, Wiki, WorktreeReader,
    check_layout_paths, projection, projection_session, read_file, validate_wiki_dir, wiki_path,
};
use crate::Coded;
use crate::design_records::{check_id, load_design, load_project};
use crate::paths::{Env, Project};

pub fn reconcile_design(
    env: &Env,
    repository: &Project,
    project: Option<&str>,
    design: Option<&str>,
) -> PlanResult<(String, bool)> {
    let wiki = Wiki::open(env)?;
    if let Some(project) = project {
        check_id(project, "project")?;
    }
    if let Some(design) = design {
        check_id(design, "design")?;
    }
    let root = &repository.root;
    let wiki_dir = wiki.relative_dir();
    validate_wiki_dir(wiki_dir)?;
    check_layout_paths(root, wiki.directory(), wiki_dir)?;
    let session = projection_session(&wiki)?;
    let reader = WorktreeReader::new(root, Some(wiki_dir))?;
    let write = ProjectWrite {
        env,
        root,
        wiki_dir,
        reader: &reader,
        session: &session,
    };
    let projects = match project {
        Some(project) => vec![project.to_owned()],
        None => projection::project_names(&reader, projection::Mode::Reconcile)?,
    };
    let index_path = wiki_path(wiki_dir, "index.md");
    let index_bytes = || {
        let path = root.join(&index_path);
        read_file(&path)?.ok_or_else(|| {
            super::environment(
                "OAH_WIKI_MISSING",
                format!("{} disappeared", path.display()),
            )
        })
    };
    let mut written = Vec::new();
    let mut diagnostics = Vec::new();
    let mut unchanged = 0;
    let mut plan = noop(DesignProjectAction::Unchanged, String::new(), String::new());
    let mut apply = |plan: &mut DesignProjectPlan| -> PlanResult<()> {
        for edit in plan.edits.drain(..) {
            if write.apply_projection_edit(&edit, &mut plan.diagnostics)? {
                written.push(edit.path);
            }
        }
        diagnostics.append(&mut plan.diagnostics);
        Ok(())
    };
    if projects.is_empty() {
        projection::plan_empty_index(
            &mut plan,
            &reader,
            (index_path.clone(), &index_bytes()?),
            wiki.index_line_limit(),
        )?;
        apply(&mut plan)?;
    }
    for name in projects {
        let project = match load_project(&reader, &name) {
            Ok(project) => project,
            Err(error) => {
                plan.diagnostics.push(DesignDiagnostic::warning(
                    error.code(),
                    error.message(),
                    None,
                ));
                apply(&mut plan)?;
                continue;
            }
        };
        let designs = match design {
            Some(design) => {
                load_design(&reader, &project, design)?;
                vec![design.to_owned()]
            }
            None => projection::design_names(&reader, &name)?,
        };
        for design in designs {
            let edits = plan.edits.len();
            match write.design_page(&project, &design, None, &mut plan.edits) {
                Ok(Some(item)) => plan.diagnostics.push(item),
                Ok(None) => unchanged += usize::from(edits == plan.edits.len()),
                Err(error) => plan.diagnostics.push(DesignDiagnostic::warning(
                    error.code(),
                    error.message(),
                    None,
                )),
            }
        }
        plan.page = wiki_path(wiki_dir, &format!("designs/{name}.md"));
        reader.write_path(&plan.page, true)?;
        let page = reader.read_page(&plan.page)?;
        unchanged += projection::plan(
            &mut plan,
            &reader,
            &project,
            page.as_deref(),
            (index_path.clone(), &index_bytes()?),
            wiki.index_line_limit(),
            projection::Mode::Reconcile,
        )?;
        apply(&mut plan)?;
    }

    let mut paths = HashSet::new();
    written.retain(|path| paths.insert(path.clone()));
    let mut seen = HashSet::new();
    let diagnostics = diagnostics
        .iter()
        .filter(|item| seen.insert((item.code, &item.message, &item.path, item.level)))
        .collect::<Vec<_>>();
    let skipped = diagnostics
        .iter()
        .filter(|item| {
            matches!(
                item.code,
                "OAH_DESIGN_UNREGISTERED_EDIT"
                    | "OAH_DESIGN_PAGE_FOREIGN"
                    | "OAH_DESIGN_CORRUPT"
                    | "OAH_DESIGN_LIST_STALE"
            )
        })
        .count();
    let mut output = format!(
        "OAH_DESIGN_RECONCILED written={} unchanged={unchanged} skipped={skipped}\n",
        written.len(),
    );
    for path in written {
        writeln!(output, "  wrote {path}").expect("writing to String");
    }
    for item in diagnostics {
        writeln!(output, "warning {}: {}", item.code, item.message).expect("writing to String");
    }
    Ok((output, skipped != 0))
}
