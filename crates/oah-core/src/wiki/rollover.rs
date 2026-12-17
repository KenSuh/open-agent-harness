use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Local, TimeZone, Utc};
use serde_json::{Value as Json, json};

use super::log::{self, Archives, Plan, Rollover};
use super::recovery::{Journal, differing};
use super::{
    JOURNAL, LogDate, LogEntry, Wiki, WikiError, WikiSession, fsx, fsx_error, os_error, paths,
    posix,
};
use crate::lease_document::{LeaseStatusSnapshotError, with_lease_status_entries};

#[derive(Debug)]
pub struct RolloverResult {
    pub line: String,
    pub archive: Option<PathBuf>,
}

fn date_at(now: DateTime<Utc>, local: &impl TimeZone, windows_tz: Option<&OsStr>) -> LogDate {
    if windows_tz == Some(OsStr::new("UTC")) {
        now.date_naive()
    } else {
        now.with_timezone(local).date_naive()
    }
}

impl Wiki {
    pub(crate) fn today(&self) -> LogDate {
        // Python's Windows CRT honors TZ=UTC. Chrono's Windows Local uses the OS time zone.
        let windows_tz = if cfg!(windows) {
            self.env.var("TZ")
        } else {
            None
        };
        date_at(Utc::now(), &Local, windows_tz)
    }

    pub fn log(
        &self,
        title: &str,
        body: &str,
        today: Option<LogDate>,
    ) -> Result<LogEntry<'static>, WikiError> {
        let today = today.unwrap_or_else(|| self.today());
        self.session()?.log(title, body, today)
    }

    pub fn rollover(&self, apply: bool) -> Result<RolloverResult, WikiError> {
        let today = self.today();
        let session = self.session()?;
        session.rollover(today, apply, |plan| {
            self.require_rollover_lease(&plan.archive_name)
        })
    }

    fn require_rollover_lease(&self, archive: &str) -> Result<(), WikiError> {
        let prefix = self
            .dir
            .strip_prefix(&self.root)
            .expect("validated wiki directory");
        let outputs = [posix(&prefix.join("log.md")), posix(&prefix.join(archive))];
        let state = self.state.parent().expect("wiki state has a parent");
        let covered = with_lease_status_entries(
            &self.env.cwd().join(state),
            || chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
            |_, entries| {
                entries.iter().filter(|entry| !entry.stale).any(|entry| {
                    let worktree = entry.worktree();
                    let Ok(worktree) = paths::native_git_path(&worktree) else {
                        return false;
                    };
                    if paths::canonical_folder(&self.env.cwd().join(worktree))
                        .ok()
                        .as_ref()
                        != Some(&self.root)
                    {
                        return false;
                    }
                    entry
                        .core_field("scope")
                        .and_then(|field| serde_json::from_str::<Vec<String>>(field).ok())
                        .is_some_and(|scope| {
                            let scope: Vec<_> = scope.iter().map(String::as_str).collect();
                            crate::scope::outside(&scope, outputs.iter().map(String::as_str))
                                .is_empty()
                        })
                })
            },
        )
        .map_err(|error| match error {
            LeaseStatusSnapshotError::Storage(error) => WikiError::environment(
                crate::Coded::code(&error),
                error
                    .status_diagnostic(Some(state))
                    .split_once(": ")
                    .map_or_else(String::new, |(_, detail)| detail.to_owned()),
            ),
            LeaseStatusSnapshotError::Comparison(error) => {
                WikiError::environment("OAH_STATE_CORRUPT", error.to_string())
            }
        })?;
        if !covered {
            return Err(WikiError::refused(
                "OAH_WIKI_LEASE_REQUIRED",
                format!(
                    "`oah wiki rollover --apply` writes {} and {}, and no active lease in this worktree covers both. Nothing was written. Take one first, for example `oah start --task <task> --agent <you> --scope {}`, or let `oah wiki maintain --task <task>` roll the log over under the wiki lock.",
                    outputs[0],
                    outputs[1],
                    self.relative_dir()
                ),
            ));
        }
        Ok(())
    }
}

