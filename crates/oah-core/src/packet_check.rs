use std::{
    borrow::Cow,
    fs,
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

use regex::RegexSet;

use crate::{
    intent::{self, Intent, Problem, Status, python_repr},
    packet_design::{self, PacketDesign},
    packet_gates, packet_structure,
};

const PLACEHOLDERS: [&str; 3] = [
    "<what is wrong or missing today>",
    "<what is true when this task is done>",
    "<checkable condition>",
];

const PROCESS_STEPS: [(&str, &str); 15] = [
    (
        r"(?i:(take|takes|taking|took|hold|holds|holding|acquire[sd]?|get|gets|renew|renews)\s+(?:a\s+|the\s+|its\s+|your\s+)?lease)",
        "taking a lease",
    ),
    (
        r"(?i:lease\s+(?:is|was|gets)\s+(?:taken|held|acquired|renewed|released|finished))",
        "taking a lease",
    ),
    (
        r"(?i:(?:commit|push|rebase)\s+(?:the|all|your|changes|work|it|to))",
        "committing",
    ),
    (
        r"(?i:(?:is|are|be|been|get|gets)\s+(?:committed|pushed|merged|rebased))",
        "committing",
    ),
    (r"(?i:small\s+(?:logical\s+)?commits)", "committing"),
    (
        r"(?i:(?:open|opens|opened|create|creates|file|submit)\s+(?:a|the)\s+(?:PR|pull request))",
        "a pull request",
    ),
    (
        r"(?i:(?:PR|pull request)\s+(?:is|was|gets)\s+(?:opened|created|merged))",
        "a pull request",
    ),
    (r"(?i:review\s+rounds?)", "a review round"),
    (
        r"(?i:(?:codex|code|the|a)\s+review\s+(?:passes|passed|is done|is complete|approves|finds))",
        "a review round",
    ),
    (
        r"(?i:(?:pass|passes|passed|survive|survives|clear|clears)\s+(?:the\s+|a\s+|codex\s+)?review)",
        "a review round",
    ),
    (
        r"(?i:(?:is|are|gets|been)\s+(?:reviewed|approved))",
        "a review round",
    ),
    (r"R[1-9]", "a review round"),
    (
        r"(?i:the\s+return\s+(?:carries|includes|contains|lists|has|ends with))",
        "the return format",
    ),
    (r"(?i:return\s+format)", "the return format"),
    (
        r"(?i:(?:run|runs|ran|call|calls|use|uses)\s+`?oah\s+(?:start|renew|finish|release))",
        "an oah process command",
    ),
];

static PROCESS_PATTERNS: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new(PROCESS_STEPS.iter().map(|(pattern, _)| {
        let pattern = pattern.replace(r"\s", r"[\s\x1c-\x1f]");
        format!(r"(?:\A|[^\p{{L}}\p{{N}}_]){pattern}(?:\z|[^\p{{L}}\p{{N}}_])")
    }))
    .expect("static process-warning patterns")
});

pub fn packet_path(root: &Path, task: &str) -> Result<PathBuf, Problem> {
    if !intent::valid_id(task) {
        return Err(Problem::new(
            "OAH_TASK_INVALID",
            format!(
                "{}: use letters, digits, '.', '_' or '-' (max 64), starting with a letter or digit",
                python_repr(task)
            ),
        ));
    }
    Ok(root.join(".oah").join("tasks").join(task).join("PACKET.md"))
}

pub fn task_of(path: &Path) -> Option<&str> {
    let mut components = path.components().rev();
    let Component::Normal(file) = components.next()? else {
        return None;
    };
    let Component::Normal(task) = components.next()? else {
        return None;
    };
    let task = task.to_str()?;
    (file == "PACKET.md"
        && components.next() == Some(Component::Normal("tasks".as_ref()))
        && components.next() == Some(Component::Normal(".oah".as_ref()))
        && intent::valid_id(task))
    .then_some(task)
}

#[derive(Debug, PartialEq, Eq)]
pub struct PacketCheck {
    pub intent: Option<Intent>,
    pub scope: Vec<String>,
    pub problems: Vec<Problem>,
    pub design: Option<PacketDesign>,
}

