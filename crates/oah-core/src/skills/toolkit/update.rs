mod checks;
mod registry;
#[cfg(all(test, target_os = "macos"))]
mod tests;

use super::install::{
    io_error,
    publication::{
        CopyBuild, Lease, build_copy, bytes, open_or_create, project_lock, root_and_missing,
        take_lease, user_lock, verify_lease, verify_locks,
    },
};
use super::{
    Bundled, Catalog, InstallConsent, InstallError, KIT_MARK, MARKER, UPSTREAM, cache_dir, fetch,
    path_spelling, shipped_catalog, stage,
};
use crate::Coded;
use crate::config::ProjectConfig;
use crate::fsx::LockOptions;
use crate::fsx::scratch::{ScratchDirectory, create_eval};
use crate::fsx::skill_publish::toolkit::{Payload, Root, Tree};
use crate::fsx::skill_publish::{BoundFile, BoundFolder, PublishError, SkillLeaf};
use crate::lease_document::with_lease_status_entries;
use crate::paths::{Env, Project};
use crate::review::json::pretty_bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

const STATE: &str = "updates.json";
const LOG: &str = "updates.jsonl";
const CATALOG: &str = "crates/oah-core/templates/toolkit/upstreams.json";
const CATALOG_NAME: &str = "upstreams.json";

#[derive(Debug)]
pub struct Settings {
    pub auto_update: bool,
    pub interval_days: i64,
    pub pins: Vec<String>,
    pub size_jump_ratio: f64,
    pub size_jump_min_bytes: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_update: true,
            interval_days: 1,
            pins: Vec::new(),
            size_jump_ratio: 2.0,
            size_jump_min_bytes: 262_144,
        }
    }
}

impl Settings {
    pub fn read(project: &Project) -> Result<Self, InstallError> {
        let path = project.config_file();
        let config = ProjectConfig::read(&path)
            .map_err(|error| InstallError(error.code(), error.message().into()))?;
        let settings = &config.effective().skills;
        let values = config.file().values();
        let get = |name| values.get_path(&["skills", name]);
        let invalid = |message: &str| InstallError("OAH_CONFIG_INVALID", message.into());
        let defaults = Self::default();
        let pins = match get("pins") {
            None => defaults.pins,
            Some(pins) => pins
                .as_array()
                .and_then(|names| names.iter().map(|entry| entry.as_str().map(str::to_owned)).collect())
                .ok_or_else(|| invalid("skills.pins must be an array of item names, such as [\"ponytail\"]; oah skills list shows the names"))?,
        };
        let size_jump_ratio = match get("size_jump_ratio") {
            None => defaults.size_jump_ratio,
            Some(value) => value
                .as_float()
                .or_else(|| value.as_integer().map(|n| n as f64))
                .ok_or_else(|| invalid("skills.size_jump_ratio must be a number"))?,
        };
        let size_jump_min_bytes = match get("size_jump_min_bytes") {
            None => defaults.size_jump_min_bytes,
            Some(value) => value
                .as_integer()
                .ok_or_else(|| invalid("skills.size_jump_min_bytes must be an integer"))?,
        };
        let settings = Self {
            auto_update: settings.auto_update,
            interval_days: settings.update_interval_days,
            pins,
            size_jump_ratio,
            size_jump_min_bytes,
        };
        settings.validate()?;
        Ok(settings)
    }