impl WikiSession<'_> {
    pub(crate) fn log(
        &self,
        title: &str,
        body: &str,
        today: LogDate,
    ) -> Result<LogEntry<'static>, WikiError> {
        let path = self.wiki.dir.join("log.md");
        let before = required_log(&path)?;
        let title = log::validate_title(title)?;
        let (updated, entry) = log::add_entry(&before.data, title, body, today)?;
        self.replace_log(&path, before, &updated)?;
        Ok(entry)
    }

    pub(crate) fn rollover(
        &self,
        today: LogDate,
        apply: bool,
        before_write: impl FnOnce(&Plan) -> Result<(), WikiError>,
    ) -> Result<RolloverResult, WikiError> {
        self.rollover_with(today, apply, before_write, |_| Ok(()))
    }

    pub(super) fn rollover_with(
        &self,
        today: LogDate,
        apply: bool,
        before_write: impl FnOnce(&Plan) -> Result<(), WikiError>,
        mut fault: impl FnMut(&str) -> Result<(), WikiError>,
    ) -> Result<RolloverResult, WikiError> {
        let folder = &self.wiki.dir;
        let log_path = folder.join("log.md");
        let original = required_log(&log_path)?;
        let archives = archives(folder)?;
        let settings = &self.wiki.settings;
        let plan = match log::plan(
            &original.data,
            &archives,
            &settings.rollover_trigger_bytes,
            &settings.rollover_target_bytes,
            today,
        )? {
            Rollover::Plan(plan) => plan,
            Rollover::NoOp(reason) => {
                return Ok(RolloverResult {
                    line: format!("OAH_WIKI_ROLLOVER_NOOP {reason}"),
                    archive: None,
                });
            }
        };
        if !apply {
            return Ok(RolloverResult {
                line: format!(
                    "OAH_WIKI_ROLLOVER_PLAN {} (dry run: nothing written; `oah wiki rollover --apply` writes it)",
                    plan.summary
                ),
                archive: None,
            });
        }
        before_write(&plan)?;
        let archive_path = folder.join(&plan.archive_name);
        let snapshot = digests(&archives, "");
        let mut journal = Journal::staged(folder, &original.data, &plan, &snapshot)?;
        self.verify_folder(folder)?;
        if !publish_new(&self.state.join(JOURNAL), &journal.recorded)? {
            return Err(WikiError::environment(
                "OAH_WIKI_RECOVERY_PENDING",
                format!(
                    "{} appeared while preparing rollover. Run `oah wiki recover`, then retry.",
                    self.wiki.state.join(JOURNAL).display()
                ),
            ));
        }
        fault("journal-written")?;
        if !original.matches_path(&log_path)? || archive_digests(folder, "")? != snapshot {
            self.clear_journal(&journal.recorded)?;
            return Err(preparing_conflict());
        }
        fault("validated")?;
        self.verify_journal(&journal.recorded)?;
        self.verify_folder(folder)?;
        if !publish_new(&archive_path, &plan.archive)? {
            self.clear_journal(&journal.recorded)?;
            return Err(WikiError::refused(
                "OAH_WIKI_CONCURRENT_EDIT",
                format!(
                    "{} appeared while rollover was running; nothing was replaced. Retry.",
                    plan.archive_name
                ),
            ));
        }
        fault("archive-published")?;
        journal.fields["phase"] = json!("archive-published");
        self.record_journal(&mut journal)?;
        fault("phase-recorded")?;
        let changed = || -> Result<bool, WikiError> {
            Ok(archive_digests(folder, &plan.archive_name)? != snapshot
                || read_bytes(&archive_path)?.as_deref() != Some(&plan.archive))
        };
        if changed()? || !original.matches_path(&log_path)? {
            return Err(self.record_publication_conflict(journal, &log_path, &archive_path)?);
        }
        self.verify_journal(&journal.recorded)?;
        let published = match self.replace_log(&log_path, original, &plan.log) {
            Ok(published) => published,
            Err(error) if error.code == "OAH_WIKI_CONCURRENT_EDIT" => {
                return Err(self.record_publication_conflict(journal, &log_path, &archive_path)?);
            }
            Err(error) => return Err(error),
        };
        fault("log-replaced")?;
        if !changed()? && published.matches_path(&log_path)? && published.data == plan.log {
            self.clear_journal(&journal.recorded)?;
            return Ok(RolloverResult {
                line: format!("OAH_WIKI_ROLLED_OVER {}", plan.summary),
                archive: Some(archive_path),
            });
        }
        Err(self.record_publication_conflict(journal, &log_path, &archive_path)?)
    }

    fn record_publication_conflict(
        &self,
        mut journal: Journal,
        log: &Path,
        archive: &Path,
    ) -> Result<WikiError, WikiError> {
        let live_log = read_bytes(log)?.unwrap_or_default();
        let live_archive = read_bytes(archive)?;
        journal.capture(
            "changed-after-publication",
            Some(&live_log),
            live_archive.as_deref(),
        );
        self.record_journal(&mut journal)?;
        let which = differing(log, archive, &journal.replacement, &journal.archive)?;
        Ok(WikiError::environment(
            "OAH_WIKI_RECOVERY_PENDING",
            format!(
                "{which} changed right after rollover published them. No file was touched; the live bytes are recorded in {} (reason changed-after-publication). Run `oah wiki recover` for what to reconcile.",
                self.wiki.state.join(JOURNAL).display()
            ),
        ))
    }

    pub(super) fn verify_folder(&self, folder: &Path) -> Result<(), WikiError> {
        self.verify_lock()?;
        if paths::canonical_folder(folder).ok().as_deref() != Some(folder) {
            return Err(WikiError::storage(folder, "wiki directory changed"));
        }
        Ok(())
    }

    pub(super) fn replace_log(
        &self,
        path: &Path,
        before: FileSnapshot,
        bytes: &[u8],
    ) -> Result<FileSnapshot, WikiError> {
        self.verify_folder(path.parent().expect("log has a parent"))?;
        fsx::write_atomic_preserving_access(path, bytes, (&before.data, before.file)).map_err(
            |error| {
                if error
                    .io_error()
                    .is_some_and(|io| io.kind() == io::ErrorKind::InvalidData)
                    || error.kind() == fsx::FsxErrorKind::Unverified
                        && read_bytes(path).is_ok_and(|actual| actual.as_deref() != Some(bytes))
                {
                    log_edit_conflict()
                } else {
                    fsx_error(path, &error)
                }
            },
        )?;
        FileSnapshot::read(path)?
            .filter(|current| current.data == bytes)
            .ok_or_else(log_edit_conflict)
    }

    pub(super) fn verify_journal(&self, expected: &[u8]) -> Result<(), WikiError> {
        self.verify_lock()?;
        let path = self.state.join(JOURNAL);
        if read_bytes(&path)?.as_deref() != Some(expected) {
            return Err(WikiError::environment(
                "OAH_WIKI_RECOVERY_PENDING",
                format!(
                    "{} changed during the wiki command. Run `oah wiki recover` to check the current journal.",
                    self.wiki.state.join(JOURNAL).display()
                ),
            ));
        }
        Ok(())
    }

    pub(super) fn record_journal(&self, journal: &mut Journal) -> Result<(), WikiError> {
        self.verify_journal(&journal.recorded)?;
        self.publish(JOURNAL, &journal.fields)?;
        journal.recorded = journal.bytes();
        Ok(())
    }

    pub(super) fn clear_journal(&self, expected: &[u8]) -> Result<(), WikiError> {
        self.verify_journal(expected)?;
        let path = self.state.join(JOURNAL);
        fs::remove_file(&path)
            .map_err(|error| WikiError::storage(&path, os_error(&error, &path)))?;
        sync_folder(&self.state)
    }
}

