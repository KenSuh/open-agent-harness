use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize as _;
use serde_json::{Value as Json, json};

use super::log::{Plan, archive_digits, utf8_reason};
use super::rollover::{
    FileSnapshot, archive_digests, archives, publish_new, read_bytes, sha, sync_folder,
};
use super::{
    JOURNAL, Wiki, WikiError, WikiSession, git, os_error, parse_log, paths, read_state,
    resolve_with_missing, stamp,
};

const RESOLUTIONS: &str = "recovery-resolutions.jsonl";
const RESOLVED: &str = "resolved-records";

pub(super) struct Journal {
    pub fields: Json,
    pub original: Vec<u8>,
    pub replacement: Vec<u8>,
    pub archive: Vec<u8>,
    pub recorded: Vec<u8>,
}

impl Journal {
    pub fn staged(
        folder: &Path,
        original: &[u8],
        plan: &Plan,
        snapshot: &Json,
    ) -> Result<Self, WikiError> {
        let folder = folder
            .to_str()
            .ok_or_else(|| WikiError::storage(folder, "wiki directory is not UTF-8"))?;
        let mut journal = Self {
            fields: json!({
                "version": 1, "phase": "staged", "created_at": stamp(SystemTime::now()), "wiki_dir": folder,
                "log": "log.md", "archive": plan.archive_name, "archive_set": snapshot,
                "original_log": STANDARD.encode(original), "original_log_sha256": sha(original),
                "replacement_log": STANDARD.encode(&plan.log), "replacement_log_sha256": sha(&plan.log),
                "archive_bytes": STANDARD.encode(&plan.archive), "archive_sha256": sha(&plan.archive),
                "entries_sha256": plan.entries_sha256,
            }),
            original: original.to_vec(),
            replacement: plan.log.clone(),
            archive: plan.archive.clone(),
            recorded: Vec::new(),
        };
        journal.recorded = journal.bytes();
        Ok(journal)
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut data =
            serde_json::to_vec_pretty(&self.fields).expect("journal contains JSON values");
        data.push(b'\n');
        data
    }

    fn decode(fields: Json, recorded: Vec<u8>) -> Option<Self> {
        if !(fields["version"].as_f64() == Some(1.0) || fields["version"] == true)
            || fields["wiki_dir"].as_str().is_none()
            || fields["log"] != "log.md"
            || !fields["archive"]
                .as_str()
                .and_then(archive_digits)
                .is_some_and(|digits| {
                    digits.len() >= 2
                        && digits != "00"
                        && (digits.len() == 2 || !digits.starts_with('0'))
                })
            || !fields["archive_set"].is_object()
        {
            return None;
        }
        let original = decode_bytes(&fields, "original_log", "original_log_sha256")?;
        let replacement = decode_bytes(&fields, "replacement_log", "replacement_log_sha256")?;
        let archive = decode_bytes(&fields, "archive_bytes", "archive_sha256")?;
        for key in ["current_log", "current_archive"] {
            if fields.get(key).is_some() {
                decode_bytes(&fields, key, &format!("{key}_sha256"))?;
            }
        }
        Some(Self {
            fields,
            original,
            replacement,
            archive,
            recorded,
        })
    }

    fn name(&self) -> &str {
        self.fields["archive"]
            .as_str()
            .expect("validated archive name")
    }

    fn preserves_entries(&self) -> bool {
        let checked = || -> Result<bool, WikiError> {
            let original = parse_log(&self.original, "log.md")?;
            let replacement = parse_log(&self.replacement, "log.md")?;
            let archive = parse_log(&self.archive, self.name())?;
            Ok(original.entries.iter().map(|e| &e.data).eq(replacement
                .entries
                .iter()
                .chain(&archive.entries)
                .map(|e| &e.data)))
        };
        checked().unwrap_or(false)
    }

