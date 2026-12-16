use std::fmt;

use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const PASSED: &str = "passed";
pub const FAILED: &str = "failed";
pub const UNVERIFIED: &str = "unverified";
pub const SKIPPED: &str = "skipped";
pub const READY: &str = "OAH_LAND_READY";
pub const READY_WITH_CI_EXCEPTION: &str = "OAH_LAND_READY_WITH_CI_EXCEPTION";
pub const CHECKS: &[&str] = &[
    "lease",
    "intent",
    "design",
    "review",
    "gates",
    "impact",
    "required-checks",
    "fast-forward",
    "scan",
    "ci",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Check {
    pub name: String,
    pub state: String,
    pub code: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "detail_is_empty")]
    pub detail: Option<Value>,
}
fn detail_is_empty(value: &Option<Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Object(object)) => object.is_empty(),
        Some(Value::Array(array)) => array.is_empty(),
        Some(Value::String(string)) => string.is_empty(),
        Some(Value::Bool(value)) => !value,
        Some(Value::Number(number)) => number.as_f64() == Some(0.0),
    }
}
impl Check {
    pub fn passed(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            state: PASSED.into(),
            code: None,
            message: message.into(),
            detail: None,
        }
    }
    pub fn failed(
        name: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            state: FAILED.into(),
            code: Some(code.into()),
            message: message.into(),
            detail: None,
        }
    }
    pub fn skipped(name: impl Into<String>, why: impl AsRef<str>) -> Self {
        Self {
            name: name.into(),
            state: SKIPPED.into(),
            code: None,
            message: format!("not checked: {}", why.as_ref()),
            detail: None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Deferred {
    pub gate: String,
    pub ledger: usize,
    names: Vec<String>,
    pub label: String,
}
impl Deferred {
    pub fn new(gate: String, ledger: usize, names: Vec<String>, label: String) -> Self {
        Self {
            gate,
            ledger,
            names,
            label,
        }
    }
    pub fn entry(&self, position: usize) -> Value {
        let names = serde_json::to_vec(&self.names).expect("string array serializes");
        let mut entry = gate_ref(&self.gate, position);
        entry["ledger"] = json!(self.ledger);
        entry["checks"] = json!(self.names.len());
        entry["names_sha256"] = json!(hex(Sha256::digest(names)));
        entry
    }
}
impl fmt::Debug for Deferred {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Deferred")
            .field("gate", &self.gate)
            .field("ledger", &self.ledger)
            .field("label", &self.label)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assessment {
    pub task: String,
    pub head: String,
    pub remote: Option<String>,
    pub branch: Option<String>,
    pub fetched: Option<String>,
    pub base: Option<String>,
    pub changed: Vec<String>,
    pub commits: usize,
    pub impact: Option<Value>,
    pub git_context: Option<String>,
    pub required: Vec<Value>,
    pub checks: Vec<Check>,
    pub warnings: Vec<String>,
    pub ci_exception: Option<Value>,
    pub land_policy: Option<Value>,
    pub deferred: Vec<Deferred>,
    pub push_refusal: Option<Check>,
}
impl Assessment {
    pub fn new(task: impl Into<String>, head: impl Into<String>) -> Self {
        Self {
            task: task.into(),
            head: head.into(),
            remote: None,
            branch: None,
            fetched: None,
            base: None,
            changed: vec![],
            commits: 0,
            impact: None,
            git_context: None,
            required: vec![],
            checks: vec![],
            warnings: vec![],
            ci_exception: None,
            land_policy: None,
            deferred: vec![],
            push_refusal: None,
        }
    }
    pub fn excepted(&self, c: &Check) -> bool {
        c.name == "ci"
            && c.state == UNVERIFIED
            && self
                .ci_exception
                .as_ref()
                .and_then(|e| e.get("head"))
                .and_then(Value::as_str)
                == Some(&self.head)
    }
    pub fn ready(&self) -> bool {
        self.push_refusal.is_none()
            && self
                .checks
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                == CHECKS
            && self
                .checks
                .iter()
                .all(|c| c.state == PASSED || self.excepted(c))
    }
    pub fn failure(&self) -> Option<&Check> {
        self.push_refusal
            .as_ref()
            .or_else(|| self.checks.iter().find(|c| c.state == FAILED))
            .or_else(|| {
                self.checks
                    .iter()
                    .find(|c| c.state == UNVERIFIED && !self.excepted(c))
            })
    }
    pub fn code(&self) -> Option<&str> {
        if let Some(f) = self.failure() {
            return f.code.as_deref();
        }
        Some(if self.checks.iter().any(|c| self.excepted(c)) {
            READY_WITH_CI_EXCEPTION
        } else {
            READY
        })
    }
    pub fn to_json(&self) -> Value {
        let req = self
            .required
            .iter()
            .enumerate()
            .map(|(i, v)| required_json(v, i + 1))
            .collect::<Vec<_>>();
        json!({
            "task": reference(&self.task, 1),
            "head": self.head,
            "remote": opt_ref(&self.remote),
            "branch": opt_ref(&self.branch),
            "default_branch": self.fetched,
            "base": self.base,
            "changed": self.changed.iter().enumerate().map(|(i, p)| reference(p, i + 1)).collect::<Vec<_>>(),
            "commits": self.commits,
            "impact": self.impact.as_ref().and_then(|value| (!is_empty(value)).then(|| value.clone())),
            "git_context": self.git_context,
            "required_checks": req,
            "land_policy": self.land_policy.as_ref().filter(|policy| !is_empty(policy)),
            "checks": self.checks,
            "ready": self.ready(),
            "code": self.code(),
            "ci_exception": self.ci_exception.as_ref().filter(|e| !is_empty(e)).map(|e| json!({"source": e.get("source"), "head": e.get("head")})),
            "warnings": self.warnings.iter().map(|_| "OAH_LAND_IMPACT_WARNING: impact reported a warning; inspect the impact configuration").collect::<Vec<_>>()
        })
    }
}
pub fn reference(v: &str, p: usize) -> Value {
    json!({"position":p,"digest":digest(v)})
}
fn opt_ref(v: &Option<String>) -> Value {
    v.as_deref().map(|s| reference(s, 1)).unwrap_or(Value::Null)
}
fn digest(v: &str) -> String {
    hex(Sha256::digest(v.as_bytes()))
}
fn hex(v: impl AsRef<[u8]>) -> String {
    v.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}
fn safe_label(v: &str) -> Value {
    if (1..=80).contains(&v.len())
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._#:-".contains(c))
    {
        json!(v)
    } else {
        Value::Null
    }
}
fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(value) => !value,
        Value::Number(value) => value.as_f64() == Some(0.0),
        Value::String(value) => value.is_empty(),
        Value::Array(value) => value.is_empty(),
        Value::Object(value) => value.is_empty(),
    }
}
fn gate_ref(v: &str, p: usize) -> Value {
    let mut o = reference(v, p);
    if let Some(s) = safe_label(v).as_str() {
        o["label"] = json!(s)
    }
    o
}
fn ref_text(v: &Value) -> String {
    format!(
        "position {}{} digest {}",
        v["position"],
        v.get("label")
            .and_then(Value::as_str)
            .map(|s| format!(" {s}"))
            .unwrap_or_default(),
        v["digest"].as_str().unwrap_or("")
    )
}
pub fn deferred_text(entry: &Value, many: bool) -> String {
    let runs = if entry["checks"] == 1 {
        "1 named check run".to_owned()
    } else {
        format!("{} named check runs", entry["checks"])
    };
    let ledger = if many {
        format!(" in ledger {}", entry["ledger"])
    } else {
        String::new()
    };
    format!("gate {}{} ({})", ref_text(entry), ledger, runs)
}
fn required_json(v: &Value, p: usize) -> Value {
    json!({
        "position": p,
        "gate": gate_ref(v["gate"].as_str().unwrap_or(""), p),
        "binding": v["binding"],
        "definition": v["definition"],
        "state": v["state"],
        "targets": v["targets"].as_array().cloned().unwrap_or_default().iter().enumerate().map(|(i, t)| reference(t.as_str().unwrap_or(""), i + 1)).collect::<Vec<_>>()
    })
}
fn required_text(v: &[Value]) -> Vec<String> {
    v.iter()
        .enumerate()
        .map(|(i, x)| {
            let ts = x["targets"].as_array().cloned().unwrap_or_default();
            format!(
                "check {} ({}; {} target(s): {}): {}",
                ref_text(&gate_ref(x["gate"].as_str().unwrap_or(""), i + 1)),
                x["binding"].as_str().unwrap_or(""),
                ts.len(),
                ts.iter()
                    .enumerate()
                    .map(|(n, t)| ref_text(&reference(t.as_str().unwrap_or(""), n + 1)))
                    .collect::<Vec<_>>()
                    .join("; "),
                x["state"].as_str().unwrap_or("")
            )
        })
        .collect()
}
pub fn listed(paths: &[String]) -> String {
    let mut s = paths
        .iter()
        .take(10)
        .enumerate()
        .map(|(i, p)| ref_text(&reference(p, i + 1)))
        .collect::<Vec<_>>()
        .join(", ");
    if paths.len() > 10 {
        s.push_str(&format!(" and {} more", paths.len() - 10))
    }
    s
}
pub fn where_text(a: &Assessment) -> String {
    match (&a.remote, &a.branch) {
        (Some(r), Some(b)) => format!(
            "destination (remote {}; branch {})",
            ref_text(&reference(r, 1)),
            ref_text(&reference(b, 1))
        ),
        _ => "the default-branch destination".into(),
    }
}
pub fn check_lines(a: &Assessment) -> Vec<String> {
    let mut l = vec![];
    for c in &a.checks {
        l.push(format!(
            "{}: {}{} — {}",
            c.name,
            c.state,
            c.code.as_ref().map(|v| format!(" {v}")).unwrap_or_default(),
            c.message
        ));
        if c.name == "required-checks" {
            l.extend(
                required_text(&a.required)
                    .into_iter()
                    .map(|s| format!("  - {s}")),
            )
        }
    }
    if a.land_policy
        .as_ref()
        .and_then(|policy| policy.get("changed"))
        .is_some_and(|changed| !is_empty(changed))
    {
        l.push("OAH_LAND_POLICY_CHANGED: HEAD's land policy differs from the fetched landing target; the target policy governs. Land policy changes separately, then run oah land again".into())
    }
    l
}
pub fn ci_note(a: &Assessment) -> &'static str {
    if a.code() == Some(READY_WITH_CI_EXCEPTION) {
        " CI is unverified, not passed: it lands under a recorded CI exception for this exact HEAD (read the ci line above)."
    } else {
        ""
    }
}
pub fn ready_message(a: &Assessment) -> String {
    let p = if a.commits == 1 { "" } else { "s" };
    format!(
        "the task can land: HEAD {} fast-forwards {} from {} ({} commit{}).{} Run oah land --merge --task <task> to land it; it checks everything again and asks you to confirm",
        a.head,
        where_text(a),
        a.fetched
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(12)
            .collect::<String>(),
        a.commits,
        p,
        ci_note(a)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn full() -> Assessment {
        let mut a = Assessment::new("private/task", "abcdef0123456789");
        a.remote = Some("secret/repo".into());
        a.branch = Some("main".into());
        a.fetched = Some("123456789012345678".into());
        a.checks = CHECKS.iter().map(|n| Check::passed(*n, "ok")).collect();
        a
    }
    #[test]
    fn refusal_mixed_and_head_exception() {
        let mut a = full();
        a.checks.pop();
        assert!(!a.ready());
        let mut a = full();
        a.checks[2] = Check::failed("design", "NO", "failed");
        assert_eq!(a.failure().unwrap().name, "design");
        let mut a = full();
        a.checks[9] = Check {
            name: "ci".into(),
            state: UNVERIFIED.into(),
            code: None,
            message: "unknown".into(),
            detail: None,
        };
        a.ci_exception = Some(json!({"head":a.head,"source":"flag","reason":"private"}));
        assert!(a.ready());
        a.ci_exception.as_mut().unwrap()["head"] = json!("other");
        assert!(!a.ready())
    }
    #[test]
    fn json_is_redacted_and_preserves_skipped() {
        let mut a = full();
        a.changed = vec!["private/path".into()];
        a.ci_exception = Some(
            json!({"head":a.head,"source":"flag","reason":"secret reason","repository":"private/repo","user":"private user"}),
        );
        a.warnings.push("private warning".into());
        a.checks[0] = Check::skipped("lease", "private detail");
        let s = a.to_json().to_string();
        for p in [
            "private/task",
            "private/path",
            "private/repo",
            "secret reason",
            "private user",
            "private warning",
        ] {
            assert!(!s.contains(p))
        }
        assert_eq!(a.to_json()["checks"][0]["state"], SKIPPED);
        assert_eq!(a.to_json()["ci_exception"]["source"], "flag")
    }
    #[test]
    fn empty_check_detail_is_omitted() {
        let check = Check {
            name: "ci".into(),
            state: PASSED.into(),
            code: None,
            message: "ok".into(),
            detail: Some(json!({})),
        };
        assert!(serde_json::to_value(check).unwrap().get("detail").is_none());
    }
    #[test]
    fn deferred_debug_redacts_check_run_names() {
        let private = "private-check-run-marker";
        let deferred = Deferred::new("G1".into(), 1, vec![private.into()], "G1".into());
        let mut assessment = full();
        assessment.deferred.push(deferred);
        let deferred = &assessment.deferred[0];

        for rendered in [
            format!("{deferred:?}"),
            format!("{deferred:#?}"),
            format!("{assessment:?}"),
            format!("{assessment:#?}"),
        ] {
            assert!(!rendered.contains(private));
            assert!(rendered.contains("G1"));
        }
    }
    #[test]
    fn display_redacts_destination_and_lists_ten() {
        let mut a = full();
        a.commits = 1;
        a.land_policy = Some(json!({"changed":true}));
        assert!(!where_text(&a).contains("secret/repo"));
        assert_eq!(
            listed(&(0..11).map(|i| format!("p{i}")).collect::<Vec<_>>())
                .matches("position")
                .count(),
            10
        );
        assert!(
            check_lines(&a)
                .last()
                .unwrap()
                .contains("OAH_LAND_POLICY_CHANGED")
        );
        assert!(ready_message(&a).contains("1 commit"))
    }
}