    fn validate(&self) -> Result<(), InstallError> {
        if self.interval_days <= 0 {
            return Err(InstallError("OAH_CONFIG_INVALID", "skills.update_interval_days must be above 0; set auto_update = false to turn the check off".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Current,
    Available,
    Blocked,
    Advanced,
    Seeded,
    RolledBack,
    Failed,
    Deferred,
    Pinned,
    Notice,
    #[serde(rename = "unused(offline)")]
    Offline,
    #[serde(rename = "unused(registry error)")]
    RegistryError,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Available => "available",
            Self::Blocked => "blocked",
            Self::Advanced => "advanced",
            Self::Seeded => "seeded",
            Self::RolledBack => "rolled-back",
            Self::Failed => "failed",
            Self::Deferred => "deferred",
            Self::Pinned => "pinned",
            Self::Notice => "notice",
            Self::Offline => "unused(offline)",
            Self::RegistryError => "unused(registry error)",
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct DiffSummary {
    pub files_changed: usize,
    pub added: usize,
    pub removed: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum UpdateDetail {
    Skill {
        destination: String,
        old_commit: String,
        new_commit: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        diff: Option<DiffSummary>,
    },
    Mcp {
        kind: &'static str,
        old_version: String,
        new_version: String,
    },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct UpdateResult {
    pub item: String,
    pub status: Status,
    pub reasons: Vec<String>,
    #[serde(flatten)]
    pub detail: UpdateDetail,
}

fn short(commit: &str) -> &str {
    if commit.is_empty() {
        "-"
    } else {
        commit.get(..12).unwrap_or(commit)
    }
}

impl fmt::Display for UpdateResult {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let status = self.status.label();
        match &self.detail {
            UpdateDetail::Skill {
                destination,
                old_commit,
                new_commit,
                diff,
            } => {
                write!(out, "{status:11} {}", self.item)?;
                if !old_commit.is_empty() || !new_commit.is_empty() {
                    write!(out, " {} -> {}", short(old_commit), short(new_commit))?;
                }
                if !destination.is_empty() {
                    write!(out, " at {destination}")?;
                }
                if let Some(diff) = diff {
                    write!(
                        out,
                        " ({} files changed, +{} -{} lines)",
                        diff.files_changed, diff.added, diff.removed
                    )?;
                }
            }
            UpdateDetail::Mcp {
                old_version,
                new_version,
                ..
            } if self.status == Status::Notice => {
                write!(
                    out,
                    "OAH_MCP_UPDATE_AVAILABLE {} {old_version} -> {new_version}",
                    self.item
                )?;
            }
            UpdateDetail::Mcp { old_version, .. } => {
                write!(
                    out,
                    "{status:11} {} {old_version} (MCP template pin)",
                    self.item
                )?;
            }
        }
        for reason in &self.reasons {
            write!(out, "\n            - {reason}")?;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Scheduled {
    Disabled,
    NotDue,
    Deferred(Vec<String>),
    Busy,
    Ran(Vec<UpdateResult>),
}

impl Scheduled {
    pub fn notice(&self) -> Option<String> {
        match self {
            Self::Ran(results) => {
                let items = results
                    .iter()
                    .filter(|r| matches!(r.detail, UpdateDetail::Skill { .. }))
                    .count();
                let pins = results.len() - items;
                let changed: Vec<_> = results
                    .iter()
                    .filter(|r| r.status != Status::Current)
                    .collect();
                let mut text = format!("OAH_SKILLS_AUTO_UPDATE kit cache checked {items} items");
                if pins != 0 {
                    text.push_str(&format!(" and {pins} MCP pins"));
                }
                text.push_str(&format!(", {} changed, held back or noted", changed.len()));
                for result in changed {
                    text.push('\n');
                    text.push_str(&result.to_string());
                }
                Some(text)
            }
            Self::Deferred(holders) => Some(format!(
                "OAH_SKILLS_AUTO_UPDATE deferred: {}; it runs once no lease is active",
                waiting(holders),
            )),
            Self::Disabled | Self::NotDue | Self::Busy => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CopyScope {
    Project,
    Global,
    Vendored,
}

impl CopyScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
            Self::Vendored => "vendored",
        }
    }
}

pub struct CopyUpdate {
    pub results: Vec<UpdateResult>,
    pub released_scope: Option<Vec<String>>,
    pub nothing_installed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Check,
    Manual,
    Automatic,
}

pub struct Cache<'a> {
    env: &'a Env,
    state: PathBuf,
    display_state: &'a Path,
    home: &'a Path,
    bundle: Option<PathBuf>,
    checkout: Option<&'a Path>,
    lock_options: LockOptions,
}

impl<'a> Cache<'a> {
    pub fn new(env: &'a Env, state: &'a Path, home: &'a Path, bundle: Option<&'a Path>) -> Self {
        Self {
            env,
            state: env.cwd().join(state),
            display_state: state,
            home,
            bundle: bundle.map(Path::to_owned),
            checkout: None,
            lock_options: LockOptions::default(),
        }
    }

    pub fn local_checkout(mut self, project: &'a Project, executable: &Path) -> Self {
        if inside_checkout(executable, &project.root) && project.root.join(CATALOG).is_file() {
            self.checkout = Some(&project.root);
            if self.bundle.is_none() && self.env.non_empty("OAH_KIT_DIR").is_none() {
                let skills = project.root.join("skills");
                self.bundle = skills.is_dir().then_some(skills);
            }
        }
        self
    }

    fn catalog(&self) -> Result<Catalog, InstallError> {
        match self.checkout {
            Some(project) => LocalCatalog::read(project).map(|catalog| catalog.parsed),
            None => shipped_catalog(),
        }
    }

    pub fn refresh_cache(
        &self,
        settings: &Settings,
        now: DateTime<Utc>,
        check_only: bool,
    ) -> Result<Vec<UpdateResult>, InstallError> {
        settings.validate()?;
        let catalog = self.catalog()?;
        registry::live(self.env, |query| {
            self.refresh(
                &catalog,
                settings,
                now,
                if check_only { Run::Check } else { Run::Manual },
                query,
            )
        })
        .map_err(Stop::manual_error)
    }

    pub fn scheduled_update(
        &self,
        settings: &Settings,
        now: DateTime<Utc>,
    ) -> Result<Scheduled, InstallError> {
        settings.validate()?;
        let catalog = self.catalog()?;
        registry::live(self.env, |query| {
            self.scheduled(&catalog, settings, now, query)
        })
    }

    fn scheduled(
        &self,
        catalog: &Catalog,
        settings: &Settings,
        now: DateTime<Utc>,
        registry: impl FnMut(&str) -> registry::Answer,
    ) -> Result<Scheduled, InstallError> {
        if !settings.auto_update {
            return Ok(Scheduled::Disabled);
        }
        if !due(&read_state(&self.state)?, now, settings) {
            return Ok(Scheduled::NotDue);
        }
        match self.refresh(catalog, settings, now, Run::Automatic, registry) {
            Ok(results) => Ok(Scheduled::Ran(results)),
            Err(Stop::NotDue) => Ok(Scheduled::NotDue),
            Err(Stop::Leases(holders)) => Ok(Scheduled::Deferred(holders)),
            Err(Stop::Error(error))
                if matches!(
                    error.0,
                    "OAH_STATE_LOCK_TIMEOUT" | "OAH_SKILLS_PUBLISH_BUSY"
                ) =>
            {
                Ok(Scheduled::Busy)
            }
            Err(stop) => Err(stop.manual_error()),
        }
    }

    fn refresh(
        &self,
        catalog: &Catalog,
        settings: &Settings,
        now: DateTime<Utc>,
        run: Run,
        mut registry: impl FnMut(&str) -> registry::Answer,
    ) -> Result<Vec<UpdateResult>, Stop> {
        if run == Run::Automatic {
            self.check_idle()?;
        }
        let initial_state = read_state(&self.state)?;
        let (root, mut parents) = root_and_missing(&self.state)?;
        parents.extend(["toolkit", "cache"]);
        let snapshot = || {
            catalog
                .bundled
                .iter()
                .map(|item| Destination::capture(self, &root, &parents, item))
                .collect::<Result<Vec<_>, _>>()
        };
        let guard = PublicationGuard::Cache {
            initial: &initial_state,
            automatic: run == Run::Automatic,
            now,
            settings,
        };
        let inputs = self.guard(run, guard, snapshot)?;
        let mut prepared = self.prepare_all(&inputs, settings, now, run)?;
        let notices: Vec<_> = catalog
            .mcp
            .iter()
            .map(|entry| registry::check(entry, &mut registry))
            .collect();
        if run != Run::Check {
            self.guard(run, guard, || {
                if snapshot().is_ok_and(|current| current == inputs) {
                    for copy in &mut prepared {
                        copy.publish(&root);
                    }
                    let mut toolkit =
                        BoundFolder::open(&self.state, "toolkit").map_err(io_error)?;
                    let why = if run == Run::Automatic {
                        "automatic"
                    } else {
                        "update"
                    };
                    let results: Vec<_> = prepared
                        .iter()
                        .map(|copy| &copy.result)
                        .chain(&notices)
                        .collect();
                    record_run(&mut toolkit, &self.state, now, &results, why)
                } else {
                    defer_publication(&mut prepared);
                    Ok(())
                }
            })?;
        }
        Ok(prepared
            .into_iter()
            .map(|copy| copy.result)
            .chain(notices)
            .collect())
    }

    fn check_idle(&self) -> Result<(), Stop> {
        let active = with_lease_status_entries(
            &self.state,
            || Utc::now().to_rfc3339(),
            |_, entries| {
                entries
                    .iter()
                    .filter(|entry| !entry.stale)
                    .map(|entry| String::from_utf8_lossy(&entry.record.task).into_owned())
                    .collect::<Vec<_>>()
            },
        )
        .map_err(io_error)?;
        if active.is_empty() {
            Ok(())
        } else {
            Err(Stop::Leases(active))
        }
    }

    fn guard<T>(
        &self,
        run: Run,
        publication: PublicationGuard<'_>,
        action: impl FnOnce() -> Result<T, InstallError>,
    ) -> Result<T, Stop> {
        if run == Run::Check {
            return Ok(action()?);
        }
        let state = open_or_create(&self.state)?;
        let guard = project_lock(&self.state, self.lock_options)?;
        if !matches!(publication, PublicationGuard::Leased(_)) {
            self.check_idle()?;
        }
        if let PublicationGuard::Cache {
            initial,
            automatic: true,
            now,
            settings,
        } = publication
        {
            let current = read_state(&self.state)?;
            if &current != initial || !due(&current, now, settings) {
                return Err(Stop::NotDue);
            }
        }
        let home = Root::open(self.home)
            .and_then(|root| root.ensure(&[".oah"]))
            .map_err(io_error)?;
        let home_state = self.home.join(".oah");
        let user = user_lock(&home_state, self.lock_options)?;
        verify_locks(&guard, &self.state, &user, &home_state)?;
        if let PublicationGuard::Leased(lease) = publication {
            verify_lease(&self.state, lease)?;
        }
        state
            .check()
            .and_then(|()| home.check())
            .map_err(io_error)?;
        Ok(action()?)
    }

    pub fn update_copies(
        &self,
        project: &Project,
        settings: &Settings,
        now: DateTime<Utc>,
        level: CopyScope,
        check_only: bool,
        confirm: impl FnOnce(&str) -> InstallConsent,
    ) -> Result<CopyUpdate, InstallError> {
        settings.validate()?;
        let local = if level == CopyScope::Vendored {
            let checkout = self.checkout.ok_or_else(not_kit)?;
            let expected = project.root.join("skills");
            let kit = self.bundle.as_ref().map(|path| self.env.cwd().join(path));
            if kit.as_ref().and_then(|path| path.canonicalize().ok())
                != expected.canonicalize().ok()
                || kit.is_none()
                || !inside_checkout(&expected, &project.root)
            {
                return Err(not_kit());
            }
            Some(LocalCatalog::read(checkout)?)
        } else {
            None
        };
        let catalog = if let Some(local) = &local {
            &local.parsed
        } else {
            &self.catalog()?
        };
        let base = match level {
            CopyScope::Project => project.root.clone(),
            CopyScope::Global => self.home.to_owned(),
            CopyScope::Vendored => project.root.join("skills"),
        };
        let root = Root::open(&base).map_err(|error| {
            if level == CopyScope::Vendored {
                not_kit()
            } else {
                io_error(error)
            }
        })?;
        let snapshot = || match level {
            CopyScope::Project | CopyScope::Global => installed_destinations(catalog, &base, &root),
            CopyScope::Vendored => vendored_destinations(catalog, &base, &root),
        };
        let inputs = snapshot()?;
        if inputs.is_empty() && level != CopyScope::Vendored {
            return Ok(CopyUpdate {
                results: vec![],
                released_scope: None,
                nothing_installed: true,
            });
        }
        let run = if check_only { Run::Check } else { Run::Manual };
        let note = format!("oah skills update --{}", level.label());
        let lease = if check_only {
            None
        } else {
            let scope = match level {
                CopyScope::Global => {
                    consent("This updates your user-level skill folders.", confirm)?;
                    None
                }
                CopyScope::Project => Some([".claude/skills", ".agents/skills"]),
                CopyScope::Vendored => {
                    consent(
                        "This updates the kit's skills and upstream catalog.",
                        confirm,
                    )?;
                    Some(["skills", CATALOG])
                }
            };
            scope
                .map(|scope| take_lease(self.env, &scope.map(str::to_owned), &note))
                .transpose()?
        };
        let guard = lease
            .as_ref()
            .map_or(PublicationGuard::Idle, PublicationGuard::Leased);
        let result = (|| {
            let same = || {
                snapshot().is_ok_and(|current| current == inputs)
                    && local.as_ref().is_none_or(LocalCatalog::unchanged)
            };
            if !self.guard(run, guard, || Ok(same()))? {
                return Ok(inputs
                    .iter()
                    .map(|input| {
                        input.result(
                            Status::Deferred,
                            "",
                            None,
                            vec![
                                "baseline changed before preparation; run the update again".into(),
                            ],
                        )
                    })
                    .collect());
            }
            let mut prepared = self.prepare_all(&inputs, settings, now, run)?;
            let notices = if local.is_some() {
                registry::live(self.env, |mut query| {
                    catalog
                        .mcp
                        .iter()
                        .map(|entry| registry::check(entry, &mut query))
                        .collect::<Vec<_>>()
                })
            } else {
                Vec::new()
            };
            if !check_only {
                self.guard(run, guard, || {
                    let publishing_catalog = local
                        .as_ref()
                        .filter(|_| prepared.iter().any(|copy| copy.payload.is_some()));
                    let catalog_before =
                        publishing_catalog.and_then(|catalog| catalog.hold().ok().flatten());
                    if !same()
                        || publishing_catalog.is_some_and(|catalog| {
                            catalog_before
                                .as_ref()
                                .is_none_or(|file| file.bytes() != catalog.original)
                        })
                    {
                        defer_publication(&mut prepared);
                        return Ok(());
                    }
                    for copy in &mut prepared {
                        copy.publish(&root);
                    }
                    if let Some((catalog, before)) = local.as_ref().zip(catalog_before) {
                        catalog.advance(before, prepared.iter().map(|copy| &copy.result))?;
                    }
                    Ok(())
                })?;
            }
            Ok::<_, Stop>(
                prepared
                    .into_iter()
                    .map(|copy| copy.result)
                    .chain(notices)
                    .collect(),
            )
        })();
        let release = lease.map(|lease| lease.release(self.env, &format!("{note} finished")));
        let results = result.map_err(Stop::manual_error)?;
        let released_scope = release.transpose()?;
        Ok(CopyUpdate {
            results,
            released_scope,
            nothing_installed: false,
        })
    }

    pub fn log_copy_update(
        &self,
        level: CopyScope,
        now: DateTime<Utc>,
        results: &[UpdateResult],
    ) -> Result<(), InstallError> {
        if results
            .iter()
            .all(|result| result.status == Status::Current)
        {
            return Ok(());
        }
        let _state = open_or_create(&self.state)?;
        let _guard = project_lock(&self.state, self.lock_options)?;
        let mut toolkit = BoundFolder::open(&self.state, "toolkit").map_err(io_error)?;
        log_results(
            &mut toolkit,
            &self.state,
            now,
            results.iter(),
            &format!("update --{}", level.label()),
        )
    }

    fn prepare_all<'b, 'c>(
        &self,
        inputs: &'b [Destination<'c>],
        settings: &Settings,
        now: DateTime<Utc>,
        run: Run,
    ) -> Result<Vec<Prepared<'b, 'c>>, InstallError> {
        let scratch = create_eval(self.env, "oah-update-").map_err(|error| {
            InstallError(
                "OAH_SCRATCH_UNSAFE",
                format!(
                    "cannot use the private scratch folder {}: {}",
                    error.path().display(),
                    error.detail()
                ),
            )
        })?;
        let mut indices = BTreeMap::new();
        let mut groups: Vec<Vec<&Destination<'_>>> = Vec::new();
        for input in inputs {
            let count = groups.len();
            let index = *indices.entry(&input.item.name).or_insert(count);
            if index == count {
                groups.push(Vec::new());
            }
            groups[index].push(input);
        }
        let mut results = Vec::new();
        for (number, group) in groups.into_iter().enumerate() {
            let workspace = number.to_string();
            self.prepare_group(
                group,
                settings,
                now,
                run,
                (&scratch, &workspace),
                &mut results,
            )?;
        }
        Ok(results)
    }

    fn prepare_group<'b, 'c>(
        &self,
        group: Vec<&'b Destination<'c>>,
        settings: &Settings,
        now: DateTime<Utc>,
        run: Run,
        (scratch, workspace): (&ScratchDirectory, &str),
        results: &mut Vec<Prepared<'b, 'c>>,
    ) -> Result<(), InstallError> {
        let item = group[0].item;
        let work = scratch.environment_path().join(workspace);
        let pinned = if item.name == "unlazy" {
            Some("unlazy is pinned by the gates lane and never updated here")
        } else if settings.pins.contains(&item.name) {
            Some("held by [skills] pins in .oah/config.toml; remove it there to update")
        } else {
            None
        };
        if let Some(reason) = pinned {
            results.extend(group.into_iter().map(|input| Prepared {
                input,
                result: input.result(Status::Pinned, input.commit(), None, vec![reason.into()]),
                payload: None,
            }));
            return Ok(());
        }
        let fetch = |reference, folder| {
            fetch::fetch(
                self.env,
                &item.repository,
                reference,
                &work.join(folder),
                fetch::FetchOptions::default(),
            )
            .map_err(|error| InstallError(error.code(), error.message()))
        };
        let baseline = || {
            stage::validate_pin(item)?;
            let tracked = fetch(&item.pin.reference, "fetch")?;
            let pin = if group.iter().any(|input| input.record.is_none()) {
                let pin = fetch(&item.commit, "pin-fetch")?;
                let payload = stage::stage_item(item, &pin, now.date_naive())?;
                let record = receipt(&payload, &work.join("pin"))?.expect("staged pin");
                Some((payload, record))
            } else {
                None
            };
            Ok::<_, InstallError>((tracked, pin))
        };
        let (tracked, pin) = match baseline() {
            Ok(value) => value,
            Err(error) => {
                results.extend(group.into_iter().map(|input| Prepared {
                    input,
                    result: input.result(Status::Failed, "", None, vec![error.to_string()]),
                    payload: None,
                }));
                return Ok(());
            }
        };
        let new = tracked.commit();
        let stale: Vec<_> = group
            .into_iter()
            .filter(|input| {
                if input.commit() == new && input.saved.present() {
                    results.push(Prepared {
                        input,
                        result: input.result(Status::Current, new, None, vec![]),
                        payload: None,
                    });
                    false
                } else {
                    true
                }
            })
            .collect();
        if stale.is_empty() {
            return Ok(());
        }
        let staged = match stage::stage_tracked(item, &tracked, now.date_naive()) {
            Ok(staged) => staged,
            Err(error) => {
                let reason = if error.1.contains(" reads as ") {
                    format!("license changed: {error}")
                } else {
                    error.to_string()
                };
                results.extend(
                    stale
                        .into_iter()
                        .map(|input| input.blocked(run, new, None, vec![reason.clone()])),
                );
                return Ok(());
            }
        };
        let privacy = checks::privacy(self.env, &staged, scratch, workspace);
        for (index, input) in stale.into_iter().enumerate() {
            let display = work.join(format!("new-{index}"));
            let installed = if let Some(skill) = &input.skill {
                if !item.skills.contains(skill) {
                    return Err(InstallError(
                        "OAH_SKILLS_BUNDLE_BROKEN",
                        format!(
                            "{} is no longer a skill of {}; reinstall with oah skills install",
                            skill, item.name
                        ),
                    ));
                }
                Some(build_copy(
                    (skill, &display),
                    item,
                    &work.join("staged"),
                    &staged,
                    new,
                    &stamp(now),
                    CopyBuild::Update,
                )?)
            } else {
                None
            };
            let before = input
                .record
                .as_ref()
                .map(|record| (input.payload(), record))
                .or_else(|| pin.as_ref().map(|(payload, record)| (payload, record)))
                .expect("captured or fetched baseline");
            let check = checks::inspect(
                item,
                before,
                installed.as_ref().unwrap_or(&staged),
                settings,
                &display,
                installed.is_some(),
                privacy.clone(),
            );
            if !check.reasons.is_empty() {
                results.push(input.blocked(run, new, Some(check.diff), check.reasons));
                continue;
            }
            let (status, reasons, payload) = if run == Run::Check {
                let reasons = if input.saved.present() {
                    vec![]
                } else {
                    vec!["not in cache yet; the next update copies it there".into()]
                };
                (Status::Available, reasons, None)
            } else {
                let status = if !input.saved.present() && input.commit() == new {
                    Status::Seeded
                } else {
                    Status::Advanced
                };
                (
                    status,
                    vec![],
                    Some(installed.unwrap_or_else(|| staged.clone())),
                )
            };
            results.push(Prepared {
                input,
                result: input.result(status, new, Some(check.diff), reasons),
                payload,
            });
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum PublicationGuard<'a> {
    Idle,
    Leased(&'a Lease),
    Cache {
        initial: &'a Value,
        automatic: bool,
        now: DateTime<Utc>,
        settings: &'a Settings,
    },
}

struct Destination<'a> {
    item: &'a Bundled,
    path: PathBuf,
    parents: Vec<String>,
    leaf: SkillLeaf,
    saved: Tree,
    bundled: Option<Tree>,
    record: Option<Value>,
    skill: Option<String>,
}

impl PartialEq for Destination<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && self.saved == other.saved && self.bundled == other.bundled
    }
}

impl<'a> Destination<'a> {
    fn capture(
        cache: &Cache<'_>,
        root: &Root,
        parents: &[&str],
        item: &'a Bundled,
    ) -> Result<Self, InstallError> {
        let leaf = SkillLeaf::new(&item.name).map_err(io_error)?;
        let path = cache_dir(cache.display_state).join(&item.name);
        let saved = root.capture(parents, &leaf).map_err(io_error)?;
        let mut bundled = None;
        let mut record = receipt(&saved.payload, &path)?;
        if record.is_none()
            && let Some(bundle) = &cache.bundle
        {
            let bundle = cache.env.cwd().join(bundle);
            if bundle.is_dir() {
                let source = Root::open(&bundle)
                    .and_then(|root| root.capture(&[], &leaf))
                    .map_err(io_error)?;
                record = receipt(&source.payload, &bundle.join(&item.name))?;
                if record.is_some() {
                    bundled = Some(source);
                }
            }
        }
        Ok(Self {
            item,
            path,
            parents: parents.iter().map(|part| (*part).to_owned()).collect(),
            leaf,
            saved,
            bundled,
            record,
            skill: None,
        })
    }

    fn commit(&self) -> &str {
        self.record
            .as_ref()
            .and_then(|record| record["commit"].as_str())
            .unwrap_or(&self.item.commit)
    }

    fn payload(&self) -> &Payload {
        &self.bundled.as_ref().unwrap_or(&self.saved).payload
    }

    fn result(
        &self,
        status: Status,
        new: &str,
        diff: Option<DiffSummary>,
        reasons: Vec<String>,
    ) -> UpdateResult {
        UpdateResult {
            item: self.item.name.clone(),
            status,
            reasons,
            detail: UpdateDetail::Skill {
                destination: self.path.display().to_string(),
                old_commit: self.commit().into(),
                new_commit: new.into(),
                diff,
            },
        }
    }

    fn blocked(
        &self,
        run: Run,
        new: &str,
        diff: Option<DiffSummary>,
        mut reasons: Vec<String>,
    ) -> Prepared<'_, 'a> {
        let status = if run == Run::Check {
            Status::Blocked
        } else {
            reasons.push(format!("kept {}", short(self.commit())));
            Status::RolledBack
        };
        Prepared {
            input: self,
            result: self.result(status, new, diff, reasons),
            payload: None,
        }
    }
}

struct Prepared<'b, 'a> {
    input: &'b Destination<'a>,
    result: UpdateResult,
    payload: Option<Payload>,
}

impl Prepared<'_, '_> {
    fn publish(&mut self, root: &Root) {
        let Some(payload) = self.payload.take() else {
            return;
        };
        let input = self.input;
        let parents: Vec<_> = input.parents.iter().map(String::as_str).collect();
        if let Err(error) = root.publish(&parents, &input.leaf, &input.saved, &payload) {
            self.result.status = Status::RolledBack;
            self.result.reasons = vec![
                format!("could not replace the copy: {error}"),
                if matches!(
                    error,
                    PublishError::Recovery { .. } | PublishError::MovedUnverified { .. }
                ) {
                    "inspect the retained recovery copy before retrying".into()
                } else {
                    format!("restored {}", short(input.commit()))
                },
            ];
        }
    }
}

fn defer_publication(prepared: &mut [Prepared<'_, '_>]) {
    for copy in prepared {
        if copy.result.status == Status::Current || copy.payload.is_some() {
            copy.result.status = Status::Deferred;
            copy.result.reasons = vec![
                "destination or baseline changed during preparation; run the update again".into(),
            ];
        }
    }
}

fn installed_destinations<'a>(
    catalog: &'a Catalog,
    base: &Path,
    root: &Root,
) -> Result<Vec<Destination<'a>>, InstallError> {
    let mut result = Vec::new();
    for engine in [".claude", ".agents"] {
        let parents = [engine, "skills"];
        let folder = base.join(engine).join("skills");
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io_error(error)),
        };
        let mut entries = entries.collect::<Result<Vec<_>, _>>().map_err(io_error)?;
        entries.sort_by_cached_key(|entry| {
            let name = entry.file_name();
            if cfg!(windows) {
                name.to_string_lossy().to_lowercase().into()
            } else {
                name
            }
        });
        for entry in entries {
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| !name.starts_with('.')) else {
                continue;
            };
            let path = path_spelling(&entry.path());
            if !path.join("SKILL.md").is_file() {
                continue;
            }
            let marker = path.join(MARKER);
            if !marker.is_file() {
                continue;
            }
            let held = BoundFolder::open(&folder, name)
                .and_then(|folder| folder.read(MARKER))
                .map_err(io_error)?;
            let hinted = held
                .as_ref()
                .and_then(|file| serde_json::from_slice::<Value>(file.bytes()).ok());
            let Some((item, _)) = installed_marker(catalog, hinted.as_ref()) else {
                continue;
            };
            let leaf = SkillLeaf::new(name).map_err(io_error)?;
            let saved = root.capture(&parents, &leaf).map_err(io_error)?;
            let record =
                bytes(&saved.payload, MARKER).and_then(|raw| serde_json::from_slice(raw).ok());
            let Some((bound_item, skill)) = installed_marker(catalog, record.as_ref()) else {
                continue;
            };
            if bound_item.name != item.name || bytes(&saved.payload, "SKILL.md").is_none() {
                continue;
            }
            let skill = Some(skill.to_owned());
            result.push(Destination {
                item,
                path,
                parents: parents.map(str::to_owned).into(),
                leaf,
                saved,
                bundled: None,
                record,
                skill,
            });
        }
    }
    Ok(result)
}

fn installed_marker<'a, 'b>(
    catalog: &'a Catalog,
    record: Option<&'b Value>,
) -> Option<(&'a Bundled, &'b str)> {
    let record = record?;
    if record["kit"].as_str() != Some(KIT_MARK) {
        return None;
    }
    let item = record["item"].as_str()?;
    let item = catalog.bundled.iter().find(|entry| entry.name == item)?;
    let skill = record["skill"].as_str()?;
    record["commit"].as_str()?;
    record["spdx"].as_str()?;
    record["license_sha256"].as_str()?;
    if let Some(executables) = record.get("executables")
        && !executables
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string))
    {
        return None;
    }
    Some((item, skill))
}

