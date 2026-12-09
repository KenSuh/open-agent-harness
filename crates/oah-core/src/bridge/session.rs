mod os;

use crate::paths::Env;
use crate::proc::resolve::{self, Resolution, Rule};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const FORWARDED_ENV: [&str; 8] = [
    "ORCA_TERMINAL_HANDLE",
    "ORCA_CLI_COMMAND",
    "ORCA_USER_DATA_PATH",
    "TERM_PROGRAM",
    "CI",
    "GITHUB_ACTIONS",
    "OAH_UNATTENDED",
    "ORCA_DISPATCH_ID",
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
                    "CI" | "GITHUB_ACTIONS" | "OAH_UNATTENDED" | "ORCA_DISPATCH_ID"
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
    if let Some(command) = env.non_empty("ORCA_CLI_COMMAND") {
        let path = Path::new(command);
        if path.is_absolute() {
            return Some(path.into());
        }
        if !matches!(path.to_str(), Some("orca" | "orca-ide")) {
            return None;
        }
    }
    #[cfg(target_os = "macos")]
    {
        let bundled = PathBuf::from("/Applications/Orca.app/Contents/Resources/bin/orca");
        if bundled.is_file() {
            return Some(bundled);
        }
    }
    let command = if cfg!(target_os = "linux") {
        "orca-ide"
    } else {
        "orca"
    };
    match resolve::resolve(env, command, Rule::host()) {
        Resolution::Found(program) if program.argv.len() == 1 => Some(program.source),
        _ => None,
    }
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
        "PATH",
        "APPDATA",
        "LOCALAPPDATA",
        "SystemRoot",
        "WINDIR",
        "TMPDIR",
        "TEMP",
        "ORCA_USER_DATA_PATH",
    ] {
        if let Some(value) = env.var(key) {
            all_runs_environment.set(key, value);
        }
    }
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
    std::thread::scope(|scope| {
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
    })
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
        match worker_page(&page, state, handle) {
            Some(None) => return true,
            Some(Some(next)) if !next.is_empty() && next != cursor => cursor = next.into(),
            _ => return false,
        }
    }
    false
}

fn worker_page<'a>(page: &'a Value, state: &str, handle: &str) -> Option<Option<&'a str>> {
    if page["scope"]["source"] != "all" {
        return None;
    }
    for worker in page["workers"].as_array()? {
        let agent = worker["agentTerminalHandle"].as_str();
        let resource = worker["resource"]["terminalHandle"].as_str();
        if agent == Some(handle)
            || resource == Some(handle)
            || (!worker.is_object() || (state == "active" && agent.is_none() && resource.is_none()))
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
    use super::worker_page;
    use serde_json::json;

    #[test]
    fn worker_inventory_must_cover_all_runs_and_every_page() {
        let mut receipt = json!({"scope":{"source":"all"},"page":{"hasMore":true,"nextCursor":"next"},
            "workers":[{"agentTerminalHandle":"term_other","resource":{"terminalHandle":"term_resource"}}]});
        assert_eq!(
            worker_page(&receipt, "retained", "term_user"),
            Some(Some("next"))
        );
        assert_eq!(worker_page(&receipt, "retained", "term_other"), None);
        assert_eq!(worker_page(&receipt, "retained", "term_resource"), None);
        receipt["page"]["hasMore"] = false.into();
        assert_eq!(worker_page(&receipt, "active", "term_user"), Some(None));
        receipt["workers"][0] = json!({"agentTerminalHandle":null});
        assert_eq!(worker_page(&receipt, "active", "term_user"), None);
        receipt["scope"]["source"] = "bound".into();
        assert_eq!(worker_page(&receipt, "retained", "term_user"), None);
    }
}
