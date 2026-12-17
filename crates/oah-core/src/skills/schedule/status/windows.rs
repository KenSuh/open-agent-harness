use super::interpreter::{self, Identity, MISSING_IDENTITY};
use super::{Entry, Inspection, Query, QueryRunner, differences, now, observation, unknown};
use chrono::{DateTime, Local, NaiveDateTime};
use roxmltree::{Document, Node};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const NS: &str = "http://schemas.microsoft.com/windows/2004/02/mit/task";
const TASK_INFO_SCRIPT: &str = concat!(
    "$ErrorActionPreference='Stop';$env:PSModulePath=\"$PSHOME\\Modules\";",
    "$i=Get-ScheduledTaskInfo -TaskName $env:OAH_TASK_NAME -TaskPath '\\';",
    "$t=$null;if($i.LastRunTime -and $i.LastRunTime.Year -gt 2000){",
    "$t=$i.LastRunTime.ToUniversalTime().ToString('o')};",
    "[pscustomobject]@{last_run_utc=$t;last_result=[int64]$i.LastTaskResult;",
    "missed_runs=[int64]$i.NumberOfMissedRuns}|ConvertTo-Json -Compress",
);

pub(super) fn current_sid() -> Option<String> {
    #[cfg(windows)]
    {
        crate::fsx::current_user_sid().ok()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub(super) fn inspect(
    entry: &Entry,
    python: Option<&str>,
    sid: Option<&str>,
    run: &mut QueryRunner<'_>,
) -> Inspection {
    let mut desired = entry.source_definition(python);
    desired["arguments"] = json!("-m oah sources check --scheduled");
    desired["context"] = json!({"action_context": "Author", "logon_type": "InteractiveToken",
        "run_level": "LeastPrivilege", "user_id": sid});
    desired["triggers"] = json!([daily(
        Some(1),
        None,
        Some(true),
        None,
        false,
        "PT72H",
        "PT0S"
    )]);
    desired["outputs"] = Value::Null;
    desired["constraints"] = json!({"multiple_instances": "IgnoreNew", "disallow_start_if_on_batteries": false,
        "start_when_available": true, "execution_time_limit": "PT1H", "run_only_if_idle": false,
        "run_only_if_network_available": false, "wake_to_run": false});
    let result = run("schtasks", &["/Query", "/TN", entry.name(), "/XML"]);
    let at = now();
    let mut inspection = match result {
        Query::Missing => return Inspection::unavailable("tool-missing"),
        Query::Timeout => Inspection::query_error(
            desired,
            "schtasks /Query did not answer in time",
            "query-timeout",
        ),
        Query::Failed(_, _) | Query::Inaccessible => {
            Inspection::query_error(desired, "schtasks /Query failed", "query-failed")
        }
        Query::Output(xml) => {
            let observations = vec![observation("schtasks /Query /XML", &xml, &at)];
            let (effective, mut missing, mut reasons) =
                parse(&xml, entry, Local::now().naive_local());
            let anchor = effective
                .as_ref()
                .and_then(|definition| anchor(&definition["triggers"]));
            desired["triggers"][0]["start_boundary"] = json!(anchor);
            let disabled = effective.as_ref().is_some_and(|value| {
                value["enabled"] == false
                    || value["triggers"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|trigger| trigger.get("enabled").is_some_and(|flag| flag != true))
            });
            if sid.is_none() {
                missing.push("current-user-identity".into());
            }
            if missing.is_empty() && anchor.is_none() {
                missing.push("start-boundary".into());
            }
            if missing.is_empty() && !disabled && python.is_none() {
                missing.push("compat-python".into());
            }
            let (state, reasons) = if !missing.is_empty() {
                (
                    "unverifiable",
                    missing
                        .iter()
                        .map(|item| format!("missing:{item}"))
                        .collect(),
                )
            } else if disabled {
                ("disabled", vec!["disabled".into()])
            } else {
                let effective = effective.as_ref().expect("verified task XML");
                let registered = effective["program"].as_str();
                let identity = interpreter::compare(python.expect("configured Python"), registered);
                let mut comparison = desired.clone();
                if identity != Identity::Different {
                    comparison["program"] = json!(registered);
                }
                reasons.extend(differences(&comparison, effective));
                if identity == Identity::Unverifiable {
                    missing.push(MISSING_IDENTITY.into());
                    reasons.insert(format!("missing:{MISSING_IDENTITY}"));
                } else {
                    desired = comparison;
                }
                (
                    if !missing.is_empty() {
                        "unverifiable"
                    } else if reasons.is_empty() {
                        "scheduled"
                    } else {
                        "scheduled-different"
                    },
                    reasons.into_iter().collect(),
                )
            };
            Inspection::new(
                state,
                Some(desired),
                effective,
                reasons,
                missing,
                observations,
            )
        }
    };
    inspection.bind_run(entry, os_run(run));
    inspection
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LastRun {
    last_run_utc: Value,
    last_result: i64,
    missed_runs: i64,
}

fn os_run(run: &mut QueryRunner<'_>) -> Value {
    let output = match run(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            TASK_INFO_SCRIPT,
        ],
    ) {
        Query::Output(output) => output,
        Query::Missing => return unknown("tool-missing"),
        _ => return unknown("query-failed"),
    };
    if let Ok(data) = serde_json::from_str::<LastRun>(output.trim_start_matches('\u{feff}'))
        && (data.last_run_utc.is_null() || data.last_run_utc.is_string())
    {
        return json!({"status": "observed", "last_run_utc": data.last_run_utc,
            "last_result": data.last_result, "missed_runs": data.missed_runs,
            "observation": observation("Get-ScheduledTaskInfo", &output, &now())});
    }
    unknown("unreadable")
}

fn field<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|child| child.has_tag_name((NS, name)))
}