fn vendored_destinations<'a>(
    catalog: &'a Catalog,
    base: &Path,
    root: &Root,
) -> Result<Vec<Destination<'a>>, InstallError> {
    let mut result = Vec::new();
    for item in &catalog.bundled {
        let leaf = SkillLeaf::new(&item.name).map_err(io_error)?;
        let path = base.join(&item.name);
        if !path.join(UPSTREAM).is_file() {
            continue;
        }
        if !inside_checkout(&path, base) || !inside_checkout(&path.join(UPSTREAM), &path) {
            return Err(InstallError(
                "OAH_SKILLS_NOT_KIT",
                "a vendored destination points outside the checkout; remove the alias and retry"
                    .into(),
            ));
        }
        let saved = root.capture(&[], &leaf).map_err(io_error)?;
        if let Some(record) = receipt(&saved.payload, &path)? {
            result.push(Destination {
                item,
                path,
                parents: vec![],
                leaf,
                saved,
                bundled: None,
                record: Some(record),
                skill: None,
            });
        }
    }
    Ok(result)
}

fn not_kit() -> InstallError {
    InstallError("OAH_SKILLS_NOT_KIT",
        "--vendored requires this repository to be the actual kit checkout; run it from that checkout with its local oah installation".into())
}

fn inside_checkout(path: &Path, root: &Path) -> bool {
    matches!((path.canonicalize(), root.canonicalize()), (Ok(path), Ok(root)) if path.starts_with(&root))
}

