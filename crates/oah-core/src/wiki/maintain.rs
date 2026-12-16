use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Instant, SystemTime};

use serde::Serialize;
use serde_json::{Value as Json, json};

use super::log::{Archives, archive_digits, parse_log, utf8_reason, validate_title};
use super::markdown::{FenceTracker, strip_eol};
use super::recovery::JsonLine;
use super::rollover::{FileSnapshot, archives, archives_from_paths, publish_new, read_bytes, sha};
use super::{
    FinishWikiInventory, LOCK, LintConfig, LogDate, Wiki, WikiError, WikiSession, fsx, fsx_error,
    resolve_dir, stamp,
};
use crate::Coded;
use crate::intent::read::read_only_env;
use crate::intent::{python_repr, python_space, valid_id};
use crate::lease_document::{lease_path_existed_at_start, resolve_with_missing};
use crate::paths::{Env, canonical_folder};

pub(super) const RECORDS: &str = "maintenance.jsonl";
const LOG: &str = "log.md";
const INDEX: &str = "index.md";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceStep {
    Log,
    Index,
    Rollover,
}

impl MaintenanceStep {
    pub const ALL: [Self; 3] = [Self::Log, Self::Index, Self::Rollover];
}

#[derive(Debug, Serialize)]
pub struct MaintenanceCheck {
    pub ok: bool,
    pub problems: Vec<String>,
    pub record: Option<Json>,
    pub lint: Option<String>,
    pub hygiene: Option<String>,
    pub wiki_dir: String,
    pub task_pages: Vec<String>,
}

impl MaintenanceCheck {
    /// Validated output path and digest pairs, sorted by path.
    pub fn outputs(&self) -> Option<Vec<(&str, &str)>> {
        let outputs = self.record.as_ref()?.get("outputs")?.as_object()?;
        let allowed = maintenance_output_paths(
            &self.wiki_dir,
            outputs.keys().map(|rel| rel.rsplit('/').next().unwrap()),
            self.task_pages.iter().map(String::as_str),
        );
        let mut pairs = Vec::with_capacity(outputs.len());
        for (path, digest) in outputs {
            let digest = digest.as_str()?;
            if !allowed.contains(path)
                || digest.len() != 64
                || !digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            {
                return None;
            }
            pairs.push((path.as_str(), digest));
        }
        pairs.sort_unstable();
        Some(pairs)
    }
}

/// The maintenance writer's outputs. Omit `task_pages` for finish's restricted scope exemptions.
pub fn maintenance_output_paths<'a>(
    wiki_dir: &str,
    archives: impl IntoIterator<Item = &'a str>,
    task_pages: impl IntoIterator<Item = &'a str>,
) -> BTreeSet<String> {
    if wiki_dir != "." && !wiki_dir.split('/').all(portable_component) {
        return BTreeSet::new();
    }
    let canonical_archives = archives.into_iter().filter(|name| {
        archive_digits(name).is_some_and(|digits| match digits.len() {
            0 | 1 => false,
            2 => digits != "00",
            _ => !digits.starts_with('0'),
        })
    });
    [LOG, INDEX]
        .into_iter()
        .chain(canonical_archives)
        .chain(task_pages.into_iter().filter(|name| {
            name.strip_suffix(".md")
                .is_some_and(|stem| !stem.is_empty())
                && portable_component(name)
        }))
        .map(|name| output_path(wiki_dir, name))
        .collect()
}

/// Open the invocation repository and run the read-only checks finish needs.
/// An invalid task ID is an argument error. Repository and wiki failures are reported in `problems`.
pub fn verify_maintenance(
    env: &Env,
    task: &str,
    now: Option<SystemTime>,
) -> Result<MaintenanceCheck, WikiError> {
    verify_maintenance_at(env, env.cwd(), task, now, None)
}

fn verify_maintenance_at(
    env: &Env,
    worktree: &Path,
    task: &str,
    now: Option<SystemTime>,
    evidence: Option<&mut FinishWikiRead<'_>>,
) -> Result<MaintenanceCheck, WikiError> {
    check_task(task)?;
    let wiki = Wiki::open_from(env, worktree);
    if let (Ok(wiki), Some(evidence)) = (&wiki, &evidence)
        && (wiki.dir != evidence.inventory.dir
            || !wiki.link_roots().eq(evidence
                .inventory
                .links
                .iter()
                .map(|(root, _)| root.clone())))
    {
        return Err(wiki_location_changed(task));
    }
    Ok(
        match wiki.and_then(|wiki| wiki.verify_task_with_inventory(task, now, evidence)) {
            Ok(check) => check,
            Err(error) => MaintenanceCheck {
                ok: false,
                problems: vec![error.to_string()],
                record: None,
                lint: None,
                hygiene: None,
                wiki_dir: "docs/wiki".into(),
                task_pages: Vec::new(),
            },
        },
    )
}

