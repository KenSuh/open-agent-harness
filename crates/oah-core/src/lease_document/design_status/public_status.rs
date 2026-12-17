use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use num_bigint::BigUint;
use serde::Serialize;

use super::design_context::wiki_dir;
use super::public_read::{
    DesignContext, DesignDiagnostic, ProjectJson, Recovery, read_context, rollover_diagnostic,
    rollover_pending,
};
use crate::Coded;
use crate::design_records::{
    DesignReadError, ProjectCatalog, WorktreeReader, check_id, decimal, design_names,
    local_project_names, resolve_with_catalog,
};
use crate::paths::Env;

pub fn read_design_status(
    env: &Env,
    root: &Path,
    state: &Path,
    project: Option<&str>,
    json: bool,
) -> Result<String, DesignReadError> {
    let catalog = ProjectCatalog::read(env, root)?;
    let wiki = wiki_dir(root).map_err(|()| {
        DesignReadError::unknown("the repository wiki settings cannot be verified".into())
    })?;
    let reader = WorktreeReader::new(root, Some(&wiki))?;
    let names = if let Some(project) = project {
        check_id(project, "project")?;
        BTreeSet::from([project.to_owned()])
    } else {
        local_project_names(&reader)?
            .into_iter()
            .chain(catalog.names().cloned())
            .collect()
    };
    let mut diagnostics: Vec<_> = catalog
        .errors(project)
        .map(|(path, error)| {
            DesignDiagnostic::warning(error.code(), error.message(), Some(path.clone()))
        })
        .collect();
    let mut projects = Vec::new();
    for id in names {
        let (record, designs) =
            match resolve_with_catalog(env, &reader, &id, Some(&catalog)) {
                Ok(registration) => {
                    diagnostics.extend(registration.diagnostics().iter().map(|row| {
                        DesignDiagnostic {
                            code: row.code,
                            message: row.message.clone(),
                            path: None,
                            level: row.level,
                        }
                    }));
                    let mut designs = Vec::new();
                    for design in registration.design_names()? {
                        let summary = read_context(
                            env,
                            root,
                            state,
                            (&id, Some(&registration)),
                            &design,
                            |context| DesignSummary::from_context(&context),
                        );
                        designs.push(match summary {
                            Ok(summary) => summary,
                            Err(error) if error.is_unavailable() => return Err(error),
                            Err(_) => DesignSummary::corrupt(&id, design, &wiki),
                        });
                    }
                    (
                        Some(ProjectJson::from(registration.project()).into_owned()),
                        designs,
                    )
                }
                Err(error) if project.is_some() || error.is_unavailable() => return Err(error),
                Err(error) => {
                    diagnostics.push(DesignDiagnostic::warning(
                        error.code(),
                        error.message(),
                        None,
                    ));
                    let designs = design_names(&reader, &id)?
                        .into_iter()
                        .map(|design| DesignSummary::corrupt(&id, design, &wiki))
                        .collect();
                    (None, designs)
                }
            };
        if record.is_some() || !designs.is_empty() {
            projects.push(ProjectStatus {
                project: record.map_or(
                    ProjectHeader::Corrupt {
                        id,
                        status: "corrupt",
                    },
                    ProjectHeader::Valid,
                ),
                designs,
            });
        }
    }

    diagnostics.extend(
        projects
            .iter()
            .flat_map(|project| &project.designs)
            .filter_map(DesignSummary::diagnostic),
    );
    if Recovery::read(state, "", "").pending {
        diagnostics.push(DesignDiagnostic::warning(
            "OAH_DESIGN_RECOVERY_PENDING",
            "an interrupted design write is pending; run `oah design recover`".into(),
            None,
        ));
    }
    if rollover_pending(state)? {
        diagnostics.push(rollover_diagnostic());
    }
    if json {
        return serde_json::to_string_pretty(&StatusJson {
            version: 1,
            projects,
            diagnostics,
        })
        .map(|json| format!("{json}\n"))
        .map_err(|error| DesignReadError::unknown(error.to_string()));
    }

    let mut output = String::new();
    if projects.is_empty() {
        output.push_str("OAH_DESIGN_NONE no design projects yet; register one with `oah design project add <project> --title <title>`\n");
    }
    for ProjectStatus { project, designs } in projects {
        match project {
            ProjectHeader::Valid(ProjectJson {
                id,
                title,
                authority,
                ..
            }) => {
                let title = quoted(&title);
                let branch = authority.strip_prefix("refs/heads/").unwrap_or(&authority);
                let count = designs.len();
                let suffix = if count == 1 { "" } else { "s" };
                writeln!(
                    output,
                    "project {id} {title} (authority {branch}): {count} design{suffix}"
                )
                .unwrap();
            }
            ProjectHeader::Corrupt { id, .. } => writeln!(
                output,
                "project {id}: corrupt record ({} designs)",
                designs.len()
            )
            .unwrap(),
        }
        for design in designs {
            design.write_text(&mut output);
        }
    }
    write_diagnostics(&mut output, &diagnostics);
    Ok(output)
}

#[derive(Serialize)]
struct StatusJson {
    version: u8,
    projects: Vec<ProjectStatus>,
    diagnostics: Vec<DesignDiagnostic>,
}