fn consent(prompt: &str, confirm: impl FnOnce(&str) -> InstallConsent) -> Result<(), InstallError> {
    match confirm(prompt) {
        InstallConsent::Granted => Ok(()),
        InstallConsent::Declined => Err(InstallError(
            "OAH_SKILLS_DECLINED",
            "nothing was written".into(),
        )),
        InstallConsent::Unconfirmed => Err(InstallError(
            "OAH_SKILLS_CONSENT_REQUIRED",
            format!("{prompt} Run the same command with --yes to agree."),
        )),
    }
}

struct LocalCatalog {
    folder: BoundFolder,
    original: Vec<u8>,
    parsed: Catalog,
}

impl LocalCatalog {
    fn read(project: &Path) -> Result<Self, InstallError> {
        let path = project.join(CATALOG);
        if !inside_checkout(&path, project) {
            return Err(not_kit());
        }
        let invalid = |reason: String| {
            InstallError(
                "OAH_TOOLKIT_CATALOG_INVALID",
                format!("{}: {reason}", path.display()),
            )
        };
        let folder = BoundFolder::open(&project.join("crates/oah-core/templates"), "toolkit")
            .map_err(io_error)?;
        let source = folder
            .read(CATALOG_NAME)
            .map_err(io_error)?
            .ok_or_else(|| invalid("cannot be read; reinstall oah to restore it".into()))?;
        let original = source.bytes().to_vec();
        let value: Value =
            serde_json::from_slice(&original).map_err(|error| invalid(error.to_string()))?;
        if value["version"].as_i64() != Some(1) {
            return Err(invalid("expected {\"version\": 1, ...}".into()));
        }
        let parsed: Catalog =
            serde_json::from_value(value).map_err(|error| invalid(error.to_string()))?;
        let mut names = BTreeSet::new();
        for item in &parsed.bundled {
            SkillLeaf::new(&item.name).map_err(|error| invalid(error.to_string()))?;
            stage::validate_pin(item).map_err(|error| invalid(error.1))?;
            fetch::validate_repository(&item.repository)
                .map_err(|error| invalid(error.message()))?;
            if !names.insert(&item.name) {
                return Err(invalid(format!("duplicate names {}", item.name)));
            }
        }
        Ok(Self {
            folder,
            original,
            parsed,
        })
    }

