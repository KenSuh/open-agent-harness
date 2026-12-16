use super::{Budget, Checked, INVALID, Launch, RunDir, lock_state, state};
use crate::{
    lease_document::StateLock, proc::Output, proc::tree::TreeError, tasks::CancelToken,
    worker_effort,
};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use std::os::unix::process::ExitStatusExt;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub(super) fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

pub(super) fn line(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).expect("valid result");
    bytes.push(b'\n');
    bytes
}

pub(super) fn write(
    dir: &RunDir<'_>,
    value: &Value,
    lock: &StateLock,
    deadline: Instant,
) -> Checked<()> {
    dir.write("result.json", &line(value), lock, deadline)
}

pub(super) fn complete(
    dir: &RunDir<'_>,
    launch: &Launch,
    running: &Value,
    started: Instant,
    process: Result<Output, TreeError>,
    partial: [Vec<u8>; 2],
) -> Checked<u8> {
    let (exit, stdout, stderr, timed_out, process_error) = match process {
        Ok(output) => {
            let exit = output.status.code().or_else(|| output.status.signal().map(|signal| -signal));
            (exit, output.stdout, output.stderr, false, None)
        }
        Err(TreeError::Timeout) => {
            let [stdout, stderr] = partial;
            (None, stdout, stderr, true, Some(format!(
                "OAH_RUN_TIMEOUT: the engine ran longer than {} s and its process tree was stopped; raise the tier's timeout_min or split the task", launch.timeout_s)))
        }
        Err(TreeError::Cancelled) => (None, Vec::new(), Vec::new(), false, Some(
            "OAH_RUN_INTERRUPTED: the run was interrupted (Ctrl-C or a stop signal) and its process tree was stopped; call the engine again when you are ready".into())),
        Err(error) => {
            let detail = match error {
                TreeError::Spawn(error) | TreeError::Wait(error) => error.to_string(),
                TreeError::TooLarge => "worker output exceeded its byte limit".into(),
                _ => "contained launch was refused".into(),
            };
            (None, Vec::new(), Vec::new(), false, Some(format!("OAH_ENGINE_LAUNCH_FAILED: {detail}")))
        }
    };
    let stderr = String::from_utf8_lossy(&stderr);
    let stdout = String::from_utf8_lossy(&stdout);
    let observed = header(&stderr, launch);
    let error =
        process_error.or_else(|| {
            if exit != Some(0) {
                Some(format!(
                    "OAH_ENGINE_FAILED: codex exited with {}; read {}",
                    exit.unwrap_or(1),
                    dir.run.path().join("stderr.log").display()
                ))
            } else {
                observed["header_code"].as_str().map(|code| format!(
                "{code}: the engine reported model {} and effort {}; this run does not count",
                observed["header_model"].as_str().unwrap_or("unverified"),
                observed["header_effort"].as_str().unwrap_or("unverified")))
            }
        });
    let status = if timed_out {
        "timed_out"
    } else if error.is_some() {
        "failed"
    } else {
        "finished"
    };
    let next = Budget {
        at: Instant::now() + Duration::from_secs(2),
        cancel: &CancelToken::new(),
    };
    let lock = lock_state(state(dir.run), &next)?;
    let mut record = dir.record(&next)?;
    if record["status"] != "running"
        || super::queue_identity(&record) != super::queue_identity(running)
    {
        return Err(INVALID);
    }
    dir.write("stdout.log", stdout.as_bytes(), &lock, next.at)?;
    dir.write("stderr.log", stderr.as_bytes(), &lock, next.at)?;
    let data = record.as_object_mut().expect("result object");
    if exit.is_some() || timed_out {
        data.extend(observed.as_object().expect("header fields").clone());
        data.extend(
            json!({
                "duration_s": (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0,
                "exit_code": exit, "timed_out": timed_out,
            })
            .as_object()
            .expect("result fields")
            .clone(),
        );
    }
    data.insert("status".into(), json!(status));
    data.insert("finished_at".into(), json!(now()));
    data.insert("error".into(), json!(error));
    write(dir, &record, &lock, next.at)?;
    print!("OAH_RUN_{} run={}", status.to_uppercase(), dir.run.id());
    for key in [
        "status",
        "engine",
        "stage",
        "tier",
        "tier_source",
        "resolved_model",
        "launch_effort",
        "model_judge",
        "header_check",
    ] {
        print!(" {key}={}", record[key].as_str().unwrap_or("None"));
    }
    println!();
    if let Some(error) = error {
        eprintln!("{error}");
    }
    Ok(u8::from(status != "finished"))
}

fn first_header<'a>(text: &'a str, field: &str) -> Option<&'a str> {
    text.split(['\r', '\n']).find_map(|line| {
        let (key, value) = line.trim().split_once(':')?;
        let value = value.trim();
        (key.eq_ignore_ascii_case(field)
            && !value.is_empty()
            && !value.contains(char::is_whitespace))
        .then_some(value)
    })
}

