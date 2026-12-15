mod checks;
mod registry;
#[cfg(all(test, target_os = "macos"))]
mod tests;

use super::install::{
    io_error,
    publication::{bytes, open_or_create, project_lock, root_and_missing, user_lock, verify_locks},
};
use super::{Bundled, Catalog, InstallError, UPSTREAM, cache_dir, fetch, shipped_catalog, stage};
use crate::Coded;
use crate::config::ProjectConfig;
use crate::fsx::LockOptions;
use crate::fsx::scratch::create_eval;
use crate::fsx::skill_publish::toolkit::{Payload, Root, Tree};
use crate::fsx::skill_publish::{BoundFolder, PublishError, SkillLeaf};
use crate::lease_document::with_lease_status_entries;
use crate::paths::{Env, Project};
use crate::review::json::pretty_bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use std::fmt;
use std::path::{Path, PathBuf};

const STATE: &str = "updates.json";
const LOG: &str = "updates.jsonl";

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
    bundle: Option<&'a Path>,
    lock_options: LockOptions,
}

impl<'a> Cache<'a> {
    pub fn new(env: &'a Env, state: &'a Path, home: &'a Path, bundle: Option<&'a Path>) -> Self {
        Self {
            env,
            state: env.cwd().join(state),
            display_state: state,
            home,
            bundle,
            lock_options: LockOptions::default(),
        }
    }