    fn unchanged(&self) -> bool {
        self.folder
            .read(CATALOG_NAME)
            .is_ok_and(|file| file.is_some_and(|file| file.bytes() == self.original))
    }

    fn hold(&self) -> Result<Option<BoundFile>, PublishError> {
        self.folder.hold(CATALOG_NAME)
    }

    fn advance<'a>(
        &self,
        before: BoundFile,
        results: impl Iterator<Item = &'a UpdateResult>,
    ) -> Result<(), InstallError> {
        #[derive(Deserialize)]
        struct Pins<'a> {
            #[serde(borrow)]
            bundled: Vec<Pin<'a>>,
        }

        #[derive(Deserialize)]
        struct Pin<'a> {
            name: String,
            #[serde(borrow)]
            commit: &'a RawValue,
        }

        let source = std::str::from_utf8(before.bytes()).map_err(io_error)?;
        let pins: Pins<'_> = serde_json::from_str(source).map_err(io_error)?;
        let mut replacements = Vec::new();
        for result in results.filter(|result| result.status == Status::Advanced) {
            let UpdateDetail::Skill { new_commit, .. } = &result.detail else {
                unreachable!("vendored skill")
            };
            let pin = pins
                .bundled
                .iter()
                .find(|pin| pin.name == result.item)
                .ok_or_else(|| io_error(PublishError::Changed))?;
            let raw = pin.commit.get();
            let offset = raw.as_ptr() as usize - source.as_ptr() as usize;
            replacements.push((offset, raw.len(), new_commit));
        }
        if replacements.is_empty() {
            return Ok(());
        }
        replacements.sort_unstable_by_key(|&(offset, _, _)| std::cmp::Reverse(offset));
        let mut revised = source.to_owned();
        for (offset, len, commit) in replacements {
            revised.replace_range(offset..offset + len, &format!("\"{commit}\""));
        }
        self.folder
            .replace(CATALOG_NAME, before, revised.as_bytes())
            .map_err(io_error)
    }
}