pub fn check_file(path: &Path, task: Option<&str>, require_accepted: bool) -> PacketCheck {
    let text = match intent::read_source(path) {
        Ok(text) => text,
        Err(problem) => {
            return PacketCheck {
                intent: None,
                scope: Vec::new(),
                problems: vec![problem],
                design: None,
            };
        }
    };
    let gate_path = path.with_file_name("GATES.md");
    let gates = fs::symlink_metadata(&gate_path)
        .is_ok()
        .then(|| intent::read_source(&gate_path))
        .transpose();
    let gates_text = gates.as_ref().ok().and_then(Option::as_deref);
    let mut result = check_text(&text, task, require_accepted, gates_text);
    if let Err(problem) = gates {
        result
            .problems
            .push(Problem::new("OAH_GATES_INVALID", problem.to_string()));
    }
    result
}

pub fn check_text(
    text: &str,
    task: Option<&str>,
    require_accepted: bool,
    gates_text: Option<&str>,
) -> PacketCheck {
    let (intent, mut problems) = match intent::parse(text) {
        Ok(parsed) => (Some(parsed), Vec::new()),
        Err(error) => (None, error.problems),
    };
    let structure = packet_structure::scan(text);
    let (structure_errors, structure_warnings): (Vec<_>, Vec<_>) = structure
        .problems
        .into_iter()
        .partition(|item| item.level == "error");
    problems.extend(structure_errors);
    if let Some(parsed) = &intent {
        check_intent(parsed, task, require_accepted, &mut problems);
    }
    problems.extend(structure_warnings);

    if let Some(gates_text) = gates_text {
        let issues = packet_gates::check_gates(gates_text);
        if !issues.is_empty() {
            problems.push(Problem::new(
                "OAH_GATES_INVALID",
                format!("GATES.md: {}", issues.join("; ")),
            ));
        }
    }
    let design = match packet_design::parse_section(text) {
        Ok(binding) => binding,
        Err(problem) => {
            problems.push(problem);
            None
        }
    };
    PacketCheck {
        intent,
        scope: structure.scope,
        problems,
        design,
    }
}

fn check_intent(
    intent: &Intent,
    task: Option<&str>,
    require_accepted: bool,
    problems: &mut Vec<Problem>,
) {
    if require_accepted && intent.status == Status::Draft {
        problems.push(Problem::new(
            "OAH_INTENT_NOT_ACCEPTED",
            concat!(
                "Status is draft. Read the intent; when it says what you want, ",
                "change Status to accepted (a draft cannot be bound to a lease)"
            ),
        ));
    }
    if let Some(task) = task.filter(|&task| task != intent.id) {
        problems.push(Problem::new(
            "OAH_INTENT_ID_CHANGED",
            format!(
                "Intent-ID is {} but the task is {task}. Keep Intent-ID: {task}; a \
                 changed goal keeps its ID and raises Revision instead",
                intent.id
            ),
        ));
    }
    for (id, condition) in &intent.conditions {
        if let Some(label) = process_step(condition) {
            problems.push(Problem {
                code: "OAH_INTENT_PROCESS_STEP",
                level: "warning",
                message: format!(
                    "{id} reads like a process step ({label}): {}. Success conditions describe \
                     outcomes; move process steps outside the intent section, or ignore this if \
                     it is the product's own behaviour",
                    python_repr(condition)
                ),
            });
        }
    }
    let left: Vec<_> = PLACEHOLDERS
        .into_iter()
        .filter(|holder| intent.section.contains(holder))
        .collect();
    if !left.is_empty() {
        problems.push(Problem {
            code: "OAH_PACKET_PLACEHOLDER",
            level: "warning",
            message: format!(
                "template text is still in the intent: {}; replace it",
                left.join(", ")
            ),
        });
    }
}

fn process_step(condition: &str) -> Option<&'static str> {
    let folded = if condition.contains(['\u{130}', '\u{131}']) {
        Cow::Owned(condition.replace(['\u{130}', '\u{131}'], "i"))
    } else {
        Cow::Borrowed(condition)
    };
    let index = PROCESS_PATTERNS.matches(&folded).iter().next()?;
    Some(PROCESS_STEPS[index].1)
}
