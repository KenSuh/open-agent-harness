use super::interpreter::{self, Identity, MISSING_IDENTITY};
use super::{
    DAY_SECONDS, Entry, Inspection, Query, QueryRunner, TOOL_LIMIT, differences, now, observation,
    unknown,
};
use crate::fsx::{RegularOpenError, open_regular};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};

pub(super) fn inspect(
    entry: &Entry,
    python: Option<&str>,
    domain: &str,
    run: &mut QueryRunner<'_>,
) -> Inspection {
    let tail = ["-m", "oah", "sources", "check", "--scheduled"];
    let arguments = std::iter::once(python)
        .chain(tail.map(Some))
        .collect::<Vec<_>>();
    let mut desired = entry.source_definition(python);
    desired["domain"] = json!(domain);
    desired["arguments"] = json!(arguments);
    desired["triggers"] = json!([{"type": "interval", "seconds": DAY_SECONDS}]);
    desired["outputs"] = json!({"stdout": entry.log_path, "stderr": entry.log_path});
    desired["constraints"] = json!({"process_type": "background"});

    let target = format!("{domain}/{}", entry.name());
    let result = run("launchctl", &["print", &target]);
    let at = now();
    let output = match result {
        Query::Missing => return Inspection::unavailable("tool-missing"),
        Query::Timeout => {
            return without_run(
                entry,
                Inspection::query_error(
                    desired,
                    "launchctl print did not answer in time",
                    "print-timeout",
                ),
            );
        }
        Query::Failed(Some(113), ref stderr)
            if stderr.contains("Could not find service") || stderr.trim() == "not found" =>
        {
            let file = plist_state(entry, &arguments);
            let (state, reasons) = if file == "absent" {
                ("absent", vec![])
            } else {
                (
                    "file-only",
                    vec![format!("plist-{file}"), "not-loaded".into()],
                )
            };
            return without_run(
                entry,
                Inspection::new(state, Some(desired), None, reasons, vec![], vec![]),
            );
        }
        Query::Failed(_, _) | Query::Inaccessible => {
            return without_run(
                entry,
                Inspection::query_error(desired, "launchctl print failed", "print-failed"),
            );
        }
        Query::Output(output) => output,
    };

    let print = observation("launchctl print", &output, &at);
    let (mut effective, mut missing, runs) = definition(entry, &output, &target, domain);
    let observed_run = runs.map_or_else(|| unknown("not-reported"), |(runs, last_exit)| {
        json!({"status": "observed", "runs": runs, "last_exit": last_exit, "observation": print})
    });
    let mut observations = vec![print];
    let mut disabled = None;
    if let Query::Output(text) = run("launchctl", &["print-disabled", domain]) {
        observations.push(observation("launchctl print-disabled", &text, &at));
        disabled = disabled_override(&text, entry.name());
    }
    if disabled.is_none() {
        missing.push("enablement");
    }
    let (state, effective, reasons) = if !missing.is_empty() {
        (
            "unverifiable",
            None,
            missing
                .iter()
                .map(|fact| format!("missing:{fact}"))
                .collect(),
        )
    } else if disabled == Some(true) {
        effective["enabled"] = json!(false);
        (
            "disabled",
            Some(effective),
            vec!["disabled-override".into()],
        )
    } else if python.is_none() {
        missing.push("compat-python");
        (
            "unverifiable",
            Some(effective),
            vec!["missing:compat-python".into()],
        )
    } else {
        let registered = effective["program"].as_str();
        let identity = interpreter::compare(python.expect("configured Python"), registered);
        let mut comparison = desired.clone();
        if identity != Identity::Different {
            comparison["program"] = json!(registered);
            comparison["arguments"][0] = json!(registered);
        }
        let mut reasons: Vec<_> = differences(&comparison, &effective).into_iter().collect();
        let state = if identity == Identity::Unverifiable {
            missing.push(MISSING_IDENTITY);
            reasons.push(format!("missing:{MISSING_IDENTITY}"));
            "unverifiable"
        } else {
            desired = comparison;
            let mut plist_arguments = arguments;
            if identity == Identity::Same {
                plist_arguments[0] = registered;
            }
            let file = plist_state(entry, &plist_arguments);
            if file != "match" {
                reasons.push(format!("plist-{file}"));
            }
            if reasons.is_empty() {
                "scheduled"
            } else {
                "scheduled-different"
            }
        };
        (state, Some(effective), reasons)
    };
    let mut inspection = Inspection::new(
        state,
        Some(desired),
        effective,
        reasons,
        missing.into_iter().map(str::to_owned).collect(),
        observations,
    );
    inspection.bind_run(entry, observed_run);
    inspection
}

fn without_run(entry: &Entry, mut inspection: Inspection) -> Inspection {
    inspection.bind_run(entry, unknown("not-reported"));
    inspection
}