fn value<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    field(node, name).map(|child| child.text().unwrap_or_default())
}

fn flag(value: Option<&str>, default: bool) -> Option<bool> {
    match value
        .map(|text| text.trim().to_ascii_lowercase())
        .as_deref()
    {
        None => Some(default),
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    }
}

fn daily(
    days: Option<u64>,
    start: Option<&str>,
    enabled: Option<bool>,
    end: Option<&str>,
    repetition: bool,
    limit: &str,
    delay: &str,
) -> Value {
    json!({"type": "calendar-daily", "days_interval": days, "start_boundary": start,
        "enabled": enabled, "end_boundary": end, "repetition": repetition,
        "execution_time_limit": limit, "random_delay": delay})
}

fn date(value: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f")
        .ok()
        .or_else(|| {
            DateTime::parse_from_rfc3339(value)
                .ok()
                .map(|date| date.naive_local())
        })
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .ok()?
                .and_hms_opt(0, 0, 0)
        })
}

fn anchor(triggers: &Value) -> Option<&str> {
    let start = triggers.as_array()?.iter().find(|trigger| {
        trigger["type"] == "calendar-daily" && trigger["start_boundary"].is_string()
    })?["start_boundary"]
        .as_str()?;
    date(start).map(|_| start)
}

fn parse(
    xml: &str,
    entry: &Entry,
    clock: NaiveDateTime,
) -> (Option<Value>, Vec<String>, BTreeSet<String>) {
    let invalid = || (None, vec!["task-xml".into()], BTreeSet::new());
    let Ok(doc) = Document::parse(xml.trim_start_matches('\u{feff}').trim_start()) else {
        return invalid();
    };
    let task = doc.root_element();
    if !task.has_tag_name((NS, "Task")) {
        return invalid();
    }
    let mut missing = BTreeSet::new();
    let mut different = BTreeSet::new();
    unknown_elements(
        task,
        "task-field",
        &[
            "RegistrationInfo",
            "Triggers",
            "Principals",
            "Settings",
            "Actions",
            "Data",
        ],
        &mut missing,
    );
    let actions = field(task, "Actions");
    let execs = actions
        .iter()
        .flat_map(|node| node.children().filter(Node::is_element))
        .collect::<Vec<_>>();
    if execs.is_empty() {
        missing.insert("exec-action".into());
    } else if execs.len() != 1 || !execs[0].has_tag_name((NS, "Exec")) {
        different.insert("actions-not-one-exec".into());
    }
    let exec = execs
        .first()
        .copied()
        .filter(|exec| exec.has_tag_name((NS, "Exec")));
    if let Some(exec) = exec {
        unknown_elements(
            exec,
            "exec-field",
            &["Command", "Arguments", "WorkingDirectory"],
            &mut missing,
        );
    }
    let command = exec.and_then(|exec| value(exec, "Command"));
    if command.is_none() {
        missing.insert("exec-command".into());
    }
    let triggers = field(task, "Triggers")
        .iter()
        .flat_map(|node| node.children().filter(Node::is_element))
        .map(|node| trigger(node, clock, &mut missing))
        .collect::<Vec<_>>();

    let principals = field(task, "Principals")
        .iter()
        .flat_map(|node| node.children().filter(Node::is_element))
        .collect::<Vec<_>>();
    let action_context = actions.and_then(|node| node.attribute("Context"));
    let mut context = json!({"action_context": action_context, "logon_type": null, "run_level": null, "user_id": null});
    if let [principal] = principals.as_slice() {
        let user_id = value(*principal, "UserId");
        context["logon_type"] = json!(value(*principal, "LogonType"));
        context["run_level"] = json!(
            value(*principal, "RunLevel")
                .filter(|v| !v.is_empty())
                .unwrap_or("LeastPrivilege")
        );
        context["user_id"] = json!(user_id);
        if user_id.is_none_or(str::is_empty) {
            missing.insert("principal-user-id".into());
        }
        unknown_elements(
            *principal,
            "principal-field",
            &["UserId", "GroupId", "LogonType", "RunLevel"],
            &mut missing,
        );
        if field(*principal, "GroupId").is_some() {
            different.insert("principal-group".into());
        }
        if principal.attribute("id") != action_context {
            different.insert("action-context".into());
        }
    } else {
        missing.insert("principal".into());
    }

    let settings = field(task, "Settings");
    let get = |name| settings.and_then(|node| value(node, name));
    let mut constraints = BTreeMap::new();
    for (name, key, fallback) in [
        ("MultipleInstancesPolicy", "multiple_instances", "IgnoreNew"),
        ("ExecutionTimeLimit", "execution_time_limit", "PT72H"),
    ] {
        constraints.insert(
            key,
            json!(get(name).filter(|v| !v.is_empty()).unwrap_or(fallback)),
        );
    }
    for (name, key, fallback) in [
        (
            "DisallowStartIfOnBatteries",
            "disallow_start_if_on_batteries",
            true,
        ),
        ("StartWhenAvailable", "start_when_available", false),
        ("RunOnlyIfIdle", "run_only_if_idle", false),
        (
            "RunOnlyIfNetworkAvailable",
            "run_only_if_network_available",
            false,
        ),
        ("WakeToRun", "wake_to_run", false),
    ] {
        constraints.insert(key, json!(flag(get(name), fallback)));
    }
    let enabled = flag(get("Enabled"), true);
    if enabled.is_none() {
        missing.insert("settings-enabled".into());
    }
    if let Some(settings) = settings {
        unknown_elements(
            settings,
            "settings-field",
            &[
                "MultipleInstancesPolicy",
                "DisallowStartIfOnBatteries",
                "StartWhenAvailable",
                "ExecutionTimeLimit",
                "RunOnlyIfIdle",
                "RunOnlyIfNetworkAvailable",
                "WakeToRun",
                "Enabled",
                "StopIfGoingOnBatteries",
                "AllowHardTerminate",
                "IdleSettings",
                "AllowStartOnDemand",
                "Hidden",
                "Priority",
                "UseUnifiedSchedulingEngine",
                "DisallowStartOnRemoteAppSession",
                "Compatibility",
            ],
            &mut missing,
        );
    }
    let mut effective = entry.source_definition(command);
    effective["working_directory"] = json!(
        exec.and_then(|exec| value(exec, "WorkingDirectory"))
            .filter(|v| !v.is_empty())
    );
    effective["arguments"] = json!(
        exec.and_then(|exec| value(exec, "Arguments"))
            .unwrap_or_default()
    );
    effective["enabled"] = json!(enabled.unwrap_or(false));
    effective["context"] = context;
    effective["triggers"] = json!(triggers);
    effective["outputs"] = Value::Null;
    effective["constraints"] = json!(constraints);
    (Some(effective), missing.into_iter().collect(), different)
}

