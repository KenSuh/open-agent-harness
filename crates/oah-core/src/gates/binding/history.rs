use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::io;

use serde_json::Value;

use super::{
    BindingStore, HISTORY_DIR, history, malformed_history, read_bounded, safe_directory, state_dir,
};
use crate::Coded;
use crate::fsx::{self, Fingerprint, LockOptions};
use crate::gates::{tools::ToolError, valid_task};
use crate::intent::python_repr;
use crate::lease_document::{StateLock, StateLockError};
use crate::paths::{Env, Project, ProjectKind};
use crate::python_json::{self, Node};

type CommandResult<T> = Result<T, (u8, String)>;

pub fn read_task_gate_history(
    project: &Project,
    task: &str,
    page: Option<&str>,
    json: bool,
) -> CommandResult<String> {
    let store = task_store(project, task)?;
    let bytes = match page {
        Some(digest) => archived_page(&store, digest).map_err(refused)?,
        None => {
            store.check_directories().map_err(refused)?;
            let bytes = read_bounded(&store.path).map_err(refused)?;
            bytes.unwrap_or_else(|| b"{}".to_vec())
        }
    };
    let text = page_text(&bytes).map_err(refused)?;
    validate_history(text).map_err(refused)?;
    let document = python_json::parse(text).map_err(|_| refused(json_error()))?;
    let data = document.root();
    let mut output = String::new();
    if json {
        writeln!(output, "{{\n  \"page\": \"{}\",", page.unwrap_or("live")).unwrap();
        render_field(&mut output, "history", data.get("design_history"), "[]")?;
        output.push_str(",\n");
        render_field(
            &mut output,
            "archive_head",
            data.get("design_archive_head"),
            "null",
        )?;
        if page.is_some() {
            output.push_str(",\n");
            render_field(&mut output, "ledgers", data.get("ledgers"), "null")?;
        }
        output.push_str("\n}\n");
    } else {
        let head = data
            .get("design_archive_head")
            .and_then(|head| head.get("sha256"));
        let previous = head.map_or_else(|| "none".into(), |value| display(Some(value)));
        let entries = data
            .get("design_history")
            .and_then(Node::items)
            .into_iter()
            .flatten();
        let entries: Vec<_> = entries.collect();
        writeln!(
            output,
            "OAH_GATE_HISTORY task={task} page={} entries={} previous={previous}",
            page.unwrap_or("live"),
            entries.len()
        )
        .unwrap();
        for item in entries {
            let title = item
                .get("title")
                .filter(|title| title.truthy())
                .or_else(|| item.get("id").filter(|id| id.truthy()));
            writeln!(
                output,
                "  {} {} recorded={}",
                display(item.get("kind")),
                title.map_or_else(String::new, |title| display(Some(title))),
                display(item.get("recorded_at"))
            )
            .unwrap();
        }
    }
    Ok(output)
}

pub fn restore_task_gate_history(
    env: &Env,
    project: &Project,
    task: &str,
    digest: &str,
    expect_current: Option<&str>,
) -> CommandResult<String> {
    let store = task_store(project, task)?;
    if env.var("OAH_WORKER").is_some_and(|value| value == "1") {
        return Err(refused(ToolError::new(
            "OAH_DESIGN_WORKER_REFUSED",
            "dispatched workers do not restore gate history; nothing was changed",
        )));
    }
    let expected = expect_current.ok_or_else(|| refused(invalid(
        "--restore-gate-history needs --expect-current (the live file's sha256 hex now, or 'absent')",
    )))?;
    let bytes = archived_page(&store, digest).map_err(refused)?;
    validate_history(page_text(&bytes).map_err(refused)?).map_err(refused)?;

    let state = state_dir(project);
    let lock_name = OsStr::new(".lock");
    if fs::symlink_metadata(state.join(lock_name))
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    {
        expect_live(&store, expected)?;
    }
    let lock =
        StateLock::acquire_named(state, lock_name, LockOptions::default()).map_err(|error| {
            let message = if matches!(error, StateLockError::Timeout) {
                format!(
                    "{}: another oah command holds {}; waited 10s",
                    error.code(),
                    state.join(lock_name).display()
                )
            } else {
                format!("{}: {}", error.code(), error.message())
            };
            (69, message)
        })?;
    store.check_directories().map_err(refused)?;
    let current = expect_live(&store, expected)?;
    lock.verify_named(state, lock_name)
        .map_err(|error| refused(super::storage(error)))?;
    fsx::write_private_atomic(&store.path, &bytes).map_err(|error| (69, error.to_string()))?;
    if read_bounded(&store.path).map_err(refused)?.as_deref() != Some(bytes.as_slice()) {
        return Err(refused(invalid(
            "the live gate file differs from the restored archive page on read-back",
        )));
    }
    Ok(format!(
        "OAH_GATE_HISTORY_RESTORED task={task} from={digest} replaced={current}: the live file now holds that page's exact bytes; run oah gates check to refresh current evidence\n"
    ))
}

