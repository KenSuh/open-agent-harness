use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use num_bigint::BigInt;
use serde::Serialize;
use serde_json::json;

use super::{
    Rule, basename_suffix, list, lowered_file_kinds, matches, parse_rule, scope_kinds, text,
};
use crate::config::{ConfigError, SourceConfig, SourceTable, SourceValue, Table, Value};
use crate::skills::inventory::{
    InstalledSkill, PluginObservation, SkillRoot, casefold, installed, parse_frontmatter,
};

const WALK_LIMIT: usize = 10_000;
const ATTACH_MAX_BYTES: i64 = 65_536;

const FILE_KINDS: &[(&str, &str)] = &[
    (".py", "python"),
    (".pyi", "python"),
    (".js", "javascript"),
    (".mjs", "javascript"),
    (".cjs", "javascript"),
    (".ts", "typescript"),
    (".mts", "typescript"),
    (".cts", "typescript"),
    (".tsx", "react"),
    (".jsx", "react"),
    (".md", "markdown"),
    (".mdx", "markdown"),
    (".sql", "sql"),
    (".sh", "shell"),
    (".bash", "shell"),
    (".zsh", "shell"),
    (".ps1", "powershell"),
    (".psm1", "powershell"),
    (".toml", "config"),
    (".json", "config"),
    (".yml", "config"),
    (".yaml", "config"),
    (".go", "go"),
    (".rs", "rust"),
    (".java", "java"),
    (".kt", "kotlin"),
    (".swift", "swift"),
    (".c", "c"),
    (".h", "c"),
    (".cpp", "cpp"),
    (".cc", "cpp"),
    (".hpp", "cpp"),
    (".cs", "csharp"),
    (".rb", "ruby"),
    (".php", "php"),
    (".html", "web"),
    (".css", "web"),
    (".scss", "web"),
    (".vue", "web"),
    (".svelte", "web"),
];