fn unknown_elements(
    node: Node<'_, '_>,
    prefix: &str,
    allowed: &[&str],
    missing: &mut BTreeSet<String>,
) {
    for child in node.children().filter(Node::is_element) {
        let tag = child.tag_name();
        if tag.namespace() != Some(NS) || !allowed.contains(&tag.name()) {
            let name = match tag.namespace() {
                Some(ns) if ns != NS => format!("{{{ns}}}{}", tag.name()),
                _ => tag.name().into(),
            };
            missing.insert(format!("{prefix}:{name}"));
        }
    }
}

fn trigger(node: Node<'_, '_>, clock: NaiveDateTime, missing: &mut BTreeSet<String>) -> Value {
    if !node.has_tag_name((NS, "CalendarTrigger")) {
        return json!({"type": node.tag_name().name()});
    }
    unknown_elements(
        node,
        "trigger-field",
        &[
            "StartBoundary",
            "EndBoundary",
            "Enabled",
            "ScheduleByDay",
            "Repetition",
            "ExecutionTimeLimit",
            "RandomDelay",
        ],
        missing,
    );
    let mut fields = BTreeSet::new();
    if node
        .children()
        .filter(Node::is_element)
        .any(|child| !fields.insert((child.tag_name().namespace(), child.tag_name().name())))
    {
        missing.insert("duplicate-trigger-field".into());
    }
    let by_day = field(node, "ScheduleByDay");
    let days = by_day
        .and_then(|day| value(day, "DaysInterval"))
        .and_then(|v| v.trim().parse().ok());
    let end = value(node, "EndBoundary")
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|end| {
            if date(end).is_none_or(|end| end < clock) {
                format!("expired:{end}")
            } else {
                end.into()
            }
        });
    let mut trigger = daily(
        days,
        value(node, "StartBoundary").map(str::trim),
        flag(value(node, "Enabled"), true),
        end.as_deref(),
        field(node, "Repetition").is_some(),
        value(node, "ExecutionTimeLimit")
            .map(str::trim)
            .unwrap_or("PT72H"),
        value(node, "RandomDelay").map(str::trim).unwrap_or("PT0S"),
    );
    if by_day.is_none() {
        trigger["type"] = json!("calendar-other");
    }
    trigger
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::schedule::{Platform, Purpose, escape};
    use std::path::Path;

    #[test]
    fn windows_status_uses_xml_and_independent_task_info() {
        let root = tempfile::tempdir().unwrap();
        let python = if cfg!(windows) {
            r"C:\compat path\python.exe"
        } else {
            "/compat path/python3"
        };
        let entry = Entry::plan(
            Purpose::Sources,
            Platform::Windows,
            root.path(),
            root.path(),
            root.path(),
            Path::new(python),
        )
        .unwrap();
        let xml = entry
            .task_xml("2026-11-01T10:00:00")
            .replace("<LogonType>", "<UserId>S-1-5-21-1</UserId><LogonType>")
            .replace("<Arguments>sources", "<Arguments>-m oah sources");
        let template = |xml: String, info: Query, sid, configured| {
            let mut outputs = [Query::Output(xml), info].into_iter();
            inspect(&entry, Some(configured), sid, &mut |tool, args| {
                if tool == "schtasks" {
                    assert_eq!(args, ["/Query", "/TN", entry.name(), "/XML"]);
                } else {
                    assert_eq!(tool, "powershell");
                    assert_eq!(&args[..3], ["-NoProfile", "-NonInteractive", "-Command"]);
                    assert!(!args[3].contains(entry.name()));
                }
                outputs.next().unwrap()
            })
        };
        let installed = template(
            xml.clone(),
            Query::Output(r#"{"last_run_utc":null,"last_result":267011,"missed_runs":0}"#.into()),
            Some("S-1-5-21-1"),
            python,
        );
        assert_eq!(installed.registration_state, "scheduled");
        assert_eq!(installed.desired_digest, installed.effective_digest);
        assert_eq!(installed.os_run["status"], "observed");
        assert!(installed.os_run["last_run_utc"].is_null());
        assert_eq!(
            installed.os_run["bound_to"]["effective_digest"],
            json!(installed.effective_digest)
        );

        let disabled = template(
            xml.replace("<Enabled>true</Enabled>", "<Enabled>false</Enabled>"),
            Query::Missing,
            Some("S-1-5-21-1"),
            python,
        );
        assert_eq!(disabled.registration_state, "disabled");
        assert_eq!(disabled.os_run["reason"], "tool-missing");

        let actual_image = std::env::current_exe().unwrap();
        let foreign_image = if cfg!(windows) {
            Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe")
        } else {
            Path::new("/bin/sh").to_path_buf()
        };
        let changed = template(
            xml.replace(&escape(python), &escape(foreign_image.to_str().unwrap())),
            Query::Output("not JSON".into()),
            Some("S-1-5-21-1"),
            actual_image.to_str().unwrap(),
        );
        assert_eq!(changed.registration_state, "scheduled-different");
        assert_eq!(changed.reasons, ["program-differs"]);
        assert_eq!(changed.os_run["reason"], "unreadable");

        let first = root.path().join("python.exe");
        let second = root.path().join("python3.exe");
        std::fs::copy(&foreign_image, &first).unwrap();
        std::fs::hard_link(&first, &second).unwrap();
        let alias = template(
            xml.replace(&escape(python), &escape(second.to_str().unwrap())),
            Query::Missing,
            Some("S-1-5-21-1"),
            first.to_str().unwrap(),
        );
        assert_eq!(alias.registration_state, "unverifiable");
        assert_eq!(alias.missing_facts, [MISSING_IDENTITY]);

        let unknown = template(
            xml.replace(&escape(python), "unknown.exe")
                .replace("--scheduled", "--other"),
            Query::Timeout,
            Some("S-1-5-21-1"),
            python,
        );
        assert_eq!(unknown.registration_state, "unverifiable");
        assert_eq!(unknown.missing_facts, [MISSING_IDENTITY]);
        assert_eq!(
            unknown.reasons,
            ["arguments-differs", "missing:compat-python-identity"]
        );

        let missing = template(xml, Query::Timeout, None, python);
        assert_eq!(missing.registration_state, "unverifiable");
        assert_eq!(missing.missing_facts, ["current-user-identity"]);
        assert_eq!(missing.os_run["reason"], "query-failed");

        let denied = inspect(&entry, Some(python), Some("S-1-5-21-1"), &mut |_, _| {
            Query::Failed(Some(1), "Access is denied".into())
        });
        assert_eq!(denied.registration_state, "unverifiable");
        assert_eq!(denied.missing_facts, ["query-failed"]);
        assert_eq!(denied.os_run["reason"], "query-failed");
    }
}
