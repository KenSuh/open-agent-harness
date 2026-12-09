mod os;

use crate::paths::Env;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const FORWARDED_ENV: [&str; 9] = [
    "ORCA_TERMINAL_HANDLE",
    "ORCA_AGENT_SESSION_ID",
    "TERM_PROGRAM",
    "CI",
    "GITHUB_ACTIONS",
    "OAH_UNATTENDED",
    "ORCA_DISPATCH_ID",
    "ORCA_AUTOMATION_ID",
    "ORCA_AUTOMATION_RUN_ID",
];

pub fn interactive(env: &Env) -> bool {
    eligible(env, true)
}

pub fn interactive_setup(env: &Env) -> bool {
    eligible(env, false)
}

fn eligible(env: &Env, needs_agent: bool) -> bool {
    if env.vars().any(|(name, value)| {
        let key = name.to_string_lossy().to_ascii_uppercase();
        !value.is_empty()
            && (key.starts_with("MAH_ORCA_")
                || key.starts_with("ORCA_ORCHESTRATION_")
                || matches!(
                    key.as_str(),
                    "CI" | "GITHUB_ACTIONS"
                        | "OAH_UNATTENDED"
                        | "ORCA_DISPATCH_ID"
                        | "ORCA_AUTOMATION_ID"
                        | "ORCA_AUTOMATION_RUN_ID"
                ))
    }) {
        return false;
    }
    match os::terminal_host(env, needs_agent) {
        Some(os::Host::Orca) => env
            .non_empty("ORCA_TERMINAL_HANDLE")
            .and_then(|handle| handle.to_str())
            .filter(|handle| handle.starts_with("term_"))
            .is_some_and(|handle| orca_user_terminal(env, handle)),
        Some(os::Host::Desktop) => {
            env.non_empty("ORCA_TERMINAL_HANDLE").is_none()
                && env.non_empty("ORCA_AGENT_SESSION_ID").is_none()
                && !env
                    .var("TERM_PROGRAM")
                    .is_some_and(|name| name.eq_ignore_ascii_case("orca"))
        }
        None => false,
    }
}

fn orca_program(env: &Env) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let candidates = [
        Some(PathBuf::from(
            "/Applications/Orca.app/Contents/Resources/bin/orca",
        )),
        crate::paths::user_home(env)
            .ok()
            .map(|home| home.join("Applications/Orca.app/Contents/Resources/bin/orca")),
    ];
    #[cfg(windows)]
    let candidates = ["ProgramFiles", "LOCALAPPDATA"].map(|name| {
        let root = PathBuf::from(env.non_empty(name)?);
        let folder = if name == "LOCALAPPDATA" {
            "Programs/Orca"
        } else {
            "Orca"
        };
        root.is_absolute()
            .then(|| root.join(folder).join("resources/bin/orca.exe"))
    });
    #[cfg(target_os = "linux")]
    let candidates = {
        let _ = env;
        [
            Some(PathBuf::from("/opt/Orca/resources/bin/orca")),
            Some(PathBuf::from("/usr/bin/orca-ide")),
        ]
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let candidates: [Option<PathBuf>; 0] = {
        let _ = env;
        []
    };
    candidates.into_iter().flatten().find(|path| path.is_file())
}

fn orca_user_terminal(env: &Env, handle: &str) -> bool {
    let Some(program) = orca_program(env) else {
        return false;
    };
    let Ok(mut all_runs_environment) = Env::new(env.cwd()) else {
        return false;
    };
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "SystemRoot",
        "WINDIR",
        "TMPDIR",
        "TEMP",
    ] {
        if let Some(value) = env.var(key) {
            all_runs_environment.set(key, value);
        }
    }
    #[cfg(unix)]
    all_runs_environment.set("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    let Some(terminal) = orca_result(
        &all_runs_environment,
        &program,
        &["terminal", "show", "--terminal", handle],
    ) else {
        return false;
    };
    let terminal = &terminal["terminal"];
    if terminal["handle"] != handle
        || terminal["executionHostId"] != "local"
        || terminal["connected"] != true
        || terminal["writable"] != true
        || terminal["orphaned"] != false
    {
        return false;
    }
    let Some(identity) = TerminalIdentity::read(terminal) else {
        return false;
    };
    std::thread::scope(|scope| {
        let automation =
            scope.spawn(|| no_matching_automation(&all_runs_environment, &program, &identity));
        let states = [
            "active",
            "reclaimable",
            "retained",
            "release_pending",
            "release_unknown",
        ];
        let checks = states.map(|state| {
            let local = &all_runs_environment;
            let program = &program;
            scope.spawn(move || no_matching_worker(local, program, state, handle))
        });
        checks
            .map(|check| check.join().unwrap_or(false))
            .into_iter()
            .all(|matched| matched)
            && automation.join().unwrap_or(false)
    })
}

struct TerminalIdentity<'a> {
    tab: &'a str,
    pane: String,
    pty: &'a str,
    workspace: &'a str,
}

impl<'a> TerminalIdentity<'a> {
    fn read(terminal: &'a Value) -> Option<Self> {
        let tab = text_field(terminal, "tabId")?;
        let leaf = text_field(terminal, "leafId")?;
        Some(Self {
            tab,
            pane: format!("{tab}:{leaf}"),
            pty: text_field(terminal, "ptyId")?,
            workspace: text_field(terminal, "worktreeId")?,
        })
    }
}

fn text_field<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value[field].as_str().filter(|text| !text.is_empty())
}