pub(crate) fn settings_for(config: &SourceConfig) -> Result<SourceTable, ConfigError> {
    let mut defaults = crate::init::skills_defaults();
    let mut kinds = Table::new();
    for &(suffix, kind) in FILE_KINDS {
        kinds.insert(suffix, Value::from(kind));
    }
    defaults.insert("file_kinds", Value::Table(kinds));
    let mut settings = config.section("skills", &defaults.into())?;
    if !config
        .file()
        .values()
        .get("skills")
        .and_then(Value::as_table)
        .is_some_and(|raw| raw.contains_key("rules"))
    {
        settings.remove("rules");
    }
    Ok(settings)
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let implementing = ["implementation", "refactor", "fix", "migration", "security"];
    let reviewing = ["review", "adversarial-review", "high-risk-review"];
    let coding_web = [implementing.as_slice(), &["quick"]].concat();
    let checking_web = [implementing.as_slice(), reviewing.as_slice(), &["quick"]].concat();
    let work_stages = ["initial", "correction"];
    let high_risks = ["high", "critical"];
    let web = ["react", "web"];
    let rule = |skills: &[&str],
                kinds: &[&str],
                stages: &[&str],
                risks: &[&str],
                file_kinds: &[&str],
                reason: &str| Rule {
        skills: skills.iter().map(|s| (*s).into()).collect(),
        kinds: kinds.iter().map(|s| (*s).into()).collect(),
        stages: stages.iter().map(|s| (*s).into()).collect(),
        risks: risks.iter().map(|s| (*s).into()).collect(),
        file_kinds: file_kinds.iter().map(|s| (*s).into()).collect(),
        reason: reason.into(),
    };
    vec![
        rule(
            &["test-driven-development", "tdd"],
            &implementing,
            &work_stages,
            &[],
            &[],
            "code changes are written test-first",
        ),
        rule(
            &["systematic-debugging", "diagnosing-bugs"],
            &["fix"],
            &[],
            &[],
            &[],
            "a fix starts from the root cause",
        ),
        rule(
            &["systematic-debugging", "diagnosing-bugs"],
            &[],
            &["correction"],
            &[],
            &[],
            "each review finding is traced to its root cause before it is fixed",
        ),
        rule(
            &["receiving-code-review"],
            &[],
            &["correction"],
            &[],
            &[],
            "corrections check each review finding before acting on it",
        ),
        rule(
            &["requesting-code-review", "code-review"],
            &reviewing,
            &[],
            &[],
            &[],
            "review work follows a review checklist",
        ),
        rule(
            &["requesting-code-review", "code-review"],
            &[],
            &["review"],
            &[],
            &[],
            "review rounds follow a review checklist",
        ),
        rule(
            &["brainstorming", "grilling", "grill-me", "codebase-design"],
            &["design"],
            &[],
            &[],
            &[],
            "design work explores alternatives and sharpens decisions before building",
        ),
        rule(
            &["verification-before-completion"],
            &[],
            &work_stages,
            &[],
            &[],
            "a claim of done needs fresh evidence",
        ),
        rule(
            &["writing-plans"],
            &["implementation", "refactor", "migration", "security"],
            &["initial"],
            &high_risks,
            &[],
            "risky work is planned before it is built",
        ),
        rule(
            &["unlazy"],
            &[],
            &work_stages,
            &high_risks,
            &[],
            "risky work proves done with gates",
        ),
        rule(
            &["unlazy"],
            &["broad-audit"],
            &[],
            &[],
            &[],
            "a broad audit tracks every item with gates",
        ),
        rule(
            &["vercel-react-best-practices", "react-best-practices"],
            &[],
            &[],
            &[],
            &["react"],
            "the scope has React files",
        ),
        rule(
            &[
                "frontend-design",
                "frontend",
                "ui-ux-pro-max",
                "modern-web-guidance",
            ],
            &coding_web,
            &[],
            &[],
            &web,
            "the task changes a web interface",
        ),
        rule(
            &["visual-qa"],
            &checking_web,
            &[],
            &[],
            &web,
            "the interface changes need a visual check",
        ),
    ]
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectedSkill {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub label: String,
    pub origin: String,
    pub digest: String,
    pub reasons: Vec<String>,
    /// Skill contents returned as data in attach mode when within the per-skill byte limit.
    pub text: Option<String>,
    /// Observed owning plugin metadata when selected from an enabled Claude or Codex plugin.
    #[serde(skip)]
    pub plugin_observation: Option<PluginObservation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unavailable {
    pub skill: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Selection {
    pub kind: String,
    pub stage: String,
    pub risk: String,
    pub scope_count: usize,
    pub file_kinds: Vec<String>,
    pub mode: String,
    pub skills: Vec<SelectedSkill>,
    pub unavailable: Vec<Unavailable>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

impl Selection {
    /// The pinned selector's compact record, without paths, contents, or timestamps.
    pub fn to_record(&self) -> serde_json::Value {
        let skills: Vec<_> = self.skills.iter().map(|skill| json!({
            "id": skill.id, "origin": skill.origin, "digest": skill.digest, "reasons": skill.reasons
        })).collect();
        let unavailable: Vec<_> = self.unavailable.iter().map(|item| &item.skill).collect();
        let warnings: Vec<_> = self
            .warnings
            .iter()
            .map(|warning| {
                warning
                    .split_once(':')
                    .map_or(warning.as_str(), |(code, _)| code)
            })
            .collect();
        json!({
            "kind": self.kind, "stage": self.stage, "risk": self.risk,
            "scope_count": self.scope_count, "file_kinds": self.file_kinds, "mode": self.mode,
            "skills": skills, "unavailable": unavailable, "warnings": warnings,
        })
    }
}

/// Select from explicit inventory roots, with no discovery or writes.
///
/// Supply effective `[skills]` settings as an ordered table. Missing options use the built-in
/// defaults. `rules` and `file_kinds` replace their defaults when supplied, while `extra_rules`
/// follow the main rules. File-kind values and exclusions are strings and the byte limit is an
/// integer. With a repository root, trusted scope folder entries are walked as in Python; without
/// one, only the listed file suffixes contribute.
pub fn select(
    kind: &str,
    stage: &str,
    risk: &str,
    scope_paths: &[&str],
    roots: &[SkillRoot],
    settings: Option<&SourceTable>,
    repo_root: Option<&Path>,
) -> Selection {
    let option = |key| settings.and_then(|table| table.get(key));
    let (kind, stage, risk) = (
        kind.to_lowercase(),
        stage.to_lowercase(),
        risk.to_lowercase(),
    );
    let mut warnings = Vec::new();
    let mut notes = Vec::new();
    if scope_paths.is_empty() {
        warnings.push("OAH_SCOPE_EMPTY: the task's Scope lists no paths, so no skill was chosen by file kind; add the paths the task may change to its Scope".into());
    }
    let override_table;
    let table = if let Some(SourceValue::Table(given)) = option("file_kinds") {
        override_table = given
            .iter()
            .filter_map(|(key, value)| Some((key, text(value)?)))
            .collect::<Vec<_>>();
        &override_table
    } else {
        FILE_KINDS
    };
    let lowered = lowered_file_kinds(table);
    let (mut file_kinds, folders) = scope_kinds(scope_paths, &lowered);
    if !folders.is_empty() {
        if let Some(root) = repo_root {
            if walk_kinds(root, &folders, &lowered, &mut file_kinds) {
                notes.push(format!("Scope folders hold more than {WALK_LIMIT} files; file kinds were read from the first ones only"));
            }
        } else {
            let entries = if folders.len() == 1 {
                "entry is a folder"
            } else {
                "entries are folders"
            };
            notes.push(format!(
                "{} Scope {entries}; skills chosen by file kind looked only at the listed files",
                folders.len()
            ));
        }
    }
    file_kinds.sort_unstable();
    file_kinds.dedup();

    let found = installed(roots);
    warnings.extend(found.issues);
    let mut rules = Vec::new();
    for group in ["rules", "extra_rules"] {
        if let Some(raw) = option(group) {
            for (index, value) in list(raw).unwrap_or_default().iter().enumerate() {
                if let Some(rule) = parse_rule(&value.clone().into()) {
                    rules.push(rule);
                } else {
                    warnings.push(format!("OAH_SKILLS_RULE_INVALID: [skills] {group}[{index}] needs skill (a name or list of names), optional kinds/stages/risks/file_kinds lists and a reason; it was skipped"));
                }
            }
        } else if group == "rules" {
            rules.extend(RULES.iter().cloned());
        }
    }
    let excluded: HashSet<_> = option("exclude")
        .and_then(list)
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .map(casefold)
        .collect();
    let inventory: Vec<_> = found
        .skills
        .iter()
        .map(|skill| (casefold(&skill.id), skill))
        .collect();
    let mut chosen: Vec<(&InstalledSkill, Vec<String>)> = Vec::new();
    let mut unavailable: Vec<Unavailable> = Vec::new();
    let mut wanted = HashSet::new();
    for rule in &rules {
        let Some(criteria) = matches(rule, &kind, &stage, &risk, &file_kinds) else {
            continue;
        };
        let reason = format!("{} ({criteria})", rule.reason);
        let hit = rule.skills.iter().find_map(|name| find(&inventory, name));
        let Some(skill) = hit else {
            let name = &rule.skills[0];
            if wanted.insert(name.as_str()) {
                unavailable.push(Unavailable {
                    skill: name.clone(),
                    reason: format!("not installed ({reason})"),
                });
            }
            continue;
        };
        if excluded.contains(&casefold(&skill.id)) || excluded.contains(&casefold(&skill.name)) {
            if wanted.insert(skill.id.as_str()) {
                unavailable.push(Unavailable {
                    skill: skill.id.clone(),
                    reason: "excluded by [skills] exclude".into(),
                });
            }
            continue;
        }
        if let Some((_, reasons)) = chosen
            .iter_mut()
            .find(|(earlier, _)| earlier.id == skill.id)
        {
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        } else {
            chosen.push((skill, vec![reason]));
        }
    }
    unavailable.retain(|item| chosen.iter().all(|(skill, _)| skill.id != item.skill));

    for (skill, _) in &chosen {
        let Some((_, shadowed)) = found.shadowed.iter().find(|(id, _)| *id == skill.id) else {
            continue;
        };
        let others = shadowed
            .iter()
            .filter(|copy| copy.digest != skill.digest)
            .map(shown)
            .collect::<Vec<_>>();
        if !others.is_empty() {
            notes.push(format!(
                "`{}` is installed in more than one place with different contents; this task uses {}; also {}",
                skill.id, shown(skill), others.join("; ")
            ));
        }
    }

    let attach = option("mode").and_then(text) == Some("attach");
    let cap = match option("attach_max_bytes") {
        Some(SourceValue::Value(leaf)) => match leaf.value() {
            Value::Integer(n) => BigInt::from(*n),
            Value::WideInteger(n) => n.get().clone(),
            _ => BigInt::from(ATTACH_MAX_BYTES),
        },
        _ => BigInt::from(ATTACH_MAX_BYTES),
    };
    let skills: Vec<_> = chosen
        .into_iter()
        .map(|(skill, reasons)| {
            let mut text = None;
            if attach {
                let size = skill.text.len();
                if BigInt::from(size) <= cap {
                    text = Some(skill.text.clone());
                } else {
                    notes.push(format!(
                        "`{}` is too long to attach ({size} bytes, limit {cap}); read it at `{}`",
                        skill.id, skill.label
                    ));
                }
            }
            SelectedSkill {
                id: skill.id.clone(),
                name: skill.name.clone(),
                path: skill.path.clone(),
                label: skill.label.clone(),
                origin: skill.origin.clone(),
                digest: skill.digest.clone(),
                reasons,
                text,
                plugin_observation: skill.plugin_observation.clone(),
            }
        })
        .collect();
    if skills.is_empty() {
        warnings.push(format!("OAH_SKILLS_NONE_SELECTED: no installed skill matched kind {kind}, stage {stage}, risk {risk}; install the skills listed as not installed, or add rules under [skills]"));
    }
    Selection {
        kind,
        stage,
        risk,
        scope_count: scope_paths.len(),
        file_kinds: file_kinds.into_iter().map(str::to_owned).collect(),
        mode: if attach { "attach" } else { "reference" }.into(),
        skills,
        unavailable,
        warnings,
        notes,
    }
}

fn find<'a>(inventory: &[(String, &'a InstalledSkill)], name: &str) -> Option<&'a InstalledSkill> {
    let target = casefold(name);
    let suffix = format!(":{target}");
    let (_, skill) = inventory
        .iter()
        .find(|(id, _)| *id == target || id.ends_with(&suffix))?;
    let allowed = parse_frontmatter(&skill.text)
        .into_iter()
        .find(|(key, _)| key == "disable-model-invocation")
        .is_none_or(|(_, value)| value.eq_ignore_ascii_case("false"));
    allowed.then_some(*skill)
}

