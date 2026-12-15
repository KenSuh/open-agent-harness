use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
};

mod grade;
mod prereg;
mod run;

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    match args {
        [eval, command, rest @ ..] if eval == "eval" && command == "run" => {
            Some(run::command(rest))
        }
        [sep, eval, command, rest @ ..] if sep == "--" && eval == "eval" && command == "run" => {
            Some(run::command(rest))
        }
        [help, eval, command] if help == "help" && eval == "eval" && command == "run" => {
            Some(run::command(&["--help".into()]))
        }
        [eval, command, rest @ ..] if eval == "eval" && command == "grade" => {
            Some(grade::run(rest))
        }
        [sep, eval, command, rest @ ..] if sep == "--" && eval == "eval" && command == "grade" => {
            Some(grade::run(rest))
        }
        [help, eval, command] if help == "help" && eval == "eval" && command == "grade" => {
            Some(grade::run(&["--help".into()]))
        }
        [eval, command, rest @ ..] if eval == "eval" && command == "prereg" => {
            Some(prereg::run(rest))
        }
        [sep, eval, command, rest @ ..] if sep == "--" && eval == "eval" && command == "prereg" => {
            Some(prereg::run(rest))
        }
        [help, eval, command] if help == "help" && eval == "eval" && command == "prereg" => {
            Some(prereg::run(&["--help".into()]))
        }
        [eval, report, rest @ ..] if eval == "eval" && report == "report" => Some(run(rest)),
        [eval, help] if eval == "eval" && matches!(help.to_str(), Some("-h" | "--help")) => {
            print_platform(format!("{}\n", eval_help()));
            Some(ExitCode::SUCCESS)
        }
        [help, eval] if help == "help" && eval == "eval" => {
            print_platform(format!("{}\n", eval_help()));
            Some(ExitCode::SUCCESS)
        }
        [help, eval, report] if help == "help" && eval == "eval" && report == "report" => {
            print_platform(format!("{}\n", report_help()));
            Some(ExitCode::SUCCESS)
        }
        [sep, eval, report, rest @ ..] if sep == "--" && eval == "eval" && report == "report" => {
            Some(run(rest))
        }
        _ => None,
    }
}

fn eval_help() -> &'static str {
    "usage: oah eval [-h] <eval command> ...\n\npositional arguments:\n  <eval command>\n    prereg        freeze cases, variants, metrics and grader rules before\n                  running\n    run           run every variant on every case in fresh, isolated\n                  workspaces\n    grade         compare a run's outputs with the oracles by explicit match\n                  rules\n    report        aggregate a graded run by split and variant, with its limits\n\noptions:\n  -h, --help      show this help message and exit"
}

fn report_help() -> &'static str {
    "usage: oah eval report [-h] [--json] run_dir\n\npositional arguments:\n  run_dir     the graded run folder\n\noptions:\n  -h, --help  show this help message and exit\n  --json      print the report as JSON"
}

