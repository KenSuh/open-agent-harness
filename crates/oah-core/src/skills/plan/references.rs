use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use serde::Serialize;

use super::bundle::sha;
use crate::capabilities::Engine;
use crate::fsx::open_regular_file;
use crate::skills::admission::{
    AdmittedSkill, Auxiliary, SKILL_BUDGET, check_item_limit, over_budget, refusal,
};
use crate::skills::task_selection::SelectionError;

pub(super) type References = BTreeMap<(usize, usize), Reference>;

#[derive(Serialize)]
pub(super) struct Reference {
    pub(super) path: String,
    pub(super) lines: usize,
}

pub(super) fn fit(
    items: &[AdmittedSkill],
    engine: Engine,
    root: &Path,
) -> Result<References, SelectionError> {
    check_item_limit(items)?;
    let bodies: usize = items.iter().map(|item| item.body.bytes).sum();
    let mut sizes: Vec<_> = items
        .iter()
        .map(|item| {
            item.body.bytes
                + item
                    .auxiliary
                    .iter()
                    .map(|aux| aux.body.bytes)
                    .sum::<usize>()
        })
        .collect();
    let mut total = sizes.iter().sum::<usize>();
    let mut references = References::new();
    if total <= SKILL_BUDGET {
        return Ok(references);
    }
    let mut candidates: Vec<_> = items
        .iter()
        .enumerate()
        .flat_map(|(i, item)| {
            item.auxiliary
                .iter()
                .enumerate()
                .map(move |(j, aux)| ((i, j), item, aux))
        })
        .collect();
    candidates.sort_by_key(|(_, _, aux)| std::cmp::Reverse(aux.body.bytes));

    let mut blocked = None;
    for ((i, j), item, aux) in candidates {
        match reference(item, aux, engine, root) {
            Ok(reference) => {
                references.insert((i, j), reference);
                total -= aux.body.bytes;
                sizes[i] -= aux.body.bytes;
                if total <= SKILL_BUDGET {
                    return Ok(references);
                }
            }
            Err(problem) if aux.required && blocked.is_none() => {
                blocked = Some((item, aux, problem))
            }
            Err(_) => (),
        }
    }
    if bodies <= SKILL_BUDGET
        && let Some((item, aux, (reason, detail))) = blocked
    {
        let hint = if cfg!(windows) {
            ""
        } else {
            ", or dispatch this stage to a Claude process run with the skill installed in the working directory"
        };
        return Err(refusal(
            "OAH_SKILL_REFERENCE_UNAVAILABLE",
            reason,
            format!(
                "{} needs {} ({} bytes), which does not fit inline in the {SKILL_BUDGET}-byte skill budget, and {detail}; nothing was launched. Split the file in the skill{hint}",
                item.skill, aux.path, aux.body.bytes
            ),
        ));
    }
    Err(over_budget(total, items.iter().zip(sizes)))
}

fn reference(
    item: &AdmittedSkill,
    aux: &Auxiliary,
    engine: Engine,
    root: &Path,
) -> Result<Reference, (&'static str, String)> {
    let unsupported = |detail: &str| {
        (
            "unsupported-engine",
            format!("{detail}, so it cannot take a required file by reference"),
        )
    };
    if matches!(engine, Engine::Codex) {
        return Err(unsupported("codex shows oah no file reads"));
    }
    if cfg!(windows) {
        return Err(unsupported(
            "reference reads are unsupported(windows-process-profile-pending) on native Windows until its process profile is qualified",
        ));
    }
    let inaccessible = || {
        ("inaccessible", "no installed copy of the skill inside the working directory holds it, so the engine cannot read it there".into())
    };
    let differs = || {
        (
            "inaccessible",
            "the installed copy inside the working directory does not hold its pinned bytes".into(),
        )
    };
    let path = item
        .installed_body
        .as_deref()
        .and_then(Path::parent)
        .ok_or_else(inaccessible)?
        .join(&aux.path);
    let root = root.canonicalize().map_err(|_| inaccessible())?;
    let resolved =
        crate::lease_document::resolve_with_missing(&path).map_err(|_| inaccessible())?;
    let relative = resolved.strip_prefix(&root).map_err(|_| inaccessible())?;
    let path_text = crate::lease_document::path_to_posix(relative).map_err(|_| inaccessible())?;
    let file = open_regular_file(&resolved).map_err(|_| differs())?;
    let mut raw = Vec::new();
    file.take(aux.body.bytes as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| differs())?;
    if sha(&raw) != aux.body.sha256 || path.canonicalize().ok().as_ref() != Some(&resolved) {
        return Err(differs());
    }
    let codec = |problem: &str| {
        (
            "unsupported-engine",
            format!("Claude's Read tool cannot return it exactly: {problem}"),
        )
    };
    let text = std::str::from_utf8(&raw).map_err(|_| codec("it is not UTF-8"))?;
    if text.starts_with('\u{feff}') {
        return Err(codec("it starts with a byte-order mark"));
    }
    if text.contains('\r') {
        return Err(codec("it holds CR line ends"));
    }
    if text.contains('\0') {
        return Err(codec("it holds a NUL character"));
    }
    let longest = text
        .split('\n')
        .map(|line| line.chars().count())
        .max()
        .unwrap_or_default();
    if longest > 2000 {
        return Err(codec(&format!(
            "a line has {longest} characters, more than the 2000 the Read tool returns whole"
        )));
    }
    Ok(Reference {
        path: path_text,
        lines: text.split_terminator('\n').count(),
    })
}
