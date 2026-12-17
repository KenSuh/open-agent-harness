pub mod fetch;
mod frontmatter;
mod install;
#[cfg(any(target_os = "macos", windows))]
mod stage;
#[cfg(any(target_os = "macos", windows))]
pub mod update;
pub use install::{Installed, apply_install, post_install_notice, run_linked};

use crate::error::Coded;
use crate::fsx::skill_publish::Engine;
use crate::intent::python_repr;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::inventory::{path_spelling, real_path, same_path};

pub(super) const SHIPPED_CATALOG: &str =
    include_str!("../../../../src/oah/templates/toolkit/upstreams.json");
const UPSTREAM: &str = "UPSTREAM.json";
const MARKER: &str = ".oah-skill.json";
const KIT_MARK: &str = "open-agent-harness";

pub(super) fn cache_dir(state: &Path) -> PathBuf {
    state.join("toolkit").join("cache")
}

pub(super) fn published_item(root: &Path, name: &str) -> Option<PathBuf> {
    let item = root.join(name);
    item.join(UPSTREAM).is_file().then_some(item)
}

#[derive(Deserialize)]
struct Catalog {
    bundled: Vec<Bundled>,
    linked: Vec<Linked>,
    mcp: Vec<Mcp>,
}

#[derive(Deserialize)]
struct Bundled {
    name: String,
    repository: String,
    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
    #[serde(flatten)]
    pin: PinSource,
    commit: String,
    spdx: String,
    skills: Vec<String>,
    #[serde(default = "default_item")]
    default: bool,
    #[cfg(any(target_os = "macos", windows))]
    #[serde(default)]
    support: BTreeMap<String, Vec<String>>,
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
#[derive(Deserialize)]
struct PinSource {
    subpath: String,
    #[serde(rename = "ref")]
    reference: String,
    license_path: String,
    #[serde(default)]
    notice_paths: Vec<String>,
    #[serde(default)]
    include: Vec<String>,
}

fn default_item() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct Linked {
    pub name: String,
    pub source: String,
    pub version: String,
    pub license: String,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Step {
    Run { run: Vec<String> },
    Manual { manual: String },
}

impl Step {
    fn describe(&self) -> String {
        match self {
            Self::Run { run } => run.join(" "),
            Self::Manual { manual } => format!("(type in the tool) {manual}"),
        }
    }
}

#[derive(Deserialize)]
struct Mcp {
    name: String,
    package: String,
    version: String,
    templates: Vec<String>,
    source: String,
    license: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InstallTarget {
    Claude,
    Codex,
    #[default]
    Both,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InstallLevel {
    #[default]
    Project,
    User,
}

pub struct InstallRequest<'a> {
    pub names: &'a [&'a str],
    pub all: bool,
    /// Local source roots in precedence order (normally cache, then kit).
    pub source_dirs: &'a [&'a Path],
    pub target: InstallTarget,
    pub level: InstallLevel,
    pub project_root: &'a Path,
    pub home: &'a Path,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyAction {
    Install,
    Keep,
    Replace,
    Conflict,
}

#[derive(Debug)]
pub struct SkillCopy {
    pub item: String,
    pub skill: String,
    pub name: String,
    pub engine: Engine,
    pub dest: PathBuf,
    pub action: CopyAction,
    pub outside_project: bool,
    pub reason: String,
}

#[derive(Debug)]
pub struct InstallPlan {
    pub copies: Vec<SkillCopy>,
    pub linked: Vec<Linked>,
    /// In selection order. A missing local source means the upstream pin would be fetched.
    pub sources: Vec<(String, Option<PathBuf>)>,
    pub publication_home: PathBuf,
    commits: BTreeMap<String, String>,
    level: InstallLevel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallConsent {
    Unconfirmed,
    Granted,
    Declined,
}

#[derive(Debug)]
pub struct InstallError(&'static str, String);

impl InstallError {
    pub fn exit_code(&self) -> u8 {
        match self.0 {
            "OAH_SKILLS_IO"
            | "OAH_TOOLKIT_CATALOG_INVALID"
            | "OAH_SKILLS_TOOL_MISSING"
            | "OAH_SKILLS_FETCH_FAILED"
            | "OAH_SCRATCH_UNSAFE"
            | "OAH_GIT_MISSING"
            | "OAH_NOT_A_REPO" => 69,
            code if code.starts_with("OAH_STATE_") => 69,
            _ => 1,
        }
    }
}

impl Coded for InstallError {
    fn code(&self) -> &'static str {
        self.0
    }

    fn message(&self) -> String {
        self.1.clone()
    }
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.0, self.1)
    }
}

