use super::diff::diff;
use super::preview::metadata;
use super::{RenderPlan, indented};
use crate::ci::WORKFLOW_PATH;
use crate::init::{FileAction, FileChange, FileGroup};
use crate::intent::python_space;

pub(super) fn tools(lines: &mut Vec<String>, plan: &RenderPlan) {
    lines.push("Tools (each installs only after you confirm it, or with --yes; an app you chose above needs no second answer):".into());
    if plan.tool_steps.is_empty() {
        lines.push("  - every tool oah uses is installed".into());
    }
    for tool in &plan.tool_steps {
        let how = if tool.manual {
            format!("install it yourself from {}", tool.url)
        } else {
            tool.display.clone()
        };
        lines.push(format!(
            "  - {} ({}: {}): {how}",
            tool.name, tool.requirement, tool.purpose
        ));
        if !tool.note.is_empty() {
            lines.push(format!("      {}", tool.note));
        }
    }
    lines.push(
        "Sign-ins (each tool's own status command; oah never sees a password, key or token):"
            .into(),
    );
    for sign_in in &plan.sign_ins {
        lines.push(format!(
            "  - {}: checked with `{}`; when you are signed out, init shows `{}` to run in your own terminal",
            sign_in.name, sign_in.check, sign_in.login,
        ));
    }
}

pub(super) fn files(lines: &mut Vec<String>, plan: &RenderPlan) {
    lines.push("Files:".into());
    for file in plan
        .files
        .iter()
        .filter(|file| file.group != FileGroup::Gitignore)
    {
        show_file(lines, file);
    }
    lines.push(
        "Managed content (changed in place; everything else in these files stays as it is):".into(),
    );
    let rules = &plan.rules;
    let what = format!(
        "the oah rules block ({}, {} bytes)",
        rules.lang, rules.block_bytes
    );
    let agents = shown_path("AGENTS.md", &rules.target_agents);
    lines.push(format!("  {:<10} {agents}: {what}", rules.agents));
    diff(
        "AGENTS.md",
        rules.agents_before.as_deref(),
        rules.agents_after.as_deref(),
    )
    .append_to(lines);

    let claude = shown_path("CLAUDE.md", &rules.target_claude);
    lines.push(format!(
        "  {:<10} {claude}: the @AGENTS.md import line",
        rules.claude
    ));
    if rules.target_agents != rules.target_claude {
        diff(
            "CLAUDE.md",
            rules.claude_before.as_deref(),
            rules.claude_after.as_deref(),
        )
        .append_to(lines);
    }
    for file in plan
        .files
        .iter()
        .filter(|file| file.group == FileGroup::Gitignore)
    {
        show_file(lines, file);
    }
    if let Some(aside) = plan
        .aside
        .as_ref()
        .filter(|_| plan.apps.iter().any(|app| app == "aside"))
    {
        lines.push(format!(
            "  if Aside gets registered, its web rules go into {} and the AGENTS.md block",
            crate::rules::LOCAL_RULES
        ));
        show_file(lines, &aside.local);
        lines.push(format!(
            "  {:<10} AGENTS.md: conditional Aside block ({} bytes); original planned file required",
            aside.agents, aside.block_bytes,
        ));
    }
}

fn shown_path(path: &str, target: &str) -> String {
    let path_label = metadata(path);
    if target.is_empty() || target == path {
        path_label
    } else {
        format!("{path_label} -> {}", metadata(target))
    }
}

fn note_suffix(note: &str) -> String {
    if note.is_empty() {
        String::new()
    } else {
        format!(": {note}")
    }
}

fn show_file(lines: &mut Vec<String>, file: &FileChange) {
    let action = match file.action {
        FileAction::Create => "create",
        FileAction::Replace => "replace",
        FileAction::Update => "update",
        FileAction::Keep => "keep",
        FileAction::Unchanged => "unchanged",
        FileAction::Blocked => "blocked",
    };
    let shown = shown_path(&file.path, &file.target);
    lines.push(format!("  {action:<10} {shown}{}", note_suffix(&file.note)));
    diff(&file.path, file.before.as_deref(), file.data.as_deref()).append_to(lines);
}