fn wiki_location_changed(task: &str) -> WikiError {
    WikiError::refused(
        "OAH_LEASE_CHANGED",
        format!(
            "the Wiki location of task {task} changed during finish; the lease stays open. Run oah finish again"
        ),
    )
}

#[derive(Debug, Default)]
pub struct LeaseWikiMaintenance {
    pub exempt: BTreeSet<String>,
    pub report: Option<Json>,
}

pub(crate) struct FinishWikiRead<'a> {
    pub inventory: &'a FinishWikiInventory,
    pub observe_output: &'a mut dyn FnMut(&Path),
}

/// Check exemptions and prepare the finish event's `wiki_maintenance` field. The caller supplies
/// the lease's recorded Git worktree and starting HEAD, independent of its own checkout.
pub fn check_lease_wiki_maintenance(
    env: &Env,
    recorded_worktree: &Path,
    task: &str,
    head_at_start: Option<&str>,
    allow_missing: bool,
) -> Result<LeaseWikiMaintenance, WikiError> {
    check_lease_wiki_with_inventory(
        env,
        recorded_worktree,
        task,
        head_at_start,
        allow_missing,
        None,
    )
}

pub(crate) fn check_lease_wiki_with_inventory(
    env: &Env,
    recorded_worktree: &Path,
    task: &str,
    head_at_start: Option<&str>,
    allow_missing: bool,
    evidence: Option<FinishWikiRead<'_>>,
) -> Result<LeaseWikiMaintenance, WikiError> {
    let root = env.cwd().join(recorded_worktree);
    let settings = LintConfig::load(&root)?;
    let root = resolve_with_missing(&root).map_err(|error| WikiError::storage(&root, error))?;
    let (dir, _) = resolve_dir(&root, &settings.dir)?;
    let active = dir.is_dir();
    if let Some(evidence) = &evidence
        && (evidence.inventory.dir != dir || evidence.inventory.active != active)
    {
        return Err(wiki_location_changed(task));
    }
    if !active {
        return Ok(LeaseWikiMaintenance::default());
    }

    let env = read_only_env(env);
    let mut evidence = evidence;
    let check = verify_maintenance_at(&env, &root, task, None, evidence.as_mut())?;
    let missing = |problems: Vec<String>, advice: &str| {
        if allow_missing {
            return Ok(LeaseWikiMaintenance {
                exempt: BTreeSet::new(),
                report: Some(json!({"task": task, "override": true, "problems": problems})),
            });
        }
        let problem = if problems.is_empty() {
            "wiki maintenance was not run for this task".into()
        } else {
            problems.join("; ")
        };
        Err(WikiError::refused(
            "OAH_WIKI_MAINTENANCE_MISSING",
            format!(
                "{problem}. Run oah wiki maintain --task {task} {advice} --allow-missing-wiki-maintenance (recorded)"
            ),
        ))
    };
    if !check.ok {
        return missing(
            check.problems,
            "before you commit, run the gates and ask for review; or pass",
        );
    }
    let Some(outputs) = check.outputs() else {
        return missing(
            vec![format!(
                "the wiki maintenance record for {task} has no readable outputs"
            )],
            "again before you commit, or pass",
        );
    };
    let fixed = maintenance_output_paths(&check.wiki_dir, [], []);
    let mut exempt = BTreeSet::new();
    let mut reported = Vec::new();
    for (path, digest) in outputs {
        let name = path.rsplit('/').next().unwrap();
        if !maintenance_output_paths(&check.wiki_dir, [name], []).contains(path) {
            continue;
        }
        let output = root.join(path);
        if let Some(evidence) = &mut evidence {
            (evidence.observe_output)(&output);
        }
        if !matches!(read_bytes(&output), Ok(Some(bytes)) if sha(&bytes) == digest) {
            continue;
        }
        if !fixed.contains(path)
            && lease_path_existed_at_start(&env, &root, head_at_start, path)
                .map_err(|error| WikiError::environment(error.code(), error.message()))?
        {
            continue;
        }
        exempt.insert(path.to_owned());
        reported.push([path, digest]);
    }
    Ok(LeaseWikiMaintenance {
        exempt,
        report: Some(json!({"task": task, "exempt": reported})),
    })
}