    pub fn capture(&mut self, reason: &str, log: Option<&[u8]>, archive: Option<&[u8]>) {
        self.fields["phase"] = json!(reason);
        self.fields["reason"] = json!(reason);
        self.fields["detected_at"] = json!(stamp(SystemTime::now()));
        let fields = self.fields.as_object_mut().expect("journal object");
        for (name, data) in [("current_log", log), ("current_archive", archive)] {
            let digest = format!("{name}_sha256");
            if let Some(bytes) = data {
                fields.insert(name.into(), json!(STANDARD.encode(bytes)));
                fields.insert(digest, json!(sha(bytes)));
            } else {
                fields.remove(name);
                fields.remove(&digest);
            }
        }
    }

    fn dropped(&self, present: &HashSet<&[u8]>) -> Vec<String> {
        let mut missing = Vec::new();
        let mut listed = HashSet::new();
        let current_log = decode_bytes(&self.fields, "current_log", "current_log_sha256");
        let current_archive =
            decode_bytes(&self.fields, "current_archive", "current_archive_sha256");
        for (key, name, data) in [
            ("original_log", "log.md", Some(self.original.as_slice())),
            ("archive_bytes", self.name(), Some(self.archive.as_slice())),
            ("current_log", "log.md", current_log.as_deref()),
            ("current_archive", self.name(), current_archive.as_deref()),
        ] {
            let Some(data) = data else { continue };
            match parse_log(data, name) {
                Ok(parsed) => {
                    for entry in parsed.entries {
                        if !present.contains(entry.data.as_ref())
                            && listed.insert(entry.data.into_owned())
                        {
                            missing.push(format!(
                                "'## {} {}' (journal {key}, line {})",
                                entry.date, entry.title, entry.line
                            ));
                        }
                    }
                }
                Err(_) => missing.push(format!(
                    "{key}: could not be parsed; inspect it in the kept journal"
                )),
            }
        }
        missing
    }
}

fn decode_bytes(fields: &Json, key: &str, digest: &str) -> Option<Vec<u8>> {
    let bytes = STANDARD.decode(fields[key].as_str()?).ok()?;
    (fields[digest].as_str()? == sha(&bytes)).then_some(bytes)
}

pub(super) fn differing(
    log: &Path,
    archive: &Path,
    replacement: &[u8],
    archived: &[u8],
) -> Result<String, WikiError> {
    let mut names = Vec::new();
    for (path, wanted) in [(log, replacement), (archive, archived)] {
        if read_bytes(path)?.as_deref() != Some(wanted) {
            names.push(path.file_name().unwrap().to_string_lossy());
        }
    }
    Ok(if names.is_empty() {
        "log.md (another file now has its name)".into()
    } else {
        names.join(" and ")
    })
}

impl Wiki {
    pub fn recover(&self, resolved: bool) -> Result<String, WikiError> {
        self.open_session(true)?.recover_with(resolved, |_| Ok(()))
    }
}