fn receipt(payload: &Payload, folder: &Path) -> Result<Option<Value>, InstallError> {
    bytes(payload, UPSTREAM)
        .map(|raw| {
            let invalid = |error| {
                InstallError(
                    "OAH_TOOLKIT_CATALOG_INVALID",
                    format!("{}: {error}", folder.join(UPSTREAM).display()),
                )
            };
            let record = serde_json::from_slice(raw).map_err(|error| invalid(error.to_string()))?;
            super::upstream_commit_from(&record).map_err(invalid)?;
            Ok(record)
        })
        .transpose()
}

enum Stop {
    Error(InstallError),
    Leases(Vec<String>),
    NotDue,
}

impl From<InstallError> for Stop {
    fn from(error: InstallError) -> Self {
        Self::Error(error)
    }
}

impl Stop {
    fn manual_error(self) -> InstallError {
        match self {
            Self::Error(error) => error,
            Self::Leases(holders) => InstallError(
                "OAH_SKILLS_LEASES_ACTIVE",
                format!(
                    "tasks {} hold leases; shared skill copies change only when no session is working. Run this again after oah finish, or use --check to look without changing anything",
                    holders.join(", "),
                ),
            ),
            Self::NotDue => InstallError(
                "OAH_SKILLS_CHECK_NOT_DUE",
                "another check already ran".into(),
            ),
        }
    }
}

