mod bundle;
mod references;

use std::fmt::Write as _;

use serde::Serialize;

use super::admission::{DispatchRequest, admit_with_budget};
use super::task_selection::SelectionError;
use crate::capabilities::{Engine, assess::Stage};

pub use bundle::{Bundle, Finalized};

#[derive(Serialize)]
pub struct Plan<'a> {
    pub task: &'a str,
    pub stage: Stage,
    pub engine: Engine,
    pub bundle: Option<Bundle>,
}

impl Plan<'_> {
    pub fn text(&self) -> String {
        let mut out = format!(
            "OAH_SKILL_PLAN {} {} {}: ",
            self.task,
            self.stage.as_str(),
            self.engine.as_str()
        );
        let Some(bundle) = &self.bundle else {
            return out + "no skill texts (no accepted skill links apply)\n";
        };
        let _ = writeln!(
            out,
            "{} skill text(s), {}/{} bytes",
            bundle.items.len(),
            bundle.budget.skill_bytes,
            bundle.budget.skill_budget
        );
        for item in &bundle.items {
            let _ = writeln!(
                out,
                "  {}. {:34} {:9} {} {}",
                item.n,
                item.skill,
                bundle::required(item.required),
                item.origin,
                item.sha256
            );
        }
        for item in &bundle.not_delivered {
            let _ = writeln!(
                out,
                "  not delivered: {} ({})",
                item.skill.as_deref().unwrap_or("None"),
                item.reason
            );
        }
        out
    }
}

pub fn for_task(request: &DispatchRequest<'_>) -> Result<Option<Finalized>, SelectionError> {
    let (admitted, references) = admit_with_budget(request, "OAH_SKILLS_USAGE", |items| {
        references::fit(items, request.engine, &request.project.root)
    })?;
    Ok(bundle::finalize(request, admitted, references))
}