impl WikiSession<'_> {
    pub(super) fn recover_with(
        &self,
        resolved: bool,
        mut fault: impl FnMut(&str) -> Result<(), WikiError>,
    ) -> Result<String, WikiError> {
        let path = self.wiki.state.join(JOURNAL);
        let Some(raw) = read_state(&self.state.join(JOURNAL), &path)? else {
            return Ok("OAH_WIKI_RECOVER_NOTHING nothing to recover".into());
        };
        let fields = parse_json(&path, &raw)?;
        if fields.is_null() {
            return Ok("OAH_WIKI_RECOVER_NOTHING nothing to recover".into());
        }
        let mut journal = Journal::decode(fields, raw).ok_or_else(|| self.corrupt())?;
        let folder = self.journal_folder(&journal)?;
        if resolved {
            return self.resolve(&journal, &folder);
        }
        let archive = folder.join(journal.name());
        let log = folder.join("log.md");
        let phase = journal.fields["phase"].as_str();
        if matches!(
            phase,
            Some("changed-after-publication" | "changed-during-recovery")
        ) {
            let which = differing(&log, &archive, &journal.replacement, &journal.archive)?;
            return Err(self.conflict(
                &folder,
                format!(
                    "{which} require manual reconciliation (reason {})",
                    phase.unwrap()
                ),
            ));
        }
        if !journal.preserves_entries() {
            return Err(self.corrupt());
        }
        let before = FileSnapshot::read(&log)?;
        let archive_now = read_bytes(&archive)?;
        let others_match = folder.is_dir()
            && archive_digests(&folder, journal.name())? == journal.fields["archive_set"];
        if let Some(before) = before.filter(|_| others_match) {
            if before.data == journal.replacement
                && archive_now.as_deref() == Some(&journal.archive)
            {
                self.revalidate(&mut journal, &log, &archive, &before, true, true)?;
                self.clear_journal(&journal.recorded)?;
                return Ok(format!(
                    "OAH_WIKI_RECOVERED already complete: {} and log.md match the journal",
                    journal.name()
                ));
            }
            if before.data == journal.original
                && (archive_now.is_none() || archive_now.as_deref() == Some(&journal.archive))
            {
                self.revalidate(
                    &mut journal,
                    &log,
                    &archive,
                    &before,
                    archive_now.is_some(),
                    false,
                )?;
                self.verify_folder(&folder)?;
                if archive_now.is_none()
                    && !publish_new(&archive, &journal.archive)?
                    && read_bytes(&archive)?.as_deref() != Some(&journal.archive)
                {
                    return Err(self.capture_conflict(
                        &mut journal,
                        &log,
                        &archive,
                        "changed-after-publication",
                    )?);
                }
                fault("archive-published")?;
                self.revalidate(&mut journal, &log, &archive, &before, true, false)?;
                let published = match self.replace_log(&log, before, &journal.replacement) {
                    Ok(published) => published,
                    Err(error) if error.code == "OAH_WIKI_CONCURRENT_EDIT" => {
                        return Err(self.capture_conflict(
                            &mut journal,
                            &log,
                            &archive,
                            "changed-after-publication",
                        )?);
                    }
                    Err(error) => return Err(error),
                };
                fault("log-replaced")?;
                self.revalidate(&mut journal, &log, &archive, &published, true, true)?;
                self.clear_journal(&journal.recorded)?;
                return Ok(format!(
                    "OAH_WIKI_RECOVERED completed: published {} and replaced log.md",
                    journal.name()
                ));
            }
        }
        Err(self.conflict(
            &folder,
            format!(
                "log.md or the archives ({} and its siblings) no longer match the journal",
                journal.name()
            ),
        ))
    }

    fn corrupt(&self) -> WikiError {
        WikiError::environment(
            "OAH_WIKI_JOURNAL_CORRUPT",
            format!(
                "{} is not a valid rollover journal. oah never resets it: compare log.md and the archives with your last commit, repair them, then move the journal away by hand.",
                self.wiki.state.join(JOURNAL).display()
            ),
        )
    }

    fn journal_folder(&self, journal: &Journal) -> Result<PathBuf, WikiError> {
        let folder = Path::new(journal.fields["wiki_dir"].as_str().unwrap());
        if !folder.is_absolute() {
            return Err(self.corrupt());
        }
        let resolved = resolve_with_missing(folder).map_err(|_| self.corrupt())?;
        #[cfg(windows)]
        let folder = paths::simplify_verbatim(folder.to_path_buf());
        if resolved != folder {
            return Err(self.corrupt());
        }
        if resolved == self.wiki.dir {
            return Ok(resolved);
        }
        let linked = git(
            &self.wiki.env,
            &self.wiki.root,
            &["worktree", "list", "--porcelain", "-z"],
        )?;
        if linked.status.success() {
            for root in linked
                .stdout
                .split(|byte| *byte == 0)
                .filter_map(|field| field.strip_prefix(b"worktree "))
            {
                let Ok(root) = paths::native_git_path(root) else {
                    continue;
                };
                let Ok(root) = paths::canonical_folder(&root) else {
                    continue;
                };
                if root != self.wiki.root
                    && resolved.starts_with(&root)
                    && let Ok(config) = super::LintConfig::load(&root)
                    && resolve_with_missing(&root.join(config.dir)).ok().as_ref() == Some(&resolved)
                {
                    return Ok(resolved);
                }
            }
        }
        Err(self.corrupt())
    }

    fn revalidate(
        &self,
        journal: &mut Journal,
        log: &Path,
        archive: &Path,
        before: &FileSnapshot,
        archive_exists: bool,
        replaced: bool,
    ) -> Result<(), WikiError> {
        let folder = log.parent().expect("wiki folder");
        let wanted = if replaced {
            &journal.replacement
        } else {
            &journal.original
        };
        if archive_digests(folder, journal.name())? != journal.fields["archive_set"]
            || read_bytes(archive)?.as_deref()
                != archive_exists.then_some(journal.archive.as_slice())
            || before.data != *wanted
            || !before.matches_path(log)?
        {
            let reason = if archive_exists {
                "changed-after-publication"
            } else {
                "changed-during-recovery"
            };
            return Err(self.capture_conflict(journal, log, archive, reason)?);
        }
        self.verify_journal(&journal.recorded)?;
        self.verify_folder(folder)
    }

    fn capture_conflict(
        &self,
        journal: &mut Journal,
        log: &Path,
        archive: &Path,
        reason: &str,
    ) -> Result<WikiError, WikiError> {
        let live_log = read_bytes(log)?;
        let live_archive = read_bytes(archive)?;
        journal.capture(reason, live_log.as_deref(), live_archive.as_deref());
        self.record_journal(journal)?;
        let which = differing(log, archive, &journal.replacement, &journal.archive)?;
        Ok(self.conflict(log.parent().unwrap(), format!("{which} or the archive set changed during recovery; detected live bytes are recorded in the journal")))
    }

    fn conflict(&self, folder: &Path, detail: String) -> WikiError {
        WikiError::environment(
            "OAH_WIKI_RECOVERY_CONFLICT",
            format!(
                "{detail}. Nothing was changed. {} keeps the original, published and live bytes (base64). Fix log.md and the archives by hand so every entry appears exactly once (in {}), then run `oah wiki recover --resolved`.",
                self.wiki.state.join(JOURNAL).display(),
                folder.display()
            ),
        )
    }

    fn resolve(&self, journal: &Journal, folder: &Path) -> Result<String, WikiError> {
        let checked = resolved_files(folder)
            .and_then(|files| {
                let missing = journal.dropped(&check_duplicates(&files).map_err(unreconciled)?);
                Ok((files, missing))
            })
            .map_err(|error| {
                if error.code == "OAH_WIKI_LOG_INVALID" {
                    unreconciled(vec![error.to_string()])
                } else {
                    error
                }
            })?;
        let (files, missing) = checked;
        let moment = chrono::Utc::now();
        let name = format!(
            "rollover-journal-{}.json",
            moment.format("%Y%m%dT%H%M%S.%6fZ")
        );
        let kept = self.state.join(RESOLVED).join(&name);
        let display = self.wiki.state.join(RESOLVED).join(name);
        let content = json!({ "version": 1, "at": stamp(moment.into()), "wiki_dir": folder,
            "phase": journal.fields["phase"], "reason": journal.fields["reason"], "archive": journal.name(),
            "files": Json::Object(files.iter().map(|(name, bytes)| (name.clone(), json!(sha(bytes)))).collect()),
            "resolved_journal": display, "dropped_entries": missing });
        let history_path = self.state.join(RESOLUTIONS);
        let history = FileSnapshot::read(&history_path)?;
        let mut history_bytes = history
            .as_ref()
            .map_or_else(Vec::new, |file| file.data.clone());
        for line in history_bytes.split_inclusive(|byte| *byte == b'\n') {
            if !line.ends_with(b"\n") || !parse_json(&history_path, line)?.is_object() {
                return Err(WikiError::environment(
                    "OAH_STATE_CORRUPT",
                    format!(
                        "{} has a malformed resolution record; repair it by hand",
                        history_path.display()
                    ),
                ));
            }
        }
        content
            .serialize(&mut serde_json::Serializer::with_formatter(
                &mut history_bytes,
                ResolutionLine,
            ))
            .expect("resolution contains JSON values");
        history_bytes.push(b'\n');
        self.verify_folder(folder)?;
        if resolved_files(folder)? != files {
            return Err(self.conflict(
                folder,
                "the log, archives or journal changed while checking reconciliation".into(),
            ));
        }
        self.verify_journal(&journal.recorded)?;
        let kept_parent = kept.parent().unwrap();
        match fs::create_dir(kept_parent) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => {
                return Err(WikiError::storage(
                    kept_parent,
                    os_error(&error, kept_parent),
                ));
            }
        }
        if paths::canonical_folder(kept_parent).ok().as_deref() != Some(kept_parent) {
            return Err(WikiError::storage(
                kept_parent,
                "resolved journal directory is a link",
            ));
        }
        if !publish_new(&kept, &journal.recorded)? {
            return Err(WikiError::storage(
                &display,
                "resolved journal already exists",
            ));
        }
        sync_folder(&self.state)?;
        self.clear_journal(&journal.recorded)?;
        self.verify_lock()?;
        if let Some(history) = history {
            fsx_write_history(&history_path, history, &history_bytes)?;
        } else if !publish_new(&history_path, &history_bytes)? {
            return Err(WikiError::storage(
                &history_path,
                "resolution history appeared during recovery",
            ));
        }
        let mut output = format!(
            "OAH_WIKI_RECOVERY_RESOLVED {} files parse and every entry appears once; the journal is kept as {}",
            files.len(),
            display.display()
        );
        if !missing.is_empty() {
            output.push_str(&format!("\nOAH_WIKI_RECOVERY_DROPPED {} entries from the journal are not in the reconciled files; their bytes stay in {}:\n  {}", missing.len(), display.display(), missing.join("\n  ")));
        }
        Ok(output)
    }
}