fn preparing_conflict() -> WikiError {
    WikiError::refused(
        "OAH_WIKI_CONCURRENT_EDIT",
        "log.md or an archive changed while rollover was preparing; nothing was published. Retry when no one is editing the log.",
    )
}

fn log_edit_conflict() -> WikiError {
    WikiError::refused(
        "OAH_WIKI_CONCURRENT_EDIT",
        "log.md changed during publication; check the current log before retrying.",
    )
}

pub(super) struct FileSnapshot {
    pub data: Vec<u8>,
    pub(super) file: File,
    revision: (u64, u64, u64, SystemTime),
}

impl FileSnapshot {
    pub(super) fn read(path: &Path) -> Result<Option<Self>, WikiError> {
        let error_at = |error| WikiError::storage(path, os_error(&error, path));
        let (mut file, meta) = match fsx::open_regular(path) {
            Ok(value) => value,
            Err(fsx::RegularOpenError::Inspect(error) | fsx::RegularOpenError::Open(error))
                if error.kind() == io::ErrorKind::NotFound =>
            {
                return Ok(None);
            }
            Err(fsx::RegularOpenError::Inspect(error) | fsx::RegularOpenError::Open(error)) => {
                return Err(error_at(error));
            }
        };
        #[cfg(unix)]
        let (device, id) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(windows)]
        let (device, id) = {
            let info = winapi_util::file::information(&file).map_err(error_at)?;
            (info.volume_serial_number(), info.file_index())
        };
        let revision = (device, id, meta.len(), meta.modified().map_err(error_at)?);
        let mut data = Vec::new();
        file.read_to_end(&mut data).map_err(error_at)?;
        Ok(Some(Self {
            data,
            file,
            revision,
        }))
    }

    pub fn matches_path(&self, path: &Path) -> Result<bool, WikiError> {
        Ok(Self::read(path)?
            .is_some_and(|current| current.revision == self.revision && current.data == self.data))
    }
}