fn platform_text(text: String) -> String {
    if cfg!(windows) {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

fn print_platform(text: String) {
    print!("{}", platform_text(text));
}

fn eprint_platform(text: String) {
    eprint!("{}", platform_text(text));
}

fn run(args: &[OsString]) -> ExitCode {
    let (mut path, mut json_output, mut after_sep) = (None, false, false);
    for arg in args {
        let Some(s) = arg.to_str() else {
            return usage("arguments must be valid UTF-8");
        };
        if !after_sep && s == "--" {
            after_sep = true;
            continue;
        }
        if !after_sep && matches!(s, "-h" | "--help") {
            print_platform(format!("{}\n", report_help()));
            return ExitCode::SUCCESS;
        }
        if !after_sep && s == "--json" {
            json_output = true;
            continue;
        }
        if !after_sep && s.starts_with('-') {
            return usage(&format!("unrecognized arguments: {s}"));
        }
        if path.is_some() {
            return usage(&format!("unrecognized arguments: {s}"));
        }
        path = Some(PathBuf::from(s));
    }
    let Some(path) = path else {
        return usage("the following arguments are required: run_dir");
    };
    match build(&path) {
        Ok(value) => {
            if json_output {
                print_platform(format!(
                    "{}\n",
                    serde_json::to_string_pretty(&value).expect("JSON serializes")
                ));
            } else {
                print_platform(render(&value));
            }
            ExitCode::SUCCESS
        }
        Err((code, message)) => {
            eprint_platform(format!("{code}: {}\n", message.replace('\n', " ")));
            ExitCode::from(1)
        }
    }
}
fn usage(message: &str) -> ExitCode {
    eprint_platform(format!(
        "usage: oah eval report [-h] [--json] run_dir\noah eval report: error: {message}\n"
    ));
    ExitCode::from(2)
}
type Failure = (String, String);
fn read(path: &Path) -> Result<Value, Failure> {
    let bytes = std::fs::read(path).map_err(|e| {
        (
            "OAH_EVAL_RUN_INVALID".into(),
            format!("cannot read {}: {e}", path.display()),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|e| {
        (
            "OAH_EVAL_RUN_INVALID".into(),
            format!("invalid JSON in {}: {e}", path.display()),
        )
    })
}
fn strf<'a>(v: &'a Value, k: &str) -> Result<&'a str, Failure> {
    v.get(k).and_then(Value::as_str).ok_or_else(|| {
        (
            "OAH_EVAL_RUN_INVALID".into(),
            format!("invalid or missing {k}"),
        )
    })
}
fn arr<'a>(v: &'a Value, k: &str) -> Result<&'a [Value], Failure> {
    v.get(k)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| {
            (
                "OAH_EVAL_RUN_INVALID".into(),
                format!("invalid or missing {k}"),
            )
        })
}
fn sum(values: &[Value]) -> Value {
    if values.iter().all(Value::is_i64) {
        let nums: Vec<i64> = values.iter().filter_map(Value::as_i64).collect();
        if nums.is_empty() {
            return json!("unknown");
        }
        if nums.len() != values.len() {
            return json!(format!(
                "unknown ({} of {} recorded)",
                nums.len(),
                values.len()
            ));
        }
        if let Some(total) = nums
            .iter()
            .try_fold(0_i64, |total, value| total.checked_add(*value))
        {
            return json!(total);
        }
    }
    let nums: Vec<f64> = values.iter().filter_map(Value::as_f64).collect();
    if nums.is_empty() {
        json!("unknown")
    } else if nums.len() != values.len() {
        json!(format!(
            "unknown ({} of {} recorded)",
            nums.len(),
            values.len()
        ))
    } else {
        json!(nums.iter().sum::<f64>())
    }
}
fn usage_sum(values: &[Value]) -> Value {
    let mut keys = ["input_tokens", "output_tokens", "cost_usd"]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for value in values {
        if let Some(obj) = value.as_object() {
            keys.extend(obj.keys().cloned());
        }
    }
    if values.iter().all(|v| !v.is_object()) {
        return json!("unknown");
    }
    Value::Object(
        keys.into_iter()
            .map(|k| {
                let vals = values
                    .iter()
                    .map(|v| v.get(&k).cloned().unwrap_or_else(|| json!("unknown")))
                    .collect::<Vec<_>>();
                (k, sum(&vals))
            })
            .collect(),
    )
}
fn build(dir: &Path) -> Result<Value, Failure> {
    let run_path = dir.join("run.json");
    let run = match read(&run_path) {
        Ok(run) => run,
        Err(_) if !run_path.exists() => {
            return Err((
                "OAH_EVAL_RUN_INVALID".into(),
                format!(
                    "{} is not an oah eval run folder (no run.json); pass the folder that oah eval run printed",
                    dir.display()
                ),
            ));
        }
        Err(error) => return Err(error),
    };
    if !run.is_object() {
        return Err((
            "OAH_EVAL_RUN_INVALID".into(),
            format!(
                "{} is not an oah eval run folder (no run.json); pass the folder that oah eval run printed",
                dir.display()
            ),
        ));
    }
    let grade = match read(&dir.join("grade.json")) {
        Ok(v) => v,
        Err(_) if !dir.join("grade.json").exists() => {
            return Err((
                "OAH_EVAL_NOT_GRADED".into(),
                format!(
                    "{} has not been graded; run oah eval grade {} --oracle FILE first",
                    dir.display(),
                    dir.display()
                ),
            ));
        }
        Err(e) => return Err(e),
    };
    let cases = grade
        .get("cases")
        .and_then(Value::as_object)
        .ok_or_else(|| ("OAH_EVAL_RUN_INVALID".into(), "invalid graded cases".into()))?;
    let mut groups: BTreeMap<(String, String), Vec<(Value, Value, Value)>> = BTreeMap::new();
    for entry in arr(&run, "results")? {
        let case_id = strf(entry, "case")?;
        let variant = strf(entry, "variant")?;
        let result_path = strf(entry, "path")?;
        let result_file = dir.join(result_path);
        let result = match read(&result_file) {
            Ok(value) => value,
            Err(_) if !result_file.exists() => {
                return Err((
                    "OAH_EVAL_RUN_INVALID".into(),
                    format!(
                        "{} is missing; the run folder is incomplete, so run again",
                        result_file.display()
                    ),
                ));
            }
            Err(error) => return Err(error),
        };
        if !result.is_object() {
            return Err((
                "OAH_EVAL_RUN_INVALID".into(),
                format!(
                    "{} is missing; the run folder is incomplete, so run again",
                    result_file.display()
                ),
            ));
        }
        let case = cases.get(case_id).ok_or_else(|| {
            (
                "OAH_EVAL_NOT_GRADED".into(),
                format!("{case_id}/{variant} has no grade; run oah eval grade again"),
            )
        })?;
        let vg = case
            .get("variants")
            .and_then(|v| v.get(variant))
            .ok_or_else(|| {
                (
                    "OAH_EVAL_NOT_GRADED".into(),
                    format!("{case_id}/{variant} has no grade; run oah eval grade again"),
                )
            })?;
        groups
            .entry((
                strf(&result, "split")?.into(),
                strf(&result, "variant")?.into(),
            ))
            .or_default()
            .push((result, case.clone(), vg.clone()));
    }
    let mut rows = Vec::new();
    for ((split, variant), items) in groups {
        let rs = items.iter().map(|i| &i.0).collect::<Vec<_>>();
        let gs = items.iter().map(|i| &i.2).collect::<Vec<_>>();
        let unmatched = gs
            .iter()
            .flat_map(|g| g["unmatched"].as_array().into_iter().flatten())
            .collect::<Vec<_>>();
        let tests = gs
            .iter()
            .flat_map(|g| g["tests"].as_array().into_iter().flatten())
            .collect::<Vec<_>>();
        let count = |k: &str| {
            gs.iter()
                .map(|g| g[k].as_array().map_or(0, Vec::len))
                .sum::<usize>()
        };
        let test_count = |s: &str| {
            tests
                .iter()
                .filter(|t| t["result"].as_str() == Some(s))
                .count()
        };
        let nums = |k: &str| rs.iter().map(|r| r[k].clone()).collect::<Vec<_>>();
        let usage_values = rs
            .iter()
            .map(|r| r.get("usage").cloned().unwrap_or_else(|| json!("unknown")))
            .collect::<Vec<_>>();
        let wall = rs
            .iter()
            .map(|r| r["wall_seconds"].as_f64().unwrap_or(0.0))
            .sum::<f64>();
        let expected = items
            .iter()
            .map(|i| i.1["expected"].as_array().map_or(0, Vec::len))
            .sum::<usize>();
        rows.push(json!({"split":split,"variant":variant,"cases":items.len(),"control_flow_only":rs.iter().all(|r|r["label"]=="control-flow-only"),
            "expected":expected,"matched":count("matched"),"missed":count("missed"),"unmatched":unmatched.len(),
            "awaiting_human":unmatched.iter().filter(|u|u["verdict"]=="needs-human-judgement").count(),
            "human_false_positive":unmatched.iter().filter(|u|u["verdict"]=="false-positive").count(),
            "human_other":unmatched.iter().filter(|u|!matches!(u["verdict"].as_str(),Some("needs-human-judgement"|"false-positive"))).count(),
            "tests_fixed":test_count("fixed"),"tests_total":tests.len(),"tests_oracle_invalid":test_count("oracle-invalid"),
            "nonzero_exits":rs.iter().filter(|r|r["exit_code"].as_i64().is_some_and(|n|n!=0)).count(),"timeouts":rs.iter().filter(|r|r["timed_out"]==true).count(),
            "wall_seconds":(wall*1000.0).round()/1000.0,"rounds":sum(&nums("rounds")),"corrections":sum(&nums("corrections")),"usage":usage_sum(&usage_values)}));
    }
    let splits = arr(&run, "cases")?
        .iter()
        .map(|c| c["split"].as_str().unwrap_or("unknown"))
        .collect::<std::collections::BTreeSet<_>>();
    let mut limits = vec![format!(
        "cases run: {} (dev {}, control {}, holdout {})",
        splits.len(),
        splits.iter().filter(|s| **s == "dev").count(),
        splits.iter().filter(|s| **s == "control").count(),
        splits.iter().filter(|s| **s == "holdout").count()
    )];
    let fake = rows
        .iter()
        .filter(|r| r["control_flow_only"] == true)
        .filter_map(|r| r["variant"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    if !fake.is_empty() {
        limits.push(format!("control-flow-only variants: {}; fake engines check the loop's control flow, not whether real defects are found",fake.into_iter().collect::<Vec<_>>().join(", ")));
    }
    let mut unknown = BTreeMap::<String, Vec<String>>::new();
    for row in &rows {
        let v = row["variant"].as_str().unwrap_or("").to_owned();
        for k in ["usage", "rounds", "corrections"] {
            if !row[k].is_number() && !row[k].is_object() {
                unknown.entry(v.clone()).or_default().push(k.into());
            }
        }
        if let Some(obj) = row["usage"].as_object() {
            for (k, val) in obj {
                if !val.is_number() && !val.is_object() {
                    unknown
                        .entry(v.clone())
                        .or_default()
                        .push(format!("usage.{k}"));
                }
            }
        }
    }
    let listed = unknown
        .iter()
        .filter(|(_, m)| !m.is_empty())
        .map(|(v, m)| format!("{v}: {}", m.join(", ")))
        .collect::<Vec<_>>()
        .join("; ");
    limits.push(format!(
        "unknown metrics: {}",
        if listed.is_empty() { "none" } else { &listed }
    ));
    limits.push(format!(
        "findings awaiting human judgement: {}; they are not counted as false positives",
        rows.iter()
            .map(|r| r["awaiting_human"].as_u64().unwrap_or(0))
            .sum::<u64>()
    ));
    if run["prereg_sha256"].is_null() {
        limits.push(
            "no preregistration: this run is exploratory, and holdout cases could not run".into(),
        );
    }
    limits.push("the isolation scan checks enumerated launch channels for honest-author mistakes with physically separate grader-only folders (raw Git blobs, working files, prompt, arguments, environment and literal config/file references); it does not interpret free-text path aliases. It is not a sandbox: a malicious case author or an agent that explores the filesystem is not prevented; that requires a sandbox".into());
    limits.push(
        "these numbers describe these cases and variants only; they are not a general ranking"
            .into(),
    );
    Ok(
        json!({"run_id":run["run_id"],"prereg_sha256":run["prereg_sha256"],"rows":rows,"limits":limits}),
    )
}
fn render(report: &Value) -> String {
    let prereg = report["prereg_sha256"]
        .as_str()
        .map(|s| s.chars().take(12).collect::<String>())
        .unwrap_or_else(|| "none (exploratory)".into());
    let mut lines = vec![format!(
        "oah eval report: run {} · preregistration {prereg}",
        report["run_id"].as_str().unwrap_or("None")
    )];
    for r in report["rows"].as_array().into_iter().flatten() {
        let tag = if r["control_flow_only"] == true {
            " [control-flow-only]"
        } else {
            ""
        };
        let val = |k: &str| {
            if let Some(m) = r[k].as_object() {
                m.iter()
                    .map(|(k, v)| {
                        format!(
                            "{k}={}",
                            v.as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| v.to_string())
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                r[k].as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| r[k].to_string())
            }
        };
        lines.push(format!(
            "split={} variant={}{}",
            r["split"].as_str().unwrap_or(""),
            r["variant"].as_str().unwrap_or(""),
            tag
        ));
        lines.push(format!(
            "  cases {} · expected defects {} · matched {} · missed {}",
            r["cases"], r["expected"], r["matched"], r["missed"]
        ));
        lines.push(format!("  unmatched findings {} ({} awaiting human judgement, {} marked false positive by a human, {} other human verdicts)",r["unmatched"],r["awaiting_human"],r["human_false_positive"],r["human_other"]));
        lines.push(format!(
            "  tests fixed {} of {} (oracle-invalid {}) · non-zero exits {} · timeouts {}",
            r["tests_fixed"],
            r["tests_total"],
            r["tests_oracle_invalid"],
            r["nonzero_exits"],
            r["timeouts"]
        ));
        lines.push(format!(
            "  rework: rounds {} · corrections {}",
            val("rounds"),
            val("corrections")
        ));
        lines.push(format!(
            "  wall time {} s · usage {}",
            r["wall_seconds"],
            val("usage")
        ));
    }
    lines.push("Limits:".into());
    for l in report["limits"].as_array().into_iter().flatten() {
        lines.push(format!("  - {}", l.as_str().unwrap_or("")));
    }
    format!("{}\n", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_known_totals_are_labeled_unknown() {
        assert_eq!(
            sum(&[json!(3), json!("unknown"), json!(2)]),
            json!("unknown (2 of 3 recorded)")
        );
        assert_eq!(
            usage_sum(&[json!({"input_tokens":4}), json!({"output_tokens":7})])["input_tokens"],
            json!("unknown (1 of 2 recorded)")
        );
    }
}