fn plist_state(entry: &Entry, arguments: &[Option<&str>]) -> &'static str {
    let file = match open_regular(entry.plist.as_deref().expect("launchd plist")) {
        Ok((file, _)) => file,
        Err(RegularOpenError::Open(error) | RegularOpenError::Inspect(error))
            if error.kind() == io::ErrorKind::NotFound =>
        {
            return "absent";
        }
        Err(_) => return "unreadable",
    };
    let mut bytes = Vec::new();
    if file
        .take(TOOL_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() > TOOL_LIMIT
    {
        return "unreadable";
    }
    if arguments[0].is_none() {
        return "unverifiable";
    }
    if bytes == entry.launchd_plist_for(arguments.iter().flatten().copied().map(Into::into)) {
        "match"
    } else {
        "differs"
    }
}

fn disabled_override(text: &str, name: &str) -> Option<bool> {
    let mut lines = text.trim().lines();
    if lines.next()?.trim() != "disabled services = {" || lines.next_back()?.trim() != "}" {
        return None;
    }
    let label = format!("\"{name}\"");
    for line in lines {
        if let Some((key, value)) = line.split_once("=>")
            && key.trim() == label
        {
            return match value.trim().to_ascii_lowercase().as_str() {
                "disabled" | "true" => Some(true),
                "enabled" | "false" => Some(false),
                _ => None,
            };
        }
    }
    Some(false)
}

type RunFields<'a> = (Option<&'a str>, Option<&'a str>);

fn definition<'a>(
    entry: &Entry,
    text: &'a str,
    target: &str,
    domain: &str,
) -> (Value, Vec<&'static str>, Option<RunFields<'a>>) {
    let mut lines = text.lines();
    let invalid = || (Value::Null, vec!["print-format"], None);
    if lines.next().map(str::trim) != Some(&format!("{target} = {{"))
        || lines.next_back().map(str::trim) != Some("}")
    {
        return invalid();
    }
    let (mut fields, mut blocks) = (BTreeMap::new(), BTreeMap::new());
    let mut block: Option<(&str, usize, Vec<&str>)> = None;
    for line in lines {
        let content = line.trim();
        let indent = line.len() - line.trim_start().len();
        if let Some((key, start_indent, values)) = block.as_mut() {
            if content == "}" && indent <= *start_indent {
                blocks.entry(*key).or_insert_with(|| std::mem::take(values));
                block = None;
            } else {
                values.push(content);
            }
        } else if let Some((key, value)) = content.split_once(" = ") {
            if value == "{" {
                block = Some((key, indent, Vec::new()));
            } else {
                fields.entry(key).or_insert(value);
            }
        }
    }
    if block.is_some() {
        return invalid();
    }
    let get = |key| fields.get(key).copied();
    let mut missing = Vec::new();
    if !blocks.contains_key("arguments") {
        missing.push("arguments");
    }
    for (fact, key) in [
        ("working-directory", "working directory"),
        ("run-interval", "run interval"),
        ("spawn-type", "spawn type"),
    ] {
        if get(key).is_none() {
            missing.push(fact);
        }
    }
    let runs = (get("runs"), get("last exit code"));
    let runs = (runs.0.is_some() || runs.1.is_some()).then_some(runs);
    let arguments = blocks.get("arguments").map_or(&[][..], Vec::as_slice);
    let environment: BTreeMap<_, _> = blocks
        .get("environment")
        .iter()
        .flat_map(|items| items.iter())
        .filter_map(|line| line.split_once(" => "))
        .filter(|(key, _)| !matches!(*key, "XPC_SERVICE_NAME" | "OSLogRateLimit"))
        .collect();

    let mut triggers = Vec::new();
    if let Some((seconds, unit)) = get("run interval").and_then(|value| value.split_once(' '))
        && matches!(unit, "second" | "seconds")
        && let Ok(seconds) = seconds.parse::<u64>()
    {
        triggers.push(json!({"type": "interval", "seconds": seconds}));
    }
    let mut extra = BTreeSet::new();
    for (prefix, kind) in [
        ("event triggers", "event"),
        ("sockets", "socket"),
        ("calendar", "calendar"),
        ("keepalive", "keep-alive"),
        ("keep alive", "keep-alive"),
        ("watch paths", "watch-path"),
        ("queue directories", "queue-directory"),
        ("start on mount", "mount"),
    ] {
        if fields
            .iter()
            .any(|(key, value)| key.starts_with(prefix) && !matches!(*value, "" | "0"))
            || blocks
                .iter()
                .any(|(key, values)| key.starts_with(prefix) && !values.is_empty())
        {
            extra.insert(kind);
        }
    }
    let properties = get("properties").unwrap_or_default().to_ascii_lowercase();
    for (word, kind) in [("runatload", "run-at-load"), ("keepalive", "keep-alive")] {
        if properties.contains(word) {
            extra.insert(kind);
        }
    }
    triggers.extend(extra.into_iter().map(|kind| json!({"type": kind})));

    let mut effective = entry.source_definition(get("program").or(arguments.first().copied()));
    effective["domain"] = json!(domain);
    effective["arguments"] = json!(arguments);
    effective["working_directory"] = json!(get("working directory"));
    effective["environment"] = json!(environment);
    effective["triggers"] = json!(triggers);
    effective["outputs"] = json!({"stdout": get("stdout path"), "stderr": get("stderr path")});
    let spawn = get("spawn type")
        .and_then(|v| v.split_whitespace().next())
        .map(str::to_ascii_lowercase);
    effective["constraints"] = json!({"process_type": spawn});
    (effective, missing, runs)
}
