use crate::Coded;
use crate::lease_document::{LeaseStatusSnapshotError, read_lease_status_snapshot};
use regex::Regex;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

const IN_FLIGHT: &[&str] = &["created", "prepared", "queued", "running"];
const TERMINAL: &[&str] = &["finished", "failed", "timed_out", "refused", "lost"];

pub fn readiness(state: &Path) -> Option<String> {
    let snapshot = read_lease_status_snapshot(state, now_stamp).map_err(lease_error);
    let snapshot = match snapshot {
        Ok(snapshot) => snapshot,
        Err(reason) => return Some(reason),
    };
    if let Some(raw) = snapshot.raw() {
        if let Ok(document) = crate::lease_document::read_lease_document(Some(raw)) {
            let mut holders: Vec<_> = document
                .records
                .iter()
                .zip(snapshot.entries())
                .filter_map(|(record, status)| {
                    if status.stale {
                        None
                    } else {
                        std::str::from_utf8(&record.task).ok().map(str::to_owned)
                    }
                })
                .collect();
            holders.sort();
            if !holders.is_empty() {
                return Some(format!("task {} holds a lease", holders.join(", ")));
            }
        }
    }
    check_runs(state)
}

fn now_stamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn lease_error(error: LeaseStatusSnapshotError) -> String {
    match error {
        LeaseStatusSnapshotError::Storage(error) => {
            format!("the lease records cannot be read ({})", error.code())
        }
        LeaseStatusSnapshotError::Comparison(_) => {
            "the lease records cannot be read (ValueError)".into()
        }
    }
}

fn check_runs(state: &Path) -> Option<String> {
    let root = match fs::canonicalize(state) {
        Ok(root) => root,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => state.to_path_buf(),
        Err(error) => {
            return Some(format!(
                "the run records cannot be read ({})",
                io_name(&error)
            ));
        }
    };
    let runs = root.join("runs");
    let metadata = match fs::symlink_metadata(&runs) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            return Some(format!(
                "the run records cannot be read ({})",
                io_name(&error)
            ));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Some("the run records cannot be read (RunError)".into());
    }
    let mut tasks = match entries(&runs) {
        Ok(entries) => entries,
        Err(error) => {
            return Some(format!(
                "the run records cannot be read ({})",
                io_name(&error)
            ));
        }
    };
    tasks.sort_by_key(|entry| entry.file_name());
    for task_entry in tasks {
        let task_name = task_entry.file_name().to_string_lossy().into_owned();
        let task_path = task_entry.path();
        if !task_id_valid(&task_name) || !safe_dir(&task_path, &root) {
            return Some("the run records cannot be read (RunError)".into());
        }
        let mut runs = match entries(&task_path) {
            Ok(entries) => entries,
            Err(error) => {
                return Some(format!(
                    "the run records cannot be read ({})",
                    io_name(&error)
                ));
            }
        };
        runs.sort_by_key(|entry| entry.file_name());
        for entry in runs {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if !safe_entry(&path, &root) {
                return Some("the run records cannot be read (RunError)".into());
            }
            if name == "intent-binding.json" && path.is_file() {
                continue;
            }
            if name.starts_with('.') && name.ends_with(".tmp") {
                return Some(format!("a run of task {task_name} is being created"));
            }
            if !run_id_valid(&name) {
                return Some(format!("task {task_name} holds an unrecognized run path"));
            }
            let status = run_status(&path, &root);
            if !status
                .as_deref()
                .is_some_and(|value| TERMINAL.contains(&value))
            {
                let shown = status
                    .as_deref()
                    .filter(|value| IN_FLIGHT.contains(value))
                    .unwrap_or("unreadable");
                return Some(format!("run {name} of task {task_name} is {shown}"));
            }
        }
    }
    None
}

fn entries(path: &Path) -> std::io::Result<Vec<fs::DirEntry>> {
    fs::read_dir(path)?.collect()
}

fn safe_dir(path: &Path, root: &Path) -> bool {
    !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
        && fs::canonicalize(path).is_ok_and(|actual| actual.starts_with(root))
}

fn safe_entry(path: &Path, root: &Path) -> bool {
    !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
        && fs::canonicalize(path).is_ok_and(|actual| actual.starts_with(root))
}

fn run_status(path: &Path, root: &Path) -> Option<String> {
    if !safe_dir(path, root) || !path.is_dir() {
        return None;
    }
    let result = path.join("result.json");
    if fs::symlink_metadata(&result).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return None;
    }
    let actual = fs::canonicalize(&result).ok()?;
    if !actual.starts_with(root) {
        return None;
    }
    let data: Value = serde_json::from_slice(&fs::read(result).ok()?).ok()?;
    data.get("status")?.as_str().map(str::to_owned)
}

fn run_id_valid(name: &str) -> bool {
    static RUN_ID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\Ar[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}\z").unwrap());
    RUN_ID.is_match(name)
}

fn task_id_valid(name: &str) -> bool {
    static TASK_ID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._-]{0,63}\z").unwrap());
    TASK_ID.is_match(name)
}

fn io_name(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "PermissionError",
        std::io::ErrorKind::NotFound => "FileNotFoundError",
        std::io::ErrorKind::NotADirectory => "NotADirectoryError",
        std::io::ErrorKind::IsADirectory => "IsADirectoryError",
        _ => "OSError",
    }
}

#[cfg(test)]
mod tests {
    use super::readiness;
    use std::fs;

    #[test]
    fn missing_runs_are_ready_and_created_run_defers() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(readiness(temp.path()), None);
        let run = temp.path().join("runs/task/r20260101T010101Z-0123abcd");
        fs::create_dir_all(&run).unwrap();
        fs::write(run.join("result.json"), br#"{"status":"created"}"#).unwrap();
        assert_eq!(
            readiness(temp.path()).as_deref(),
            Some("run r20260101T010101Z-0123abcd of task task is created")
        );
        fs::write(run.join("result.json"), br#"{"status":"finished"}"#).unwrap();
        assert_eq!(readiness(temp.path()), None);
    }

    #[test]
    fn temporary_and_unrecognized_paths_defer() {
        let temp = tempfile::tempdir().unwrap();
        let task = temp.path().join("runs/task");
        fs::create_dir_all(&task).unwrap();
        fs::create_dir(task.join(".r20260101T010101Z-0123abcd.tmp")).unwrap();
        assert_eq!(
            readiness(temp.path()).as_deref(),
            Some("a run of task task is being created")
        );
        fs::remove_dir(task.join(".r20260101T010101Z-0123abcd.tmp")).unwrap();
        fs::create_dir(task.join("not-a-run")).unwrap();
        assert_eq!(
            readiness(temp.path()).as_deref(),
            Some("task task holds an unrecognized run path")
        );
    }
}