impl std::error::Error for InstallError {}

impl InstallPlan {
    pub fn conflicts(&self) -> impl Iterator<Item = &SkillCopy> {
        self.copies
            .iter()
            .filter(|copy| copy.action == CopyAction::Conflict)
    }

    pub fn needs_consent(&self) -> bool {
        self.copies.iter().any(|copy| copy.outside_project)
            || self
                .linked
                .iter()
                .flat_map(|entry| &entry.steps)
                .any(|step| matches!(step, Step::Run { .. }))
    }

    pub fn check_refusals(
        &self,
        dry_run: bool,
        consent: InstallConsent,
    ) -> Result<(), InstallError> {
        if self.conflicts().next().is_some() {
            return Err(InstallError(
                "OAH_SKILLS_INSTALL_CONFLICT",
                "nothing was written; resolve the conflicts above".into(),
            ));
        }
        if dry_run || !self.needs_consent() {
            return Ok(());
        }
        match consent {
            InstallConsent::Granted => Ok(()),
            InstallConsent::Declined => Err(InstallError(
                "OAH_SKILLS_DECLINED",
                "nothing was written".into(),
            )),
            InstallConsent::Unconfirmed => Err(InstallError(
                "OAH_SKILLS_CONSENT_REQUIRED",
                "This writes outside the project (user-level skill folders or a linked installer). Run the same command with --yes to agree.".into(),
            )),
        }
    }

    pub fn describe(&self) -> Vec<String> {
        let copies = self.copies.iter().map(|copy| {
            let action = match copy.action {
                CopyAction::Install => "install",
                CopyAction::Keep => "keep",
                CopyAction::Replace => "replace",
                CopyAction::Conflict => "conflict",
            };
            let where_ = if copy.outside_project {
                "outside the project"
            } else {
                "in the project"
            };
            let note = if copy.reason.is_empty() {
                String::new()
            } else {
                format!(" ({})", copy.reason)
            };
            let engine = match copy.engine {
                Engine::Claude => "claude",
                Engine::Codex => "codex",
            };
            format!(
                "{action:8} {}/{} -> {} [{engine}, {where_}]{note}",
                copy.item,
                copy.name,
                copy.dest.display()
            )
        });
        let sources = self.sources.iter().map(|(name, source)| {
            let location = source.as_ref().map_or_else(
                || "fetched from its upstream at the pinned commit".into(),
                |path| path.display().to_string(),
            );
            format!("source   {name}: {location}")
        });
        let linked = self.linked.iter().flat_map(|entry| {
            entry.steps.iter().map(|step| {
                let kind = if matches!(step, Step::Run { .. }) {
                    "run"
                } else {
                    "manual"
                };
                format!("{kind:8} {}: {}", entry.name, step.describe())
            })
        });
        copies.chain(sources).chain(linked).collect()
    }
}

/// Inspect local sources and destinations and describe the install without applying it.
pub fn plan_install(request: InstallRequest<'_>) -> Result<InstallPlan, InstallError> {
    shipped_catalog()?.plan_install(request)
}

fn shipped_catalog() -> Result<Catalog, InstallError> {
    serde_json::from_str(SHIPPED_CATALOG)
        .map_err(|error| InstallError("OAH_TOOLKIT_CATALOG_INVALID", error.to_string()))
}