struct ResolutionLine;

impl serde_json::ser::Formatter for ResolutionLine {
    fn begin_array_value<W: Write + ?Sized>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W: Write + ?Sized>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.begin_array_value(writer, first)
    }

    fn begin_object_value<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }
}

fn fsx_write_history(path: &Path, before: FileSnapshot, bytes: &[u8]) -> Result<(), WikiError> {
    super::fsx::write_atomic_preserving_access(path, bytes, (&before.data, before.file))
        .map_err(|error| super::fsx_error(path, &error))?;
    Ok(())
}

fn parse_json(path: &Path, data: &[u8]) -> Result<Json, WikiError> {
    let invalid = |why| {
        WikiError::environment(
            "OAH_STATE_CORRUPT",
            format!(
                "{} is not valid UTF-8 JSON ({why}). oah never resets it; repair or remove the file by hand.",
                path.display()
            ),
        )
    };
    let text = std::str::from_utf8(data).map_err(|error| invalid(utf8_reason(data, error)))?;
    serde_json::from_str(text).map_err(|error| {
        invalid(
            crate::lease_document::core_decode_reason(text).unwrap_or_else(|| error.to_string()),
        )
    })
}

fn resolved_files(folder: &Path) -> Result<Vec<(String, Vec<u8>)>, WikiError> {
    let data = read_bytes(&folder.join("log.md"))?
        .ok_or_else(|| WikiError::refused("OAH_WIKI_LOG_INVALID", "log.md is missing"))?;
    let mut files = vec![("log.md".into(), data)];
    files.extend(archives(folder)?.into_values().collect::<BTreeMap<_, _>>());
    Ok(files)
}