fn no_matching_automation(env: &Env, program: &Path, terminal: &TerminalIdentity<'_>) -> bool {
    let mut cursor = String::new();
    for _ in 0..32 {
        let mut args = vec!["automations", "runs", "--limit", "40"];
        if !cursor.is_empty() {
            args.extend(["--cursor", &cursor]);
        }
        let Some(page) = orca_result(env, program, &args) else {
            return false;
        };
        match automation_page(&page, terminal) {
            Some(None) => return true,
            Some(Some(next)) if !next.is_empty() && next != cursor => cursor = next.into(),
            _ => return false,
        }
    }
    false
}

fn automation_page<'a>(
    page: &'a Value,
    terminal: &TerminalIdentity<'_>,
) -> Option<Option<&'a str>> {
    for run in page["runs"].as_array()? {
        let kind = text_field(run, "sessionKind")?;
        let status = text_field(run, "status")?;
        let session = text_field(run, "terminalSessionId");
        let pane = text_field(run, "terminalPaneKey");
        let pty = text_field(run, "terminalPtyId");
        if session == Some(terminal.tab)
            || pane == Some(&terminal.pane)
            || pty == Some(terminal.pty)
        {
            return None;
        }
        let finished = matches!(
            status,
            "completed" | "cancelled" | "failed" | "dispatch_failed" | "skipped"
        );
        let other_workspace =
            text_field(run, "workspaceId").is_some_and(|id| id != terminal.workspace);
        if kind != "chat"
            && !finished
            && !other_workspace
            && session.is_none()
            && pane.is_none()
            && pty.is_none()
        {
            return None;
        }
    }
    match page.get("nextCursor")? {
        Value::Null => Some(None),
        Value::String(cursor) => Some(Some(cursor)),
        _ => None,
    }
}

fn orca_result(env: &Env, program: &Path, args: &[&str]) -> Option<Value> {
    let args: Vec<_> = args
        .iter()
        .copied()
        .chain(["--environment", "local", "--json"])
        .collect();
    let output =
        crate::proc::run_args(env, program, &args, Duration::from_secs(3), 2 * 1024 * 1024).ok()?;
    if !output.status.success() {
        return None;
    }
    let row: Value = serde_json::from_slice(&output.stdout).ok()?;
    (row["ok"] == true).then(|| row["result"].clone())
}

fn no_matching_worker(env: &Env, program: &Path, state: &str, handle: &str) -> bool {
    let mut cursor = String::new();
    for _ in 0..32 {
        let mut args = vec![
            "orchestration",
            "worker-list",
            "--terminal-state",
            state,
            "--limit",
            "100",
            "--full",
        ];
        if !cursor.is_empty() {
            args.extend(["--cursor", &cursor]);
        }
        let Some(page) = orca_result(env, program, &args) else {
            return false;
        };
        match worker_page(&page, handle) {
            Some(None) => return true,
            Some(Some(next)) if !next.is_empty() && next != cursor => cursor = next.into(),
            _ => return false,
        }
    }
    false
}

fn worker_page<'a>(page: &'a Value, handle: &str) -> Option<Option<&'a str>> {
    if page["scope"]["source"] != "all" {
        return None;
    }
    for worker in page["workers"].as_array()? {
        let agent = text_field(worker, "agentTerminalHandle");
        let resource = text_field(&worker["resource"], "terminalHandle");
        if agent == Some(handle)
            || resource == Some(handle)
            || (agent.is_none() && resource.is_none())
        {
            return None;
        }
    }
    match page["page"]["hasMore"].as_bool()? {
        false => Some(None),
        true => page["page"]["nextCursor"].as_str().map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::{TerminalIdentity, automation_page, worker_page};
    use serde_json::json;

    #[test]
    fn worker_inventory_must_cover_all_runs_and_every_page() {
        let mut receipt = json!({"scope":{"source":"all"},"page":{"hasMore":true,"nextCursor":"next"},
            "workers":[{"agentTerminalHandle":"term_other","resource":{"terminalHandle":"term_resource"}}]});
        assert_eq!(worker_page(&receipt, "term_user"), Some(Some("next")));
        assert_eq!(worker_page(&receipt, "term_other"), None);
        assert_eq!(worker_page(&receipt, "term_resource"), None);
        receipt["page"]["hasMore"] = false.into();
        assert_eq!(worker_page(&receipt, "term_user"), Some(None));
        receipt["workers"][0] = json!({"agentTerminalHandle":null});
        assert_eq!(worker_page(&receipt, "term_user"), None);
        receipt["workers"] = json!([]);
        receipt["scope"]["source"] = "bound".into();
        assert_eq!(worker_page(&receipt, "term_user"), None);
    }

    #[test]
    fn terminal_automation_receipts_deny_matched_and_unidentified_live_sessions() {
        let row = json!({"tabId":"tab","leafId":"leaf","ptyId":"pty","worktreeId":"workspace"});
        let identity = TerminalIdentity::read(&row).unwrap();
        let mut page = json!({"nextCursor":"older","runs":[
            {"sessionKind":"terminal","status":"completed","workspaceId":"workspace"}
        ]});
        assert_eq!(automation_page(&page, &identity), Some(Some("older")));
        for (field, value) in [
            ("terminalSessionId", "tab"),
            ("terminalPaneKey", "tab:leaf"),
            ("terminalPtyId", "pty"),
        ] {
            page["runs"][0][field] = value.into();
            assert_eq!(automation_page(&page, &identity), None);
            page["runs"][0][field] = serde_json::Value::Null;
        }
        page["runs"][0]["status"] = "running".into();
        assert_eq!(automation_page(&page, &identity), None);
        page["runs"][0]["workspaceId"] = "other".into();
        page["nextCursor"] = serde_json::Value::Null;
        assert_eq!(automation_page(&page, &identity), Some(None));
        assert_eq!(automation_page(&json!({"runs":[]}), &identity), None);
    }
}