    pub fn refresh_cache(
        &self,
        settings: &Settings,
        now: DateTime<Utc>,
        check_only: bool,
    ) -> Result<Vec<UpdateResult>, InstallError> {
        settings.validate()?;
        let catalog = shipped_catalog()?;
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
        let catalog = shipped_catalog()?;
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
        let inputs = self.guard(run, &initial_state, now, settings, snapshot)?;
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
        let mut results = Vec::new();
        let mut ready = Vec::new();
        for (number, destination) in inputs.iter().enumerate() {
            let work = scratch.environment_path().join(number.to_string());
            let (result, payload) = self.prepare(destination, settings, now, run, &work);
            if let Some(payload) = payload {
                ready.push((number, payload));
            }
            results.push(result);
        }
        results.extend(
            catalog
                .mcp
                .iter()
                .map(|entry| registry::check(entry, &mut registry)),
        );
        if run == Run::Check {
            return Ok(results);
        }
        self.guard(run, &initial_state, now, settings, || {
            let mut toolkit = BoundFolder::open(&self.state, "toolkit").map_err(io_error)?;
            let same = inputs.iter().all(|saved| saved.unchanged(self, &root, &parents));
            if !same {
                for result in results.iter_mut().take(inputs.len()) {
                    if matches!(result.status, Status::Current | Status::Seeded | Status::Advanced) {
                        result.status = Status::Deferred;
                        result.reasons = vec!["destination or baseline changed during preparation; run the update again".into()];
                    }
                }
                return Ok(());
            }
            for (index, payload) in ready {
                let input = &inputs[index];
                let result = &mut results[index];
                match root.publish(&parents, &input.leaf, &input.cached, &payload) {
                    Ok(()) if !input.cached.present() && result.status == Status::Seeded => {}
                    Ok(()) => result.status = Status::Advanced,
                    Err(error) => {
                        result.status = Status::RolledBack;
                        result.reasons = vec![
                            format!("could not replace the copy: {error}"),
                            if matches!(error, PublishError::Recovery { .. } | PublishError::MovedUnverified { .. }) {
                                "inspect the retained recovery copy before retrying".into()
                            } else {
                                format!("restored {}", short(input.commit()))
                            },
                        ];
                    }
                }
            }
            let why = if run == Run::Automatic { "automatic" } else { "update" };
            record_run(&mut toolkit, &self.state, now, &results, why)
        })?;
        Ok(results)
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
        initial: &Value,
        now: DateTime<Utc>,
        settings: &Settings,
        action: impl FnOnce() -> Result<T, InstallError>,
    ) -> Result<T, Stop> {
        if run == Run::Check {
            return Ok(action()?);
        }
        let state = open_or_create(&self.state)?;
        let guard = project_lock(&self.state, self.lock_options)?;
        self.check_idle()?;
        if run == Run::Automatic {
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
        state
            .check()
            .and_then(|()| home.check())
            .map_err(io_error)?;
        Ok(action()?)
    }

    fn prepare(
        &self,
        input: &Destination<'_>,
        settings: &Settings,
        now: DateTime<Utc>,
        run: Run,
        work: &Path,
    ) -> (UpdateResult, Option<Payload>) {
        let item = input.item;
        let result = |status, commit: &str, new_commit: &str, diff, reasons| UpdateResult {
            item: item.name.clone(),
            status,
            reasons,
            detail: UpdateDetail::Skill {
                destination: input.path.display().to_string(),
                old_commit: commit.into(),
                new_commit: new_commit.into(),
                diff,
            },
        };
        let old = input.commit();
        let pinned = if item.name == "unlazy" {
            Some("unlazy is pinned by the gates lane and never updated here")
        } else if settings.pins.contains(&item.name) {
            Some("held by [skills] pins in .oah/config.toml; remove it there to update")
        } else {
            None
        };
        if let Some(reason) = pinned {
            return (
                result(Status::Pinned, old, old, None, vec![reason.into()]),
                None,
            );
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
            let pin = if input.record.is_none() {
                let pinned = fetch(&item.commit, "pin-fetch")?;
                Some(stage::stage_item(item, &pinned, now.date_naive())?)
            } else {
                None
            };
            Ok::<_, InstallError>((tracked, pin))
        };
        let (tracked, pin) = match baseline() {
            Ok(value) => value,
            Err(error) => {
                return (
                    result(Status::Failed, old, "", None, vec![error.to_string()]),
                    None,
                );
            }
        };
        let new = tracked.commit();
        if old == new && input.cached.present() {
            return (result(Status::Current, old, new, None, vec![]), None);
        }
        let blocked = |diff, mut reasons: Vec<String>| {
            let status = if run == Run::Check {
                Status::Blocked
            } else {
                reasons.push(format!("kept {}", short(old)));
                Status::RolledBack
            };
            (result(status, old, new, diff, reasons), None)
        };
        let staged = match stage::stage_tracked(item, &tracked, now.date_naive()) {
            Ok(staged) => staged,
            Err(error) => {
                let reason = if error.1.contains(" reads as ") {
                    format!("license changed: {error}")
                } else {
                    error.to_string()
                };
                return blocked(None, vec![reason]);
            }
        };
        let baseline = input
            .record
            .as_ref()
            .map(|_| input.payload())
            .or(pin.as_ref())
            .expect("captured or fetched baseline");
        let check = checks::inspect(self.env, item, baseline, &staged, settings, work);
        if !check.reasons.is_empty() {
            return blocked(Some(check.diff), check.reasons);
        }
        if run == Run::Check {
            let reasons = if input.cached.present() {
                vec![]
            } else {
                vec!["not in cache yet; the next update copies it there".into()]
            };
            return (
                result(Status::Available, old, new, Some(check.diff), reasons),
                None,
            );
        }
        let status = if !input.cached.present() && old == new {
            Status::Seeded
        } else {
            Status::Advanced
        };
        (
            result(status, old, new, Some(check.diff), vec![]),
            Some(staged),
        )
    }
}

struct Destination<'a> {
    item: &'a Bundled,
    path: PathBuf,
    leaf: SkillLeaf,
    cached: Tree,
    bundled: Option<Tree>,
    record: Option<Value>,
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
        let cached = root.capture(parents, &leaf).map_err(io_error)?;
        let mut bundled = None;
        let mut record = receipt(&cached.payload, &path)?;
        if record.is_none()
            && let Some(bundle) = cache.bundle
        {
            let bundle = cache.env.cwd().join(bundle);
            let source = if bundle.is_dir() {
                Some(
                    Root::open(&bundle)
                        .and_then(|root| root.capture(&[], &leaf))
                        .map_err(io_error)?,
                )
            } else {
                None
            };
            if let Some(source) = source {
                record = receipt(&source.payload, &bundle.join(&item.name))?;
                if record.is_some() {
                    bundled = Some(source);
                }
            }
        }
        Ok(Self {
            item,
            path,
            leaf,
            cached,
            bundled,
            record,
        })
    }

    fn commit(&self) -> &str {
        self.record
            .as_ref()
            .and_then(|record| record["commit"].as_str())
            .unwrap_or(&self.item.commit)
    }

    fn payload(&self) -> &Payload {
        &self.bundled.as_ref().unwrap_or(&self.cached).payload
    }

    fn unchanged(&self, cache: &Cache<'_>, root: &Root, parents: &[&str]) -> bool {
        Self::capture(cache, root, parents, self.item)
            .is_ok_and(|current| current.cached == self.cached && current.bundled == self.bundled)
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
    results: &[UpdateResult],
    why: &str,
) -> Result<(), InstallError> {
    folder.create().map_err(io_error)?;
    let stamp = now.to_rfc3339_opts(
        if now.timestamp_subsec_micros() == 0 {
            SecondsFormat::Secs
        } else {
            SecondsFormat::Micros
        },
        true,
    );
    let record = json!({ "last_check": stamp, "why": why, "results": results });
    write_record(folder, STATE, pretty_bytes(&record, 2).as_bytes())?;
    let mut entries = results
        .iter()
        .filter(|result| result.status != Status::Current)
        .peekable();
    if entries.peek().is_none() {
        return Ok(());
    }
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
        serde_json::to_writer(&mut log, &entry).expect("write to memory");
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