fn check_duplicates(files: &[(String, Vec<u8>)]) -> Result<HashSet<&[u8]>, Vec<String>> {
    let mut seen = BTreeMap::new();
    let mut present = HashSet::new();
    let mut problems = Vec::new();
    for (name, data) in files {
        let parsed = match parse_log(data, name) {
            Ok(parsed) => parsed,
            Err(error) => {
                problems.push(error.to_string());
                break;
            }
        };
        let mut offset = data.len()
            - parsed
                .entries
                .iter()
                .map(|entry| entry.data.len())
                .sum::<usize>();
        for entry in parsed.entries {
            let raw = &data[offset..offset + entry.data.len()];
            offset += raw.len();
            present.insert(raw);
            let mut key = Vec::with_capacity(raw.len());
            for (i, byte) in raw.iter().copied().enumerate() {
                if !(byte == b'\r' && raw.get(i + 1) == Some(&b'\n')) {
                    key.push(byte);
                }
            }
            while key
                .last()
                .is_some_and(|b| matches!(b, b' ' | b'\t'..=b'\r'))
            {
                key.pop();
            }
            match seen.entry(key) {
                std::collections::btree_map::Entry::Occupied(first) => problems.push(format!(
                    "'## {} {}' is in both {} and {name}",
                    entry.date,
                    entry.title,
                    first.get()
                )),
                std::collections::btree_map::Entry::Vacant(first) => {
                    first.insert(format!("{name}:{}", entry.line));
                }
            }
        }
    }
    if problems.is_empty() {
        Ok(present)
    } else {
        Err(problems)
    }
}