fn shown(skill: &InstalledSkill) -> String {
    let origin = if skill.origin == "plugin-cache" {
        "plugin-cache (not proof of enabled)"
    } else {
        &skill.origin
    };
    format!("`{}` ({origin}, digest {})", skill.label, skill.digest)
}

fn walk_kinds<'a>(
    root: &Path,
    folders: &[&str],
    table: &BTreeMap<String, &'a str>,
    kinds: &mut Vec<&'a str>,
) -> bool {
    let mut seen = 0;
    for entry in folders {
        let normalized = entry.replace('\\', "/");
        let path = normalized.trim_end_matches('/');
        let start = match path {
            "repo" | "." | "" => root.to_owned(),
            path => join_scope_folder(root, path),
        };
        let mut pending = vec![start];
        while let Some(folder) = pending.pop() {
            let Ok(entries) = fs::read_dir(folder) else {
                continue;
            };
            let mut dirs = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_text = name.to_string_lossy();
                let ty = entry.file_type().ok();
                let is_link = ty.is_some_and(|ty| ty.is_symlink());
                let is_dir = if is_link || ty.is_none() {
                    entry.path().is_dir()
                } else {
                    ty.is_some_and(|ty| ty.is_dir())
                };
                if is_dir {
                    if !is_link
                        && !name_text.starts_with('.')
                        && !matches!(name_text.as_ref(), "node_modules" | "__pycache__")
                    {
                        dirs.push((name_text.into_owned(), entry.path()));
                    }
                    continue;
                }
                seen += 1;
                if seen > WALK_LIMIT {
                    return true;
                }
                if let Some(suffix) = basename_suffix(&name_text)
                    && let Some(&kind) = table
                        .get(&suffix.to_lowercase())
                        .filter(|kind| !kind.is_empty())
                {
                    kinds.push(kind);
                }
            }
            // Like os.walk, sort the directory traversal but use filesystem order within a directory.
            dirs.sort_unstable_by(|(a, _), (b, _)| b.cmp(a));
            pending.extend(dirs.into_iter().map(|(_, path)| path));
        }
    }
    false
}

#[cfg(not(windows))]
fn join_scope_folder(root: &Path, path: &str) -> PathBuf {
    root.join(path)
}

#[cfg(windows)]
fn join_scope_folder(root: &Path, path: &str) -> PathBuf {
    use std::path::{Component, Prefix};

    let rooted = path.starts_with('/');
    let normalized = path
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect::<Vec<_>>()
        .join("/");
    if rooted {
        return root.join(format!("/{normalized}"));
    }
    if let [letter, b':', ..] = normalized.as_bytes()
        && letter.is_ascii_alphabetic()
    {
        // PurePosixPath gives WindowsPath a drive component followed by relative parts.
        let tail = normalized[2..].trim_start_matches('/');
        let same_drive = matches!(
            root.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(drive) if drive.eq_ignore_ascii_case(letter))
        );
        if same_drive {
            return root.join(tail);
        }
        return PathBuf::from(format!("{}{tail}", &normalized[..2]));
    }
    root.join(normalized)
}