fn waiting(holders: &[String]) -> String {
    format!("waiting for active leases: {}", holders.join(", "))
}

fn due(state: &Value, now: DateTime<Utc>, settings: &Settings) -> bool {
    state["last_check"]
        .as_str()
        .and_then(|stamp| DateTime::parse_from_rfc3339(&stamp.replace(' ', "T")).ok())
        .is_none_or(|last| {
            last > now || now.signed_duration_since(last).num_days() >= settings.interval_days
        })
}

fn read_state(state: &Path) -> Result<Value, InstallError> {
    match state.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Err(error) => return Err(io_error(error)),
        Ok(_) => {}
    }
    let folder = BoundFolder::open(state, "toolkit").map_err(io_error)?;
    let record = folder
        .read(STATE)
        .map_err(io_error)?
        .map(|file| {
            serde_json::from_slice::<Value>(file.bytes())
                .map_err(|error| corrupt(&state.join("toolkit").join(STATE), "JSON", error))
        })
        .transpose()?;
    Ok(record.filter(Value::is_object).unwrap_or_else(|| json!({})))
}

fn corrupt(path: &Path, format: &str, error: impl fmt::Display) -> InstallError {
    InstallError(
        "OAH_STATE_CORRUPT",
        format!("{} is not valid UTF-8 {format} ({error}).", path.display()),
    )
}