fn unreconciled(problems: Vec<String>) -> WikiError {
    let suffix = if problems.len() > 10 {
        format!(" (and {} more)", problems.len() - 10)
    } else {
        String::new()
    };
    WikiError::environment(
        "OAH_WIKI_RECOVERY_CONFLICT",
        format!(
            "the wiki is not reconciled yet; nothing was changed. {}{suffix}. Fix these by hand, then run `oah wiki recover --resolved` again.",
            problems[..problems.len().min(10)].join("; ")
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGINAL: &[u8] = b"# Log\r\n\r\n<!-- OAH:LOG_INSERT_BELOW -->\r\n\r\n## 2026-01-02 Keep\r\n\r\n## 2026-01-01 Move\r\n\r\nUnterminated line";

    struct Fixture {
        _temp: tempfile::TempDir,
        wiki: Wiki,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = paths::canonical_folder(temp.path()).unwrap();
            let dir = root.join("docs/wiki");
            fs::create_dir_all(&dir).unwrap();
            fs::create_dir(root.join(".oah")).unwrap();
            fs::write(
                root.join(".oah/config.toml"),
                "[wiki]\nrollover_trigger_bytes=1\nrollover_target_bytes=30\n",
            )
            .unwrap();
            fs::write(dir.join("log.md"), ORIGINAL).unwrap();
            Self {
                wiki: Wiki {
                    env: paths::Env::new(&root).unwrap(),
                    state: root.join("state/wiki"),
                    settings: super::super::LintConfig::load(&root).unwrap(),
                    lock_options: super::super::LockOptions::default(),
                    root,
                    dir,
                },
                _temp: temp,
            }
        }

        fn staged_at(&self, stop: &str) {
            let session = self.wiki.session().unwrap();
            let date = super::super::parse_date("2026-01-04").unwrap();
            let error = session
                .rollover_with(date, true, |_| Ok(()), |step| interrupt(stop, step))
                .unwrap_err();
            assert_eq!(error.code, "TEST_INTERRUPT", "{error}");
        }

        fn log(&self) -> PathBuf {
            self.wiki.dir.join("log.md")
        }
        fn archive(&self) -> PathBuf {
            self.wiki.dir.join("log_archive_01.md")
        }
        fn journal(&self) -> PathBuf {
            self.wiki.state.join(JOURNAL)
        }
    }

    fn interrupt(stop: &str, step: &str) -> Result<(), WikiError> {
        if stop == step {
            Err(WikiError::refused("TEST_INTERRUPT", step))
        } else {
            Ok(())
        }
    }

    #[test]
    fn every_rollover_publication_boundary_replays_forward() {
        for stop in [
            "journal-written",
            "validated",
            "archive-published",
            "phase-recorded",
            "log-replaced",
        ] {
            let f = Fixture::new();
            f.staged_at(stop);
            let raw = fs::read(f.journal()).unwrap();
            let journal = Journal::decode(serde_json::from_slice(&raw).unwrap(), raw).unwrap();
            assert_eq!(journal.original, ORIGINAL, "{stop}");
            assert_eq!(
                f.archive().exists(),
                !matches!(stop, "journal-written" | "validated"),
                "{stop}"
            );
            assert_eq!(
                fs::read(f.log()).unwrap() == ORIGINAL,
                stop != "log-replaced",
                "{stop}"
            );
            let recovered = f.wiki.recover(false).unwrap();
            assert_eq!(
                recovered.contains("already complete"),
                stop == "log-replaced",
                "{stop}"
            );
            assert_eq!(fs::read(f.log()).unwrap(), journal.replacement, "{stop}");
            assert_eq!(fs::read(f.archive()).unwrap(), journal.archive, "{stop}");
            assert!(!f.journal().exists(), "{stop}");
            assert_eq!(
                f.wiki.recover(false).unwrap(),
                "OAH_WIKI_RECOVER_NOTHING nothing to recover"
            );
        }
    }

    #[test]
    fn interrupted_recovery_replays_and_late_edits_require_reconciliation() {
        for stop in ["archive-published", "log-replaced"] {
            let f = Fixture::new();
            f.staged_at("journal-written");
            let session = f.wiki.open_session(true).unwrap();
            let error = session
                .recover_with(false, |step| interrupt(stop, step))
                .unwrap_err();
            assert_eq!(error.code, "TEST_INTERRUPT", "{error}");
            drop(session);
            assert!(
                f.wiki
                    .recover(false)
                    .unwrap()
                    .starts_with("OAH_WIKI_RECOVERED ")
            );
            assert!(!f.journal().exists());
        }

        let f = Fixture::new();
        f.staged_at("journal-written");
        let edited = [ORIGINAL, b"\r\nHuman edit"].concat();
        let session = f.wiki.open_session(true).unwrap();
        let error = session
            .recover_with(false, |step| {
                assert_eq!(step, "archive-published");
                fs::write(f.log(), &edited).unwrap();
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.code, "OAH_WIKI_RECOVERY_CONFLICT", "{error}");
        drop(session);
        let fields = serde_json::from_slice::<Json>(&fs::read(f.journal()).unwrap()).unwrap();
        assert_eq!(fields["phase"], "changed-after-publication");
        assert_eq!(
            decode_bytes(&fields, "current_log", "current_log_sha256").unwrap(),
            edited
        );
        assert_eq!(fs::read(f.log()).unwrap(), edited);
        assert_eq!(
            f.wiki.recover(false).unwrap_err().code,
            "OAH_WIKI_RECOVERY_CONFLICT"
        );
    }

    #[test]
    fn rollover_leaves_early_and_late_edits_intact() {
        for (step, code) in [
            ("journal-written", "OAH_WIKI_CONCURRENT_EDIT"),
            ("log-replaced", "OAH_WIKI_RECOVERY_PENDING"),
        ] {
            let f = Fixture::new();
            let session = f.wiki.session().unwrap();
            let date = super::super::parse_date("2026-01-04").unwrap();
            let mut edited = Vec::new();
            let error = session
                .rollover_with(
                    date,
                    true,
                    |_| Ok(()),
                    |current| {
                        if current == step {
                            edited = fs::read(f.log()).unwrap();
                            edited.extend_from_slice(b"\r\nManual update\r\n");
                            fs::write(f.log(), &edited).unwrap();
                        }
                        Ok(())
                    },
                )
                .unwrap_err();
            assert_eq!(error.code, code, "{error}");
            assert_eq!(fs::read(f.log()).unwrap(), edited);
            if step == "journal-written" {
                assert!(!f.archive().exists());
                assert!(!f.journal().exists());
            } else {
                let fields =
                    serde_json::from_slice::<Json>(&fs::read(f.journal()).unwrap()).unwrap();
                assert_eq!(fields["phase"], "changed-after-publication");
                assert_eq!(
                    decode_bytes(&fields, "current_log", "current_log_sha256").unwrap(),
                    edited
                );
                assert_eq!(
                    fs::read(f.archive()).unwrap(),
                    decode_bytes(&fields, "archive_bytes", "archive_sha256").unwrap()
                );
            }
        }
    }
}