impl Wiki {
    pub fn maintain_task(
        &self,
        task: &str,
        title: Option<&str>,
        body: &str,
        today: Option<LogDate>,
        steps: &[MaintenanceStep],
    ) -> Result<Vec<String>, WikiError> {
        use MaintenanceStep::{Index, Log, Rollover};

        check_task(task)?;
        let today = today.unwrap_or_else(|| self.today());
        let default_title = format!("Task {task}");
        let title = validate_title(
            title
                .filter(|title| !title.is_empty())
                .unwrap_or(&default_title),
        )?;
        let session = self.session()?;
        self.require_task_pages()?;
        let index_line = steps
            .contains(&Index)
            .then(|| index_line(task, title, self.settings.index_line_limit))
            .transpose()?;
        let log = if !steps.contains(&Log) {
            "skipped"
        } else if session.task_pages(task)?.is_empty() {
            session.log(title, &format!("{}\n{body}", marker(task)), today)?;
            "added"
        } else {
            "present"
        };
        let index = if let Some(line) = index_line {
            session.update_task_index(task, &line)?
        } else {
            "skipped"
        };
        let rollover = steps
            .contains(&Rollover)
            .then(|| session.rollover(today, true, |_| Ok(())))
            .transpose()?;
        let archive = rollover
            .as_ref()
            .and_then(|result| result.archive.as_deref())
            .and_then(Path::file_name)
            .and_then(std::ffi::OsStr::to_str);
        let roll = archive.unwrap_or(if rollover.is_some() {
            "noop"
        } else {
            "skipped"
        });
        let status = json!({"log": log, "index": index, "rollover": roll});
        session.record_task(task, archive, status)?;
        let maintained = format!(
            "OAH_WIKI_MAINTAINED task={task} log={log} index={index} rollover={roll} record={}",
            self.state.join(RECORDS).display()
        );
        Ok(rollover
            .into_iter()
            .map(|result| result.line)
            .chain([maintained])
            .collect())
    }

    pub fn verify_task(
        &self,
        task: &str,
        now: Option<SystemTime>,
    ) -> Result<MaintenanceCheck, WikiError> {
        self.verify_task_with_inventory(task, now, None)
    }

    fn verify_task_with_inventory(
        &self,
        task: &str,
        now: Option<SystemTime>,
        mut evidence: Option<&mut FinishWikiRead<'_>>,
    ) -> Result<MaintenanceCheck, WikiError> {
        check_task(task)?;
        let state = self.checked_state()?;
        if let Some(_guard) = self.maintenance_read_lock(&state)? {
            return self.verify_task_contents(&state, task, now, evidence);
        }
        let check = self.verify_task_contents(&state, task, now, evidence.as_deref_mut());
        match self.maintenance_read_lock(&state)? {
            Some(_guard) => self.verify_task_contents(&state, task, now, evidence),
            None => check,
        }
    }