fn record_run(
    folder: &mut BoundFolder,
    state: &Path,
    now: DateTime<Utc>,
    results: &[&UpdateResult],
    why: &str,
) -> Result<(), InstallError> {
    folder.create().map_err(io_error)?;
    let record = json!({ "last_check": stamp(now), "why": why, "results": results });
    write_record(folder, STATE, pretty_bytes(&record, 2).as_bytes())?;
    log_results(folder, state, now, results.iter().copied(), why)
}

fn stamp(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(
        if now.timestamp_subsec_micros() == 0 {
            SecondsFormat::Secs
        } else {
            SecondsFormat::Micros
        },
        true,
    )
}

fn log_results<'a>(
    folder: &mut BoundFolder,
    state: &Path,
    now: DateTime<Utc>,
    results: impl Iterator<Item = &'a UpdateResult>,
    why: &str,
) -> Result<(), InstallError> {
    let mut entries = results
        .filter(|result| result.status != Status::Current)
        .peekable();
    if entries.peek().is_none() {
        return Ok(());
    }
    let stamp = stamp(now);
    folder.create().map_err(io_error)?;
    let old = folder.hold(LOG).map_err(io_error)?;
    let mut log = old
        .as_ref()
        .map_or_else(Vec::new, |file| file.bytes().to_vec());
    let path = state.join("toolkit").join(LOG);
    let previous = std::str::from_utf8(&log).map_err(|error| corrupt(&path, "JSONL", error))?;
    if !previous.is_empty() && !previous.ends_with('\n') {
        return Err(corrupt(
            &path,
            "JSONL",
            "incomplete final event line (missing newline)",
        ));
    }
    for line in previous.split_terminator('\n') {
        serde_json::from_str::<serde_json::Map<String, Value>>(line)
            .map_err(|error| corrupt(&path, "JSONL", error))?;
    }
    for result in entries {
        let mut entry = serde_json::to_value(result).expect("toolkit result is JSON");
        entry["ts"] = json!(stamp);
        entry["why"] = json!(why);
        log.extend(crate::review::json::spaced(&entry).as_bytes());
        log.push(b'\n');
    }
    match old {
        Some(old) => folder.replace(LOG, old, &log),
        None => folder.publish_new(LOG, &log),
    }
    .map_err(io_error)
}

fn write_record(folder: &BoundFolder, name: &str, data: &[u8]) -> Result<(), InstallError> {
    match folder.hold(name).map_err(io_error)? {
        Some(old) => folder.replace(name, old, data),
        None => folder.publish_new(name, data),
    }
    .map_err(io_error)
}