impl Catalog {
    fn plan_install(&self, request: InstallRequest<'_>) -> Result<InstallPlan, InstallError> {
        let names: Vec<&str> = if request.all {
            if !request.names.is_empty() {
                return Err(InstallError(
                    "OAH_SKILLS_USAGE",
                    "give names or --all, not both".into(),
                ));
            }
            self.bundled
                .iter()
                .filter(|item| item.default)
                .map(|item| item.name.as_str())
                .collect()
        } else {
            request.names.to_vec()
        };
        if names.is_empty() {
            return Err(InstallError(
                "OAH_SKILLS_USAGE",
                "name a skill to install, or use --all; oah skills list shows them".into(),
            ));
        }
        let mut plan = InstallPlan {
            copies: Vec::new(),
            linked: Vec::new(),
            sources: Vec::new(),
            publication_home: path_spelling(request.home),
            commits: BTreeMap::new(),
            level: request.level,
        };
        let engines: &[Engine] = match request.target {
            InstallTarget::Claude => &[Engine::Claude],
            InstallTarget::Codex => &[Engine::Codex],
            InstallTarget::Both => &[Engine::Claude, Engine::Codex],
        };
        let project = request.level == InstallLevel::Project;
        let base = if project {
            request.project_root
        } else {
            request.home
        };
        let mut targets = None;
        for name in names {
            let Some(entry) = self.bundled.iter().find(|item| item.name == name) else {
                if let Some(linked) = self.linked.iter().find(|item| item.name == name) {
                    plan.linked.push(linked.clone());
                    continue;
                }
                let mut known: Vec<_> = self
                    .bundled
                    .iter()
                    .map(|item| item.name.as_str())
                    .chain(self.linked.iter().map(|item| item.name.as_str()))
                    .collect();
                known.sort_unstable();
                return Err(InstallError(
                    "OAH_SKILLS_UNKNOWN",
                    format!(
                        "{name} is not in the kit's toolkit; run oah skills list (known: {})",
                        known.join(", ")
                    ),
                ));
            };
            let source = request
                .source_dirs
                .iter()
                .find_map(|root| published_item(root, name))
                .map(|path| path_spelling(&path));
            let commit = match &source {
                Some(path) => upstream_commit(&path.join(UPSTREAM))
                    .map_err(|error| InstallError("OAH_TOOLKIT_CATALOG_INVALID", error))?,
                None => entry.commit.clone(),
            };
            plan.commits.insert(name.into(), commit.clone());
            let targets = targets.get_or_insert_with(|| {
                let repo = real_path(request.project_root);
                engines
                    .iter()
                    .map(|&engine| {
                        let folder =
                            path_spelling(&base.join(engine.skill_folder()).join("skills"));
                        let outside = !real_path(&folder)
                            .ancestors()
                            .any(|ancestor| same_path(ancestor, &repo));
                        (engine, folder, outside)
                    })
                    .collect::<Vec<_>>()
            });
            for (engine, folder, outside_project) in targets {
                for skill in &entry.skills {
                    let installed = if skill == "." {
                        name
                    } else {
                        skill.rsplit('/').next().unwrap_or(skill)
                    };
                    let dest = folder.join(installed);
                    let (action, reason) = match plan
                        .copies
                        .iter()
                        .rev()
                        .find(|copy| same_path(&copy.dest, &dest))
                    {
                        Some(previous) => (
                            CopyAction::Conflict,
                            format!("{} also installs a skill named {installed}", previous.item),
                        ),
                        None => classify(&dest, name, project, &commit),
                    };
                    plan.copies.push(SkillCopy {
                        item: name.into(),
                        skill: skill.clone(),
                        name: installed.into(),
                        engine: *engine,
                        dest,
                        action,
                        outside_project: *outside_project,
                        reason,
                    });
                }
            }
            if let Some((_, earlier)) = plan.sources.iter_mut().find(|(item, _)| item == name) {
                *earlier = source;
            } else {
                plan.sources.push((name.into(), source));
            }
        }
        Ok(plan)
    }
}

fn classify(dest: &Path, item: &str, project: bool, commit: &str) -> (CopyAction, String) {
    if !dest.exists() {
        return (CopyAction::Install, String::new());
    }
    let path = dest.join(MARKER);
    let marker = if path.is_file() {
        json_file(&path).ok()
    } else {
        None
    };
    classify_existing(marker.as_ref(), item, project, commit)
}

fn classify_existing(
    marker: Option<&Value>,
    item: &str,
    project: bool,
    commit: &str,
) -> (CopyAction, String) {
    use CopyAction::*;
    let Some(marker) = marker.filter(|marker| marker["kit"].as_str() == Some(KIT_MARK)) else {
        return (
            Conflict,
            "a folder oah did not install is already there; rename or remove it first".into(),
        );
    };
    if marker["item"].as_str() != Some(item) {
        let owner = match &marker["item"] {
            Value::String(text) => text.clone(),
            Value::Null => "None".into(),
            Value::Bool(true) => "True".into(),
            Value::Bool(false) => "False".into(),
            other => other.to_string(),
        };
        return (
            Conflict,
            format!("oah installed it from {owner}; uninstall that first"),
        );
    }
    if !project {
        return (Replace, String::new());
    }
    if marker["commit"].as_str() != Some(commit) {
        return (
            Conflict,
            "project copies are pins; run oah skills update --project to change this version"
                .into(),
        );
    }
    (
        Keep,
        "existing project pin is preserved; use oah skills update --project to update it".into(),
    )
}