    fn maintenance_read_lock(&self, state: &Path) -> Result<Option<File>, WikiError> {
        let display = self.state.join(LOCK);
        let lock = match fsx::open_regular(&state.join(LOCK)) {
            Ok((lock, _)) => lock,
            Err(fsx::RegularOpenError::Inspect(error) | fsx::RegularOpenError::Open(error))
                if error.kind() == io::ErrorKind::NotFound =>
            {
                return Ok(None);
            }
            Err(fsx::RegularOpenError::Inspect(error) | fsx::RegularOpenError::Open(error)) => {
                return Err(WikiError::storage(&display, error));
            }
        };
        let start = Instant::now();
        loop {
            match lock.try_lock_shared() {
                Ok(()) => return Ok(Some(lock)),
                Err(TryLockError::Error(error)) => return Err(WikiError::storage(&display, error)),
                Err(TryLockError::WouldBlock) => {}
            }
            let remaining = self.lock_options.wait.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err(WikiError::refused(
                    "OAH_WIKI_BUSY",
                    format!(
                        "another oah wiki command held {} for {}s; nothing was changed. Wait for it to finish, then retry.",
                        display.display(),
                        self.lock_options.wait.as_secs_f64()
                    ),
                ));
            }
            std::thread::sleep(self.lock_options.poll.min(remaining));
        }
    }

    fn verify_task_contents(
        &self,
        state: &Path,
        task: &str,
        now: Option<SystemTime>,
        mut evidence: Option<&mut FinishWikiRead<'_>>,
    ) -> Result<MaintenanceCheck, WikiError> {
        self.check_wiki_ready(state)?;
        self.require_task_pages()?;
        if canonical_folder(&self.dir).ok().as_ref() != Some(&self.dir) {
            return Err(WikiError::storage(&self.dir, "wiki directory changed"));
        }
        let inventory = evidence.as_ref().map(|evidence| evidence.inventory);
        let task_pages = match inventory {
            Some(inventory) => {
                self.task_pages_from_archives(task, archives_from_paths(&inventory.archives)?)?
            }
            None => self.task_pages(task)?,
        };
        let hint = format!("run `oah wiki maintain --task {task}`");
        let index = required_bytes(&self.dir.join(INDEX))?;
        let worktree = self.root.to_string_lossy();
        let (history, _) = self.maintenance_history(state)?;
        let record = history.into_iter().rfind(|row| {
            row.get("task").and_then(Json::as_str) == Some(task)
                && row.get("worktree").and_then(Json::as_str) == Some(worktree.as_ref())
        });
        let mut problems = Vec::new();
        if task_pages.len() != 1 {
            problems.push(format!("OAH_WIKI_MAINTENANCE_MISSING: {} log entries carry {} (expected one log entry); {hint}", task_pages.len(), marker(task)));
        }
        let count = index_lines(&index, task);
        if count != 1 {
            problems.push(format!("OAH_WIKI_MAINTENANCE_MISSING: index.md has {count} '- task {task}:' lines (expected one); {hint}"));
        }
        let mut check = MaintenanceCheck {
            ok: false,
            problems: Vec::new(),
            record,
            lint: None,
            hygiene: None,
            wiki_dir: self.relative_dir().into(),
            task_pages,
        };
        if check.record.is_none() {
            problems.push(format!("OAH_WIKI_MAINTENANCE_MISSING: no maintenance record for task {task} in this worktree; {hint}"));
        } else if let Some(outputs) = check.outputs() {
            for name in &check.task_pages {
                let rel = output_path(self.relative_dir(), name);
                if !outputs.iter().any(|(path, _)| *path == rel) {
                    problems.push(format!("OAH_WIKI_MAINTENANCE_STALE: {rel} has no recorded digest for task {task}; {hint} again"));
                }
            }
            for (rel, digest) in outputs {
                let name = rel.rsplit('/').next().unwrap();
                let output = self.dir.join(name);
                if let Some(evidence) = &mut evidence {
                    (evidence.observe_output)(&output);
                }
                if read_bytes(&output)?.is_none_or(|bytes| sha(&bytes) != digest) {
                    problems.push(format!("OAH_WIKI_MAINTENANCE_STALE: {rel} changed since the last maintenance of task {task}; {hint} again"));
                }
            }
        } else {
            problems.push(format!("OAH_WIKI_MAINTENANCE_STALE: the maintenance record for task {task} has malformed outputs; {hint} again"));
        }
        let scan = self
            .summaries_with_inventory(state, now.unwrap_or_else(SystemTime::now), inventory)?
            .finish;
        check.lint = Some(scan.lint);
        check.hygiene = Some(scan.hygiene);
        check.ok = problems.is_empty();
        check.problems = problems;
        Ok(check)
    }

    fn task_pages(&self, task: &str) -> Result<Vec<String>, WikiError> {
        self.task_pages_from_archives(task, archives(&self.dir)?)
    }

    fn task_pages_from_archives(
        &self,
        task: &str,
        older: Archives,
    ) -> Result<Vec<String>, WikiError> {
        let older: BTreeMap<_, _> = older.into_values().collect();
        let log = required_bytes(&self.dir.join(LOG))?;
        let marker = marker(task);
        let mut found = Vec::new();
        for (name, bytes) in [(LOG, log.as_slice())].into_iter().chain(
            older
                .iter()
                .map(|(name, data)| (name.as_str(), data.as_slice())),
        ) {
            for entry in parse_log(bytes, name)?.entries {
                let mut fences = FenceTracker::default();
                let text = std::str::from_utf8(&entry.data).expect("log parser validates UTF-8");
                if text.split_inclusive('\n').any(|line| {
                    !fences.feed(line) && strip_eol(line).trim_end_matches(python_space) == marker
                }) {
                    found.push(name.to_owned());
                }
            }
        }
        Ok(found)
    }

    fn maintenance_history(
        &self,
        state: &Path,
    ) -> Result<(Vec<Json>, Option<FileSnapshot>), WikiError> {
        let path = state.join(RECORDS);
        let snapshot = FileSnapshot::read(&path)?;
        let display = self.state.join(RECORDS);
        let bytes = snapshot
            .as_ref()
            .map(|snapshot| snapshot.data.as_slice())
            .unwrap_or_default();
        let corrupt = |reason: &str| {
            WikiError::environment(
                "OAH_STATE_CORRUPT",
                format!(
                    "{} is not valid UTF-8 JSONL ({reason}). Repair the event log by hand; oah preserves its bytes.",
                    display.display()
                ),
            )
        };
        let mut records = Vec::new();
        if !bytes.is_empty() {
            let rows = bytes
                .strip_suffix(b"\n")
                .ok_or_else(|| corrupt("incomplete final event line (missing newline)"))?;
            for row in rows.split(|&byte| byte == b'\n') {
                let text =
                    std::str::from_utf8(row).map_err(|error| corrupt(&utf8_reason(row, error)))?;
                let value: Json = serde_json::from_str(text).map_err(|error| {
                    corrupt(
                        &crate::lease_document::core_decode_reason(text)
                            .unwrap_or_else(|| error.to_string()),
                    )
                })?;
                records.push(value);
            }
            if records.iter().any(|record| !record.is_object()) {
                return Err(corrupt("an event line is not a JSON object"));
            }
        }
        Ok((records, snapshot))
    }
}