#[derive(Serialize)]
struct ProjectStatus {
    #[serde(flatten)]
    project: ProjectHeader,
    designs: Vec<DesignSummary>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum ProjectHeader {
    Valid(ProjectJson<String>),
    Corrupt { id: String, status: &'static str },
}

#[derive(Serialize)]
struct DesignSummary {
    project: String,
    design: String,
    title: Option<String>,
    current: Option<RevisionRef>,
    accepted: Option<RevisionRef>,
    status: &'static str,
    page: String,
    page_state: Option<&'static str>,
    freshness: &'static str,
}

#[derive(Serialize)]
struct RevisionRef {
    #[serde(serialize_with = "decimal")]
    revision: BigUint,
    digest: String,
}

impl DesignSummary {
    fn from_context(context: &DesignContext<'_, '_>) -> Self {
        let record = &context.resolved.record;
        let current = record.current();
        Self {
            project: current.project.clone(),
            design: current.design.clone(),
            title: Some(current.title.clone()),
            current: Some(RevisionRef {
                revision: current.revision.clone(),
                digest: current.digest.clone(),
            }),
            accepted: record.accepted().map(|item| RevisionRef {
                revision: item.revision.clone(),
                digest: item.digest.clone(),
            }),
            status: record.status(),
            page: context.page.clone(),
            page_state: Some(context.page_state),
            freshness: context.resolved.freshness.as_str(),
        }
    }

    fn corrupt(project: &str, design: String, wiki: &str) -> Self {
        Self {
            project: project.into(),
            page: format!("{wiki}/designs/{project}/{project}--{design}.md"),
            design,
            title: None,
            current: None,
            accepted: None,
            status: "corrupt",
            page_state: None,
            freshness: "unknown",
        }
    }

    fn diagnostic(&self) -> Option<DesignDiagnostic> {
        let Self {
            project,
            design,
            page,
            page_state,
            ..
        } = self;
        if self.status == "corrupt" {
            return Some(DesignDiagnostic::warning(
                "OAH_DESIGN_CORRUPT",
                format!(
                    "{project}/{design} does not verify; `oah design status {project} {design}` names the file"
                ),
                None,
            ));
        }
        let state = (*page_state)?;
        let code = match state {
            "stale" => "OAH_DESIGN_PAGE_STALE",
            "edited" => "OAH_DESIGN_UNREGISTERED_EDIT",
            "missing" => "OAH_DESIGN_PAGE_MISSING",
            "foreign" => "OAH_DESIGN_PAGE_FOREIGN",
            _ => return None,
        };
        Some(DesignDiagnostic::warning(
            code,
            format!("{page} is {state}"),
            Some(page.clone()),
        ))
    }

    fn write_text(&self, output: &mut String) {
        let Self {
            project,
            design,
            current,
            accepted,
            title,
            status,
            page_state,
            freshness,
            ..
        } = self;
        let Some(current) = current else {
            writeln!(output, "  {project}/{design}: corrupt; `oah design status {project} {design}` names the file").unwrap();
            return;
        };
        let title = quoted(title.as_deref().expect("verified title"));
        let accepted = accepted.as_ref().map_or_else(
            || "nothing accepted".into(),
            |item| format!("accepted r{}", item.revision),
        );
        let page = page_state.expect("verified page state");
        writeln!(output, "  {project}/{design} {title}: r{} {} {status}, {accepted}; page {page}; freshness {freshness}",
            current.revision, current.digest).unwrap();
    }
}

impl DesignContext<'_, '_> {
    pub fn status_text(&self) -> String {
        let record = &self.resolved.record;
        let project = record.project;
        let current = record.current();
        let mut output = format!(
            "design {}/{} {}\nproject {} {} uid={} authority={}\ncurrent r{} {} manifest {}\n",
            project.id,
            current.design,
            quoted(&current.title),
            project.id,
            quoted(&project.title),
            project.uid,
            project.authority,
            current.revision,
            current.digest,
            current.manifest
        );
        if let Some(item) = record.accepted() {
            writeln!(output, "accepted r{} {}", item.revision, item.digest).unwrap();
        } else {
            output.push_str("accepted none\n");
        }
        writeln!(
            output,
            "status={} page={} page_state={} source={} freshness={}\nrevisions:",
            record.status(),
            self.page,
            self.page_state,
            self.resolved.source.as_str(),
            self.resolved.freshness.as_str()
        )
        .unwrap();
        for info in record.chain() {
            let parent = info.parent.as_ref().map_or_else(
                || "first".into(),
                |item| format!("parent r{}", item.revision),
            );
            writeln!(
                output,
                "  r{} {} {} {parent} {}: {}",
                info.revision, info.at, info.origin, info.digest, info.reason
            )
            .unwrap();
        }
        if !record.acceptances().is_empty() {
            output.push_str("acceptances:\n");
        }
        for item in record.acceptances() {
            writeln!(
                output,
                "  a{} r{} {}: {}",
                item.sequence, item.revision, item.at, item.reason
            )
            .unwrap();
        }
        write_diagnostics(&mut output, &self.diagnostics);
        output
    }
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("a string is always JSON serializable")
}

fn write_diagnostics(output: &mut String, diagnostics: &[DesignDiagnostic]) {
    for DesignDiagnostic {
        level,
        code,
        message,
        ..
    } in diagnostics
    {
        writeln!(output, "{level} {code}: {message}").unwrap();
    }
}