#[derive(Serialize)]
pub struct Row {
    pub name: String,
    pub status: String,
    pub version: String,
    pub source: String,
    pub license: String,
    pub location: String,
}

pub fn list_rows(
    bundle: Option<&Path>,
    state: &Path,
    repo: &Path,
    home: &Path,
) -> io::Result<Vec<Row>> {
    let catalog: Catalog = serde_json::from_str(SHIPPED_CATALOG)?;
    let mut rows = Vec::new();
    let cache = super::inventory::path_spelling(&cache_dir(state));
    let bundle = bundle.map(super::inventory::path_spelling);
    for entry in &catalog.bundled {
        let bundled = bundle
            .as_deref()
            .and_then(|root| published_item(root, &entry.name));
        rows.push(item_row(entry, bundled.as_deref(), "bundled"));
        if let Some(cached) = published_item(&cache, &entry.name) {
            rows.push(item_row(entry, Some(&cached), "cached"));
        }
    }
    rows.extend(catalog.linked.into_iter().map(|entry| {
        let steps = entry.steps.iter().map(Step::describe);
        Row {
            name: entry.name,
            status: "linked".into(),
            version: entry.version,
            source: entry.source,
            license: entry.license,
            location: format!("install: {}", steps.collect::<Vec<_>>().join(" && ")),
        }
    }));
    rows.extend(catalog.mcp.into_iter().map(|entry| Row {
        name: entry.name,
        status: "mcp template (pinned)".into(),
        version: format!("{}@{}", entry.package, entry.version),
        source: entry.source,
        license: entry.license,
        location: format!("templates: {}", entry.templates.join(", ")),
    }));
    for (base, scope) in [(repo, "project"), (home, "global")] {
        for (engine, label) in [(Engine::Claude, "claude"), (Engine::Codex, "codex")] {
            let root = base.join(engine.skill_folder()).join("skills");
            if !root.is_dir() {
                continue;
            }
            let mut folders = fs::read_dir(&root)?
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()?;
            folders.sort_by_cached_key(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if cfg!(windows) {
                    name.to_lowercase()
                } else {
                    name.into_owned()
                }
            });
            for folder in folders {
                let name = folder.file_name().unwrap_or_default().to_string_lossy();
                if !name.starts_with('.') && folder.join("SKILL.md").is_file() {
                    rows.push(installed_row(&folder, &name, label, scope));
                }
            }
        }
    }
    Ok(rows)
}

fn short(version: &str) -> String {
    match version.chars().count() {
        0 => "-".into(),
        40 => version.chars().take(12).collect(),
        _ => version.into(),
    }
}

fn item_row(entry: &Bundled, folder: Option<&Path>, status: &str) -> Row {
    let (version, location) = match folder {
        None => (
            short(&entry.commit),
            "(fetched from upstream on install)".into(),
        ),
        Some(folder) => match upstream_commit(&folder.join(UPSTREAM)) {
            Ok(commit) => (short(&commit), folder.display().to_string()),
            Err(error) => (
                "-".into(),
                format!("(unreadable: OAH_TOOLKIT_CATALOG_INVALID: {error})"),
            ),
        },
    };
    Row {
        name: entry.name.clone(),
        status: status.into(),
        version,
        source: entry.repository.clone(),
        license: entry.spdx.clone(),
        location,
    }
}

fn string<'a>(record: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    record
        .get(key)
        .ok_or_else(|| format!("missing {}", python_repr(key)))?
        .as_str()
        .filter(|text| key == "subpath" || !text.is_empty())
        .ok_or_else(|| format!("{key} must be a non-empty string"))
}

fn strings<'a>(record: &'a Map<String, Value>, key: &str) -> Result<Vec<&'a str>, String> {
    let read = |items: &'a [Value]| {
        items
            .iter()
            .map(|entry| entry.as_str().filter(|text| !text.is_empty()))
            .collect::<Option<_>>()
    };
    match record.get(key) {
        None => Ok(Vec::new()),
        Some(value) => value
            .as_array()
            .and_then(|items| read(items))
            .ok_or_else(|| format!("{key} must be a list of strings")),
    }
}