fn header(stderr: &str, launch: &Launch) -> Value {
    static RULES: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../../../src/oah/templates/engines/normalization.json"
        ))
        .expect("packaged normalization rules")
    });
    let model = first_header(stderr, "model");
    let effort = first_header(stderr, "reasoning effort").unwrap_or("unverified");
    let launch_effort = launch.launch_effort.as_str();
    let downgrade = worker_effort::rank(Some(effort))
        .zip(worker_effort::rank(Some(launch_effort)))
        .is_some_and(|(observed, expected)| observed < expected);
    let (status, mut code) = if effort == "unverified" {
        ("unverified", None)
    } else if effort == launch_effort {
        ("match", None)
    } else if downgrade {
        ("downgraded", Some("OAH_EFFORT_DOWNGRADED"))
    } else {
        ("mismatch", Some("OAH_EFFORT_MISMATCH"))
    };
    let version = launch.cli_version.as_deref().unwrap_or("None");
    let (inference, basis, verified) = match (effort, model) {
        ("unverified", _) => (
            None,
            "unverified: the header reported no reasoning effort".into(),
            false,
        ),
        (_, None) => (
            None,
            "unverified: the header reported no model".into(),
            false,
        ),
        (_, Some(model)) if model != launch.model => (
            None,
            format!(
                "unverified: header model {model:?} differs from selected {:?}",
                launch.model
            ),
            false,
        ),
        (_, Some(model)) => {
            match RULES["rules"]
                .as_array()
                .expect("rules list")
                .iter()
                .find(|rule| {
                    rule["engine"] == "codex"
                        && rule["match"] == "exact"
                        && rule["cli_versions"]
                            .as_array()
                            .is_some_and(|versions| versions.contains(&json!(version)))
                        && rule["models"]
                            .as_array()
                            .is_some_and(|models| models.contains(&json!(model)))
                        && rule["map"][effort].is_string()
                }) {
                Some(rule) => (
                    rule["map"][effort].as_str(),
                    format!(
                        "{}: expected mapping from CLI source at {}; not observed served effort",
                        rule["id"].as_str().unwrap_or_default(),
                        rule["evidence"]["commit"].as_str().unwrap_or_default()
                    ),
                    status == "match" && rule["map"][launch_effort].is_string(),
                ),
                None => (
                    None,
                    format!(
                        "unverified: no normalization rule for codex {version} {model} effort {effort}"
                    ),
                    false,
                ),
            }
        }
    };
    if model.is_some_and(|model| model != launch.model) {
        code = Some("OAH_MODEL_MISMATCH");
    }
    json!({"header_model": model.unwrap_or("unverified"), "header_effort": effort,
           "header_check": status, "header_code": code, "effort_verified": verified,
           "effort_observable": status != "unverified", "resolved_inference_effort": inference.unwrap_or("unverified"),
           "normalization_basis": basis})
}