pub(super) fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, WikiError> {
    super::read_state(path, path)
}

fn required_log(path: &Path) -> Result<FileSnapshot, WikiError> {
    if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(missing_log(path));
    }
    FileSnapshot::read(path)?.ok_or_else(|| missing_log(path))
}

fn missing_log(path: &Path) -> WikiError {
    WikiError::environment(
        "OAH_WIKI_MISSING",
        format!(
            "{} does not exist. Run `oah init` to scaffold the wiki files, then retry.",
            path.display()
        ),
    )
}

pub(super) fn archives(folder: &Path) -> Result<Archives, WikiError> {
    let mut paths = fs::read_dir(folder)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<io::Result<Vec<_>>>()
        })
        .map_err(|error| WikiError::storage(folder, os_error(&error, folder)))?;
    paths.sort_unstable();
    archives_from_paths(&paths)
}

pub(super) fn archives_from_paths(paths: &[PathBuf]) -> Result<Archives, WikiError> {
    let mut found = BTreeMap::new();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let Some(digits) = log::archive_digits(name) else {
            continue;
        };
        if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        let Some(data) = read_bytes(path)? else {
            continue;
        };
        let number = digits.parse().expect("archive name contains ASCII digits");
        if digits.len() < 2 || digits.bytes().all(|b| b == b'0') || found.contains_key(&number) {
            return Err(WikiError::refused(
                "OAH_WIKI_LOG_INVALID",
                format!(
                    "{name} does not fit the archive numbering of {}NN.md (each number once, starting at 01); rename it by hand, then retry",
                    log::ARCHIVE_PREFIX
                ),
            ));
        }
        found.insert(number, (name.to_owned(), data));
    }
    Ok(found)
}

pub(super) fn archive_digests(folder: &Path, skip: &str) -> Result<Json, WikiError> {
    Ok(digests(&archives(folder)?, skip))
}

fn digests(archives: &Archives, skip: &str) -> Json {
    Json::Object(
        archives
            .values()
            .filter(|(name, _)| name != skip)
            .map(|(name, bytes)| (name.clone(), json!(sha(bytes))))
            .collect(),
    )
}

pub(super) fn sha(bytes: &[u8]) -> String {
    fsx::Fingerprint::of(bytes).to_hex()
}

pub(crate) fn publish_new(path: &Path, bytes: &[u8]) -> Result<bool, WikiError> {
    let parent = path.parent().expect("wiki file has a parent");
    let publish = || -> io::Result<bool> {
        #[cfg(unix)]
        let mut temp = {
            use std::os::unix::fs::PermissionsExt;
            tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o666))
                .tempfile_in(parent)?
        };
        #[cfg(not(unix))]
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(path) {
            Ok(_) => Ok(true),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error.error),
        }
    };
    let created = publish().map_err(|error| WikiError::storage(path, os_error(&error, path)))?;
    if created {
        sync_folder(parent)?;
    }
    Ok(created)
}

pub(super) fn sync_folder(folder: &Path) -> Result<(), WikiError> {
    #[cfg(unix)]
    File::open(folder)
        .and_then(|file| file.sync_all())
        .map_err(|error| WikiError::storage(folder, os_error(&error, folder)))?;
    let _ = folder;
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    #[test]
    fn windows_utc_rolls_the_date_at_utc_midnight() {
        let kst = FixedOffset::east_opt(9 * 3600).unwrap();
        let before = Utc.with_ymd_and_hms(2026, 12, 15, 23, 59, 59).unwrap();
        let midnight = Utc.with_ymd_and_hms(2026, 12, 16, 0, 0, 0).unwrap();
        let dec_15 = LogDate::from_ymd_opt(2026, 12, 15).unwrap();
        let dec_16 = LogDate::from_ymd_opt(2026, 12, 16).unwrap();
        let explicit_utc = Some(OsStr::new("UTC"));

        assert_eq!(date_at(before, &kst, explicit_utc), dec_15);
        assert_eq!(date_at(midnight, &kst, explicit_utc), dec_16);
        assert_eq!(date_at(before, &kst, None), dec_16);
        assert_eq!(date_at(before, &kst, Some(OsStr::new("KST-9"))), dec_16);
    }
}