impl WikiSession<'_> {
    fn task_pages(&self, task: &str) -> Result<Vec<String>, WikiError> {
        self.verify_folder(&self.wiki.dir)?;
        self.wiki.task_pages(task)
    }

    fn update_task_index(&self, task: &str, line: &str) -> Result<&'static str, WikiError> {
        let path = self.wiki.dir.join(INDEX);
        let before = FileSnapshot::read(&path)?.ok_or_else(|| missing_page(&path))?;
        if index_lines(&before.data, task) != 0 {
            return Ok("present");
        }
        let updated = add_to_index(&before.data, "Tasks:", line)?;
        self.verify_folder(&self.wiki.dir)?;
        fsx::write_atomic_preserving_access(&path, updated.as_bytes(), (&before.data, before.file))
            .map_err(|error| fsx_error(&path, &error))?;
        Ok("added")
    }

    fn record_task(&self, task: &str, archive: Option<&str>, steps: Json) -> Result<(), WikiError> {
        let pages = self.task_pages(task)?;
        let mut outputs = BTreeMap::new();
        for rel in maintenance_output_paths(
            self.wiki.relative_dir(),
            archive,
            pages.iter().map(String::as_str),
        ) {
            let name = rel.rsplit('/').next().unwrap();
            let digest = sha(&required_bytes(&self.wiki.dir.join(name))?);
            outputs.insert(rel, digest);
        }
        let record = json!({"at": stamp(SystemTime::now()), "outputs": outputs, "steps": steps,
            "task": task, "version": 1, "worktree": self.wiki.root.to_string_lossy()});
        let (_, before) = self.wiki.maintenance_history(&self.state)?;
        let path = self.state.join(RECORDS);
        let display = self.wiki.state.join(RECORDS);
        let mut bytes = before
            .as_ref()
            .map(|snapshot| snapshot.data.clone())
            .unwrap_or_default();
        record
            .serialize(&mut serde_json::Serializer::with_formatter(
                &mut bytes, JsonLine,
            ))
            .expect("maintenance records are JSON-serializable");
        bytes.push(b'\n');
        self.verify_folder(&self.state)?;
        if let Some(before) = before {
            fsx::write_atomic_preserving_access(&path, &bytes, (&before.data, before.file))
                .map_err(|error| fsx_error(&display, &error))?;
        } else if !publish_new(&path, &bytes)? {
            return Err(WikiError::storage(
                &display,
                "maintenance history appeared during publication",
            ));
        }
        Ok(())
    }
}

