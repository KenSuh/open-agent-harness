use super::{DAY_SECONDS, Entry, TIMEOUT, TOOL_LIMIT, domain};
use crate::paths::Env;
use crate::proc::resolve::{Resolution, Rule, resolve};
use crate::proc::tree::{TreeError, TreeRun, run_tree_until};
use crate::review::json::{canonical, sha256_hex};
use chrono::{SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

mod interpreter;
mod launchd;
mod windows;

pub const OS_WAKEUP_SECONDS: u32 = DAY_SECONDS;

#[derive(Serialize)]
pub struct Inspection {
    pub registration_state: &'static str,
    desired_digest: Option<String>,
    effective_digest: Option<String>,
    pub reasons: Vec<String>,
    missing_facts: Vec<String>,
    desired: Option<Value>,
    effective: Option<Value>,
    observations: Vec<Value>,
    #[serde(skip)]
    pub os_run: Value,
}

impl Inspection {
    pub fn unavailable(state: &'static str) -> Self {
        Self::new(state, None, None, vec![], vec![], vec![])
    }

    fn new(
        state: &'static str,
        desired: Option<Value>,
        effective: Option<Value>,
        reasons: Vec<String>,
        missing_facts: Vec<String>,
        observations: Vec<Value>,
    ) -> Self {
        Self {
            registration_state: state,
            desired_digest: desired.as_ref().map(digest),
            effective_digest: effective.as_ref().map(digest),
            reasons,
            missing_facts,
            desired,
            effective,
            observations,
            os_run: unknown(state),
        }
    }

    fn query_error(desired: Value, reason: &str, fact: &str) -> Self {
        Self::new(
            "unverifiable",
            Some(desired),
            None,
            vec![reason.into()],
            vec![fact.into()],
            vec![],
        )
    }

    fn bind_run(&mut self, entry: &Entry, mut run: Value) {
        run["bound_to"] = json!({"name": entry.name(), "effective_digest": self.effective_digest});
        self.os_run = run;
    }
}

impl Entry {
    pub fn scheduler(&self) -> &'static str {
        if self.plist.is_some() {
            "launchd"
        } else {
            "schtasks"
        }
    }

    pub fn inspect_sources(&self, env: &Env) -> Inspection {
        let compat_python = env
            .var("OPEN_AGENT_HARNESS_PYTHON")
            .filter(|path| Path::new(path).is_absolute())
            .and_then(|path| path.to_str());
        let mut run = |tool, args: &[&str]| query(env, tool, args, self.name());
        if self.plist.is_some() {
            launchd::inspect(self, compat_python, &domain(), &mut run)
        } else {
            windows::inspect(
                self,
                compat_python,
                windows::current_sid().as_deref(),
                &mut run,
            )
        }
    }

    fn source_definition(&self, program: Option<&str>) -> Value {
        json!({
            "version": 1, "purpose": "sources", "scheduler": self.scheduler(), "name": self.name,
            "program": program, "working_directory": self.project_root, "enabled": true,
            "environment": {},
        })
    }
}

fn digest(definition: &Value) -> String {
    format!("sha256:{}", sha256_hex(canonical(definition).as_bytes()))
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false)
}

fn observation(tool: &str, output: &str, at: &str) -> Value {
    json!({"tool": tool, "observed_at": at, "output_sha256": sha256_hex(output.as_bytes())})
}

fn unknown(reason: &str) -> Value {
    json!({"status": "unknown", "reason": reason})
}

fn differences(desired: &Value, effective: &Value) -> BTreeSet<String> {
    let keys = |definition: &Value| {
        definition
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>()
    };
    keys(desired)
        .union(&keys(effective))
        .filter(|key| !matches!(key.as_str(), "version" | "purpose" | "scheduler" | "name"))
        .filter(|key| desired.get(key) != effective.get(key))
        .map(|key| format!("{}-differs", key.replace('_', "-")))
        .collect()
}

enum Query {
    Output(String),
    Failed(Option<i32>, String),
    Timeout,
    Missing,
    Inaccessible,
}

type QueryRunner<'a> = dyn FnMut(&'static str, &[&str]) -> Query + 'a;

fn query(env: &Env, tool: &str, args: &[&str], name: &str) -> Query {
    let executable = if cfg!(windows) {
        format!("{tool}.exe")
    } else {
        tool.into()
    };
    let Resolution::Found(found) = resolve(env, &executable, Rule::host()) else {
        return Query::Missing;
    };
    let [program] = found.argv.as_slice() else {
        return Query::Missing;
    };
    let program = Path::new(program);
    let vars = env
        .clone()
        .with("OAH_TASK_NAME", name)
        .without("PSModulePath");
    let vars = vars
        .vars()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect::<Vec<_>>();
    let args = args
        .iter()
        .map(|arg| std::ffi::OsStr::new(*arg))
        .collect::<Vec<_>>();
    let run = TreeRun {
        program,
        args: &args,
        env: &vars,
        cwd: program.parent().unwrap_or(env.cwd()),
        deadline: TIMEOUT,
        stdout_limit: TOOL_LIMIT,
        stderr_limit: TOOL_LIMIT,
        grace: Duration::from_millis(100),
    };
    match run_tree_until(&run, || false) {
        Ok(out) if out.status.success() => Query::Output(decode(&out.stdout)),
        Ok(out) => Query::Failed(out.status.code(), decode(&out.stderr)),
        Err(TreeError::Timeout) => Query::Timeout,
        Err(_) => Query::Inaccessible,
    }
}

fn decode(bytes: &[u8]) -> String {
    if let Some(data) = bytes.strip_prefix(&[0xff, 0xfe]) {
        let (words, _) = data.as_chunks::<2>();
        return String::from_utf16_lossy(
            &words
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        );
    }
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::schedule::{Platform, Purpose};

    #[test]
    fn unsupported_platform_has_no_registration_or_os_run() {
        let repo = tempfile::tempdir().unwrap();
        let path = repo.path();
        let error = Entry::plan(
            Purpose::Sources,
            Platform::Unsupported("linux"),
            path,
            path,
            path,
            &path.join("oah"),
        )
        .err()
        .unwrap();
        assert_eq!(
            error.to_string(),
            "OAH_SCHEDULE_UNSUPPORTED: no OS scheduler support on linux; run oah sources check yourself from time to time"
        );
        let status = Inspection::unavailable("unsupported");
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            json!({
                "registration_state": "unsupported", "desired_digest": null, "effective_digest": null,
                "reasons": [], "missing_facts": [], "desired": null, "effective": null, "observations": [],
            })
        );
        assert_eq!(
            status.os_run,
            json!({"status": "unknown", "reason": "unsupported"})
        );
    }
}
