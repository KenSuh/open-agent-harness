use super::{Ctx, ProjectPin, Session, lock};
use crate::Error;
use crate::workflow::WorkflowError;

pub use super::impact_map::project_database_graph;
pub use crate::project_tools::graph::{GraphData, GraphEdge, GraphNode, GraphNote, GraphState};
pub use crate::project_tools::wiki_actions::{project_wiki_graph, project_wiki_graph_note};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphProject {
    selection: u64,
    project_id: String,
    name: String,
    pinned: bool,
    pub(super) is_git: bool,
}

impl GraphProject {
    pub fn current(session: &Session) -> Option<Self> {
        let selected = lock(&session.project);
        let held = selected.held.as_ref()?;
        Some(Self {
            selection: held.stamp.selection,
            project_id: held.opened.id.clone(),
            name: held
                .opened
                .project
                .root
                .file_name()
                .map(|name| {
                    name.to_string_lossy()
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(160)
                        .collect()
                })
                .unwrap_or_default(),
            pinned: held.skill_root.is_ok(),
            is_git: matches!(
                held.opened.project.kind,
                crate::paths::ProjectKind::Git { .. }
            ),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn selection(&self) -> u64 {
        self.selection
    }

    pub(crate) fn pin(&self, ctx: &Ctx<'_>) -> Result<ProjectPin, Error> {
        let held = ctx.session.project_pin().ok_or(WorkflowError::NoProject)?;
        if held.selection != self.selection || held.project_id != self.project_id {
            return Err(WorkflowError::ProjectChanged.into());
        }
        Ok(held)
    }
}