fn check_task(task: &str) -> Result<(), WikiError> {
    if valid_id(task) {
        return Ok(());
    }
    Err(WikiError::refused(
        "OAH_TASK_INVALID",
        format!(
            "{}: use letters, digits, '.', '_' or '-' (up to 64, starting with a letter or digit), the same task id as `oah start --task`",
            python_repr(task)
        ),
    ))
}

fn portable_component(component: &str) -> bool {
    !matches!(component, "" | "." | "..")
        && !component.contains(['/', '\\', ':'])
        && !component.chars().any(char::is_control)
}

fn output_path(dir: &str, name: &str) -> String {
    if dir == "." {
        name.into()
    } else {
        format!("{dir}/{name}")
    }
}

fn missing_page(path: &Path) -> WikiError {
    WikiError::environment(
        "OAH_WIKI_MISSING",
        format!(
            "{} does not exist. Run `oah init` to scaffold the wiki files, then retry.",
            path.display()
        ),
    )
}

fn required_bytes(path: &Path) -> Result<Vec<u8>, WikiError> {
    read_bytes(path)?.ok_or_else(|| missing_page(path))
}

fn marker(task: &str) -> String {
    format!("<!-- oah-task: {task} -->")
}

fn index_line(task: &str, title: &str, limit: u64) -> Result<String, WikiError> {
    let plain = title.replace(['[', ']', '|'], "");
    let plain = plain.trim_matches(python_space);
    let prefix = format!("- task {task}: ");
    let minimum = prefix.len() + 1;
    if limit < minimum as u64 {
        return Err(WikiError::refused(
            "OAH_CONFIG_INVALID",
            format!(
                "[wiki] index_line_limit={limit} cannot hold task {}. Set index_line_limit to at least {minimum} in .oah/config.toml and retry.",
                python_repr(task)
            ),
        ));
    }
    let room = limit - prefix.len() as u64;
    if plain.chars().count() as u64 <= room {
        return Ok(prefix + plain);
    }
    let (end, _) = plain.char_indices().nth(room as usize - 1).unwrap();
    Ok(format!(
        "{prefix}{}…",
        plain[..end].trim_end_matches(python_space)
    ))
}

fn index_lines(data: &[u8], task: &str) -> usize {
    let prefix = format!("- task {task}:");
    let mut fences = FenceTracker::default();
    String::from_utf8_lossy(data)
        .split_inclusive('\n')
        .filter(|line| !fences.feed(line) && strip_eol(line).starts_with(&prefix))
        .count()
}

pub(crate) fn add_to_index(data: &[u8], label: &str, item: &str) -> Result<String, WikiError> {
    let text = std::str::from_utf8(data).map_err(|error| {
        WikiError::refused(
            "OAH_WIKI_INDEX_INVALID",
            format!(
                "index.md is not valid UTF-8 ({}); fix its encoding and retry",
                utf8_reason(data, error)
            ),
        )
    })?;
    let mut lines = text.split_inclusive('\n').peekable();
    let eol = if lines.peek().is_some_and(|line| line.ends_with("\r\n")) {
        "\r\n"
    } else {
        "\n"
    };
    let mut fences = FenceTracker::default();
    let mut end = 0;
    while let Some(line) = lines.next() {
        end += line.len();
        if !fences.feed(line) && strip_eol(line).trim_end_matches(python_space) == label {
            while let Some(line) = lines.next_if(|line| list_line(line)) {
                end += line.len();
            }
            let (prefix, rest) = text.split_at(end);
            let separator = if prefix.ends_with('\n') { "" } else { eol };
            return Ok(format!("{prefix}{separator}{item}{eol}{rest}"));
        }
    }
    let mut output = text.to_owned();
    if !output.is_empty() && !output.ends_with('\n') {
        output.push_str(eol);
    }
    if data
        .iter()
        .any(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
        && !output
            .strip_suffix(eol)
            .is_some_and(|prefix| prefix.ends_with(eol))
    {
        output.push_str(eol);
    }
    output.push_str(&format!("{label}{eol}{item}{eol}"));
    Ok(output)
}

fn list_line(line: &str) -> bool {
    let unindented = strip_eol(line).trim_start_matches(' ');
    line.len() - line.trim_start_matches(' ').len() <= 3
        && matches!(
            unindented.as_bytes(),
            [b'-' | b'*' | b'+', b' ' | b'\t', ..]
        )
}