fn expect_live(store: &BindingStore, expected: &str) -> CommandResult<String> {
    let current = read_bounded(&store.path)
        .map_err(refused)?
        .map_or_else(|| "absent".into(), |live| Fingerprint::of(&live).to_hex());
    if current != expected {
        return Err(refused(invalid(format!(
            "the live gate file is {current}, not {expected}; nothing was changed"
        ))));
    }
    Ok(current)
}

fn task_store(project: &Project, task: &str) -> CommandResult<BindingStore> {
    if !matches!(project.kind, ProjectKind::Git { .. }) {
        return Err((
            69,
            format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                project.root.display()
            ),
        ));
    }
    crate::wiki::design_read_dir(&project.root)
        .map_err(|error| (error.exit_code(), error.to_string()))?;
    if !valid_task(task) {
        return Err((
            1,
            format!(
                "OAH_TASK_INVALID: {}: use letters, digits, '.', '_' or '-' (max 64)",
                python_repr(task)
            ),
        ));
    }
    Ok(BindingStore::new(state_dir(project), task))
}

fn archived_page(store: &BindingStore, digest: &str) -> Result<Vec<u8>, ToolError> {
    let fingerprint = Fingerprint::from_hex(digest)
        .ok_or_else(|| invalid("an archive page is named by its 64-hex sha256"))?;
    store.check_directories()?;
    let folder = store.path.with_file_name(HISTORY_DIR);
    safe_directory(&folder)?;
    let corrupt = || {
        invalid(format!(
            "archive page {digest} does not match its digest; it was changed and is not used"
        ))
    };
    let bytes = read_bounded(&folder.join(format!("{digest}.json")))
        .map_err(|error| {
            if error.code == "OAH_GATES_CURRENT_TOO_LARGE" {
                corrupt()
            } else {
                error
            }
        })?
        .ok_or_else(|| invalid(format!("archive page {digest} is missing")))?;
    if Fingerprint::of(&bytes) != fingerprint {
        return Err(corrupt());
    }
    Ok(bytes)
}

fn page_text(bytes: &[u8]) -> Result<&str, ToolError> {
    std::str::from_utf8(bytes)
        .map_err(|_| invalid("the gate history cannot be read (UnicodeDecodeError)"))
}

fn validate_history(text: &str) -> Result<(), ToolError> {
    let data: Value = serde_json::from_str(text).map_err(|_| json_error())?;
    if !data.is_object() {
        return Err(malformed_history());
    }
    history(&data)?;
    Ok(())
}

fn render_field(
    output: &mut String,
    key: &str,
    data: Option<Node<'_>>,
    default: &str,
) -> CommandResult<()> {
    write!(output, "  \"{key}\": ").unwrap();
    if let Some(data) = data {
        data.write_pretty(1, output)
            .map_err(|_| refused(json_error()))?;
    } else {
        output.push_str(default);
    }
    Ok(())
}

fn display(node: Option<Node<'_>>) -> String {
    node.and_then(Node::python_text)
        .unwrap_or_else(|| "None".into())
}

fn json_error() -> ToolError {
    invalid("the gate history cannot be read (JSONDecodeError)")
}

fn invalid(detail: impl Into<String>) -> ToolError {
    ToolError::new("OAH_GATES_HISTORY_INVALID", detail)
}

fn refused(error: ToolError) -> (u8, String) {
    (1, error.to_string())
}