fn full_commit(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn upstream_commit(path: &Path) -> Result<String, String> {
    let value =
        json_file(path).map_err(|error| format!("{}: cannot be read ({error})", path.display()))?;
    upstream_commit_from(&value).map_err(|error| format!("{}: {error}", path.display()))
}

fn upstream_commit_from(value: &Value) -> Result<String, String> {
    let record = value.as_object().ok_or("expected a JSON object")?;
    for key in [
        "name",
        "repository",
        "subpath",
        "ref",
        "commit",
        "spdx",
        "license_path",
        "license_file",
        "license_sha256",
    ] {
        string(record, key)?;
    }
    let mut paths = vec![string(record, "license_file")?];
    for key in ["notice_files", "executables"] {
        paths.extend(strings(record, key)?);
    }
    let files = record
        .get("files")
        .and_then(Value::as_object)
        .filter(|files| {
            files
                .values()
                .all(|value| value.as_str().is_some_and(full_commit))
        })
        .ok_or("files must map each path to its git blob id")?;
    string(record, "fetched")?;
    strings(record, "include")?;
    let commit = string(record, "commit")?;
    if !full_commit(commit) {
        return Err("commit must be a full 40-character commit id".into());
    }
    for name in paths.into_iter().chain(files.keys().map(String::as_str)) {
        if name.contains(['\\', ':']) || name.split('/').any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(format!(
                "{} must be a relative path inside the item",
                python_repr(name)
            ));
        }
    }
    Ok(commit.into())
}

fn json_file(path: &Path) -> io::Result<Value> {
    let text = fs::read_to_string(path)?
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    serde_json::from_str(&text).map_err(|error| {
        let problem = match error
            .to_string()
            .split(" at line ")
            .next()
            .unwrap_or_default()
        {
            "key must be a string" => "Expecting property name enclosed in double quotes",
            "expected value" | "EOF while parsing a value" => "Expecting value",
            "expected `:`" => "Expecting ':' delimiter",
            "expected `,` or `}`" | "expected `,` or `]`" => "Expecting ',' delimiter",
            "trailing characters" => "Extra data",
            _ => return io::Error::new(io::ErrorKind::InvalidData, error),
        };
        let row = error.line().max(1);
        let head: usize = text
            .split_inclusive('\n')
            .take(row - 1)
            .map(|line| line.chars().count())
            .sum();
        let line = text.split('\n').nth(row - 1).unwrap_or_default();
        let offset = if error.is_eof() {
            error.column()
        } else {
            error.column().saturating_sub(1)
        };
        let column = line
            .char_indices()
            .take_while(|(index, _)| *index < offset)
            .count();
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{problem}: line {row} column {} (char {})",
                column + 1,
                head + column
            ),
        )
    })
}

fn metadata_at(path: &Path) -> Result<Option<Map<String, Value>>, String> {
    match json_file(path) {
        Ok(Value::Object(record)) => Ok(Some(record)),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "{}: unreadable ({error}); reinstall the skill with oah skills install",
            path.display()
        )),
    }
}

fn installed_row(folder: &Path, name: &str, engine: &str, scope: &str) -> Row {
    let location = folder.display().to_string();
    match installed_metadata(folder) {
        Ok((skill, origin)) => Row {
            name: skill.name,
            status: format!("installed ({engine} {scope}, {origin})"),
            version: short(skill.version.as_deref().unwrap_or_default()),
            source: skill.source.unwrap_or_else(|| "-".into()),
            license: skill.license.unwrap_or_else(|| "-".into()),
            location,
        },
        Err(error) => Row {
            name: name.into(),
            status: format!("installed ({engine} {scope}, unreadable)"),
            version: "-".into(),
            source: "-".into(),
            license: "-".into(),
            location: format!("{location}: OAH_SKILL_INVALID: {error}"),
        },
    }
}

fn installed_metadata(folder: &Path) -> Result<(frontmatter::Metadata, &'static str), String> {
    let path = folder.join("SKILL.md");
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("{}: cannot be read ({error})", path.display()))?;
    let mut skill = frontmatter::metadata(&text, &path.display().to_string())?;
    let mut record = metadata_at(&folder.join(MARKER))?;
    let managed = record
        .as_ref()
        .and_then(|marker| marker.get("kit"))
        .and_then(Value::as_str)
        == Some(KIT_MARK);
    if record.is_none() {
        for ancestor in folder.ancestors().take(5) {
            record = metadata_at(&ancestor.join(UPSTREAM))?;
            if record.is_some() {
                break;
            }
        }
    }
    if let Some(record) = record {
        skill.version = frontmatter::text(record.get("commit")).or(skill.version);
        skill.source = frontmatter::text(record.get("repository"));
        skill.license = frontmatter::text(record.get("spdx")).or(skill.license);
    }
    Ok((skill, if managed { "oah" } else { "other" }))
}