pub(super) fn hooks(lines: &mut Vec<String>, plan: &RenderPlan) {
    lines.push("Hooks:".into());
    if !plan.chosen("hooks") {
        lines.push("  none chosen; `oah hooks install <kind>` adds one later".into());
    }
    for hook in &plan.hooks {
        let shown = shown_path(&hook.path, &hook.target);
        let location = if shown.is_empty() {
            String::new()
        } else {
            format!(" ({shown})")
        };
        lines.push(format!(
            "  {:<10} {}{location}{}",
            hook.action,
            hook.kind,
            note_suffix(&hook.note)
        ));
        if !diff(&hook.path, hook.before.as_deref(), hook.data.as_deref()).append_to(lines) {
            lines.extend(indented(&hook.diff, "             | "));
        }
    }
}

pub(super) fn unlazy(lines: &mut Vec<String>, plan: &RenderPlan) {
    lines.push("unlazy:".into());
    let Some(step) = &plan.unlazy else {
        lines.push(
            "  not chosen; gate commands need it (`oah init --with-unlazy` installs it later)"
                .into(),
        );
        return;
    };
    lines.push(format!("  {:<10} {}", step.action, step.note));
    if !step.backup.is_empty() {
        lines.push(format!(
            "             backup position unlazy (sha256 {}); restore by hand if needed",
            step.digest,
        ));
    }
    lines.extend(
        step.runs
            .iter()
            .map(|command| format!("             runs: {command}")),
    );
    if !step.runs.is_empty() {
        lines.push("             (private 0700 Git state staging; verified files are published individually. Staging is retained in <git common dir>/oah/staging/ for manual cleanup)".into());
    }
}

pub(super) fn ci(lines: &mut Vec<String>, plan: &RenderPlan) {
    lines.push("CI starter:".into());
    let Some(step) = &plan.ci else {
        lines.push("  not chosen; `oah ci init` writes it later".into());
        return;
    };
    let shown = if step.target.is_empty() || step.target == WORKFLOW_PATH {
        WORKFLOW_PATH.to_owned()
    } else {
        format!("{WORKFLOW_PATH} -> {}", metadata(&step.target))
    };
    lines.push(format!(
        "  {:<10} {shown}{}",
        step.action,
        note_suffix(&step.note)
    ));
    if let Some(before) = &step.before {
        diff(WORKFLOW_PATH, Some(before), Some(step.text.as_bytes())).append_to(lines);
    } else if step.action == "create" {
        lines.extend(indented(&step.text, "             | "));
    }
}

pub(super) fn companions(lines: &mut Vec<String>, plan: &RenderPlan) {
    lines.push("Companion apps:".into());
    if plan.apps.is_empty() {
        lines.push("  none chosen".into());
    }
    for (i, step) in plan.companions.iter().enumerate() {
        let label = if step.global_write {
            " [global: changes files in your user folder]"
        } else {
            ""
        };
        lines.push(format!(
            "  {}. {}: {}{label}; asks first",
            i + 1,
            step.app,
            step.title
        ));
        if let Some(display) = &step.display {
            lines.extend(indented(display, "       runs: "));
        } else {
            lines.push(format!("       you do it: {}", step.instruction));
        }
        lines.push(format!("       source: {}", step.source));
        if let Some(check) = step
            .check
            .as_ref()
            .filter(|_| matches!(step.key.as_str(), "orca-skills" | "orca-project"))
        {
            let mut shown = check
                .iter()
                .map(|part| {
                    if part.is_empty() || part.chars().any(python_space) {
                        format!("\"{part}\"")
                    } else {
                        part.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            for value in std::iter::once(plan.root.as_str()).chain(step.project.as_deref()) {
                shown = shown.replace(value, &metadata(value));
            }
            lines.push(format!("       check first: {shown}; skip when already present; leave pending if unverified"));
        }
    }
}
