use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::LazyLock;

use caseless::default_case_fold_str as casefold;
use regex::Regex;
use serde_json::{Value, json};

use super::{
    CONFIG, Entry, Error, Git, Lease, Records, array, base_config, proof, relative, short, word,
};
use crate::config::{SourceConfig, SourceValue};
use crate::fsx::{Fingerprint, read_regular_optional};
use crate::gates::{
    self,
    ledger::parse_text,
    status::{Verdict, structural_status},
};
use crate::intent::{python_repr, python_space};
use crate::review_records::digest;

const SEVERITIES: [&str; 4] = ["P0", "P1", "P2", "P3"];
const GATE_SUMMARY: &str = "GATES.summary.md";
const TEMPLATE: &str = include_str!("../../../../../src/oah/templates/review/summary.md");
const DEFAULT_CRITICAL: &[&str] = &[
    ".github/workflows/**",
    "**/AGENTS.md",
    "**/AGENTS.override.md",
    "**/CLAUDE.md",
    "**/CLAUDE.local.md",
    "**/.claude/**",
    "**/.codex/**",
    "**/.agents/**",
    "**/migrations/**",
    CONFIG,
];

pub(super) fn patterns(settings: &SourceConfig) -> Result<Vec<&str>, Error> {
    let values = settings.file().values();
    let invalid = |key, description| {
        Error::new(
            "OAH_CONFIG_INVALID",
            format!(
                "{}: review.{key} must be {description}; fix it, or remove it to use the default",
                settings.where_()
            ),
            69,
        )
    };
    let Some(section) = values.get("review") else {
        return Ok(DEFAULT_CRITICAL.to_vec());
    };
    let table = section.as_table().ok_or_else(|| {
        Error::new(
            "OAH_CONFIG_INVALID",
            format!(
                "{}: review must be a table; use [review] in .oah/config.toml and retry",
                settings.where_()
            ),
            69,
        )
    })?;
    for (key, description) in [
        (
            "max_rounds",
            "a whole number of at least 1 (leave it out for no ceiling)",
        ),
        ("round_attempts", "a whole number of at least 1"),
    ] {
        if table
            .get(key)
            .is_some_and(|value| value.as_integer().is_none_or(|count| count < 1))
        {
            return Err(invalid(key, description));
        }
    }
    if let Some(value) = table.get("codex_sha256") {
        let pin = value
            .as_str()
            .ok_or_else(|| invalid("codex_sha256", "a string"))?;
        let pin = pin.trim().to_ascii_lowercase();
        let pin = pin.strip_prefix("sha256:").unwrap_or(&pin);
        if !pin.is_empty() && !super::shape::is_digest(&format!("sha256:{pin}")) {
            return Err(invalid(
                "codex_sha256",
                "the 64 hex digits of the reviewer CLI's sha256, or empty",
            ));
        }
    }
    if table.get("codex_version").is_some_and(|value| {
        value
            .as_str()
            .is_none_or(|version| !version.chars().all(crate::intent::python_printable))
    }) {
        return Err(invalid(
            "codex_version",
            "one line of text, the first line of codex --version (such as \"codex-cli 0.163.0\"), or empty",
        ));
    }
    let Some(globs) = table.get("critical_paths") else {
        return Ok(DEFAULT_CRITICAL.to_vec());
    };
    globs
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .map(|item| item.as_str().filter(|s| !s.is_empty()))
                .collect()
        })
        .ok_or_else(|| invalid("critical_paths", "an array of glob strings"))
}

fn glob(pattern: &str) -> Result<Regex, Error> {
    let mut regex = String::from(r"\A");
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' if chars.next_if_eq(&'*').is_some() => {
                regex.push_str(if chars.next_if_eq(&'/').is_some() {
                    "(?:.*/)?"
                } else {
                    ".*"
                });
            }
            '*' => regex.push_str("[^/]*"),
            '?' => regex.push_str("[^/]"),
            ch => regex.push_str(&regex::escape(&ch.to_string())),
        }
    }
    regex.push_str(r"\z");
    Regex::new(&regex).map_err(|_| {
        Error::new(
            "OAH_CONFIG_INVALID",
            "review.critical_paths contains an unsupported glob",
            69,
        )
    })
}

pub(super) fn critical(git: &Git<'_>, base: &str, head: &str) -> Result<Vec<String>, Error> {
    let settings = base_config(git, base)?;
    let globs = patterns(&settings)?
        .into_iter()
        .map(|pattern| Ok((glob(pattern)?, glob(&casefold(pattern))?)))
        .collect::<Result<Vec<_>, Error>>()?;
    let out = git.checked(&[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--name-only",
        "-z",
        base,
        head,
        "--",
    ])?;
    let mut paths = Vec::new();
    for path in out.split(|b| *b == 0).filter(|path| !path.is_empty()) {
        let path = std::str::from_utf8(path)
            .map_err(|_| git.failed("git diff returned a non-UTF-8 path"))?;
        let folded = casefold(path);
        if path == CONFIG
            || globs.iter().any(|(pattern, insensitive)| {
                pattern.is_match(path) || insensitive.is_match(&folded)
            })
        {
            paths.push(path.to_owned());
        }
    }
    paths.sort();
    Ok(paths)
}

pub(super) struct Gates {
    pub json: Value,
    pub text: String,
}

fn gate_report(
    state: &str,
    verified: Option<&str>,
    gates: &[Value],
    digest: Option<&str>,
    text: String,
) -> Gates {
    Gates {
        json: json!({"state": state, "verified": verified, "gates": gates, "digest": digest}),
        text,
    }
}

fn counts(gates: &[Value]) -> String {
    let mut found = BTreeMap::<&str, usize>::new();
    for gate in gates {
        *found.entry(word(&gate["status"])).or_default() += 1;
    }
    let counts = ["met", "abandoned"]
        .into_iter()
        .filter_map(|status| found.remove(status).map(|count| (status, count)))
        .collect::<Vec<_>>();
    counts
        .into_iter()
        .chain(found)
        .map(|(status, count)| format!("{count} {status}"))
        .reduce(|left, right| format!("{left}, {right}"))
        .unwrap_or_else(|| "no gates".into())
}

fn parse_summary(data: &[u8]) -> Option<(&str, Vec<Value>)> {
    static ROW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\A(?:(G[1-9][0-9]{0,3}) (met|abandoned) binding=(?:run|attest|carry|none)",
            r" title=[a-f0-9]{64} check=(?:[a-f0-9]{64}|none) expect=(?:[a-f0-9]{64}|none)",
            r" evidence=[a-f0-9]{64} inputs=(?:[a-f0-9]{64}|none)|ledger: [a-f0-9]{64}|",
            r"# oah gates summary v1|verified: (?:unlazy|structural))\z",
        ))
        .expect("gate summary grammar")
    });
    let mut lines = std::str::from_utf8(data).ok()?.lines();
    if lines.next()? != "# oah gates summary v1" {
        return None;
    }
    let verified = lines.next()?.strip_prefix("verified: ")?;
    if !matches!(verified, "unlazy" | "structural") {
        return None;
    }
    let mut gates = Vec::new();
    for line in lines {
        let row = ROW.captures(line)?;
        if let Some(id) = row.get(1) {
            gates.push(json!({"id": id.as_str(), "status": &row[2]}));
        }
    }
    Some((verified, gates))
}

fn ledger_paths(task: &str, declared: &[String]) -> Vec<String> {
    if declared.is_empty() {
        vec![format!(".oah/tasks/{task}/GATES.md")]
    } else {
        declared.to_vec()
    }
}

pub(super) fn committed_gates(
    git: &Git<'_>,
    head: &str,
    task: &str,
    declared: &[String],
) -> Result<Gates, Error> {
    let settings = gates::settings(git.root).map_err(Error::config)?;
    let commit_ledgers = matches!(
        settings.get("commit_ledgers"), Some(SourceValue::Value(value)) if value.value().as_bool() == Some(true)
    );
    let missing = |path: &str| {
        gate_report(
            "missing",
            None,
            &[],
            None,
            format!(
                "no {} committed at HEAD; run oah gates check {task}, then commit it",
                code(path, 200)
            ),
        )
    };
    if commit_ledgers {
        let paths = ledger_paths(task, declared);
        let mut gates = Vec::new();
        let mut identity = Vec::new();
        for path in &paths {
            let Some(raw) = (if relative(path) {
                git.blob(head, path)?
            } else {
                None
            }) else {
                return Ok(missing(&paths[0]));
            };
            let status = structural_status(&parse_text(&String::from_utf8_lossy(&raw)));
            gates.extend(
                status
                    .states
                    .iter()
                    .map(|(id, status)| json!({"id": id, "status": status.as_str()})),
            );
            identity.push((path, Fingerprint::of(&raw).to_hex()));
        }
        let hash = digest(&serde_json::to_vec(&identity).expect("gate ledger identity"));
        return Ok(gate_report(
            "ledgers",
            Some("structural"),
            &gates,
            Some(&hash),
            format!(
                "{} (ledgers committed with [gates] commit_ledgers; structural reading)",
                counts(&gates)
            ),
        ));
    }
    let path = format!(".oah/tasks/{task}/{GATE_SUMMARY}");
    let Some(raw) = git.blob(head, &path)? else {
        return Ok(missing(&path));
    };
    let hash = digest(&raw);
    Ok(if let Some((verified, gates)) = parse_summary(&raw) {
        gate_report(
            "committed",
            Some(verified),
            &gates,
            Some(&hash),
            format!(
                "{} (verified by {verified}) · `{GATE_SUMMARY}` `{hash}`",
                counts(&gates)
            ),
        )
    } else {
        gate_report(
            "invalid",
            None,
            &[],
            Some(&hash),
            format!(
                "{} at HEAD does not match the summary grammar; run oah gates check {task} again and commit it",
                code(&path, 200)
            ),
        )
    })
}

fn local_ledgers(worktree: &Path, task: &str, declared: &[String]) -> Vec<Value> {
    ledger_paths(task, declared)
        .iter()
        .enumerate()
        .map(|(index, rel)| {
            let read = || {
                if !relative(rel) {
                    return Err(());
                }
                let path = worktree.join(rel);
                match path.canonicalize() {
                    Ok(resolved)
                        if !worktree
                            .canonicalize()
                            .is_ok_and(|root| resolved.starts_with(root)) =>
                    {
                        return Err(());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(_) => return Err(()),
                    _ => {}
                }
                read_regular_optional(&path).map_err(|_| ()).map(|data| {
                    data.map(|(raw, _)| {
                        structural_status(&parse_text(&String::from_utf8_lossy(&raw)))
                    })
                })
            };
            let (state, gates) = match read() {
                Ok(Some(status)) if status.verdict != Verdict::Invalid => (
                    "read",
                    status
                        .states
                        .into_iter()
                        .filter(|(_, state)| state.as_str() != "met")
                        .map(|(id, state)| json!({"id": id, "state": state.as_str()}))
                        .collect(),
                ),
                Ok(None) => ("missing", Vec::new()),
                _ => ("unreadable", Vec::new()),
            };
            json!({"position": index + 1, "state": state, "gates": gates})
        })
        .collect()
}

pub(super) fn round(entry: &Entry) -> Value {
    let r = &entry.record;
    let reviewer = &r["reviewer"];
    let independent = r
        .get("independent")
        .cloned()
        .unwrap_or_else(|| json!("unknown"));
    let label = match independent.as_bool() {
        Some(true) => "independent",
        Some(false) => "not independent",
        None => "independence unknown",
    };
    let findings: BTreeMap<_, _> = SEVERITIES
        .into_iter()
        .map(|severity| {
            (
                severity,
                array(&r["findings"])
                    .iter()
                    .filter(|item| item["severity"] == severity)
                    .count(),
            )
        })
        .collect();
    json!({
        "receipt": entry.name, "digest": entry.digest, "round": r["round"], "series_round": r["series_round"],
        "base": r["base"], "head": r["head"], "verdict": r["verdict"], "outcome": r["outcome"],
        "independent": independent, "independence": label, "effort_verified": reviewer["effort_verified"] == true,
        "reviewer": {"engine": reviewer["engine"], "cli_version": reviewer["cli_version"], "cli_sha256": reviewer["cli_sha256"]},
        "findings": findings, "decision_stop_reason": r["decision_stop_reason"],
    })
}

fn finding(entry: &Entry, id: &Value, item: &Value) -> Value {
    json!({"receipt": entry.name, "finding_id": id, "severity": item["severity"],
        "axis": item["axis"], "location": item["location"], "title": item["title"]})
}

pub(super) fn follow_ups(latest: Option<&Entry>) -> Vec<Value> {
    let Some(entry) = latest.filter(|entry| entry.record["outcome"] == "converged") else {
        return Vec::new();
    };
    let findings: BTreeMap<_, _> = array(&entry.record["findings"])
        .iter()
        .map(|item| (word(&item["finding_id"]), item))
        .collect();
    array(&entry.record["follow_ups"])
        .iter()
        .filter_map(|id| {
            let item = findings.get(word(id))?;
            matches!(item["severity"].as_str(), Some("P2" | "P3")).then(|| finding(entry, id, item))
        })
        .collect()
}

pub(super) fn handoff(
    git: &Git<'_>,
    worktree: &Path,
    head: &str,
    records: &Records,
    lease: &Lease,
    latest: Option<&Entry>,
) -> Value {
    let reviewed = latest.map(|entry| {
        json!({"receipt": entry.name, "round": entry.record["round"],
        "head": entry.record["head"], "verdict": entry.record["verdict"]})
    });
    let findings = latest
        .map(|entry| {
            array(&entry.record["findings"])
                .iter()
                .filter(|item| proof::blocking(item))
                .map(|item| finding(entry, &item["finding_id"], item))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({
        "reviewed": reviewed, "head": head, "head_moved": latest.is_some_and(|item| item.record["head"] != head),
        "findings": findings, "gates": {"reading": "structural", "rerun": false, "freshness_checked": false,
            "ledgers": local_ledgers(worktree, records.task(), &lease.gates)},
        "resume": proof::resume(git, worktree, head, records, lease, latest),
    })
}

fn code(text: &str, limit: usize) -> String {
    let mut flat = text
        .split(python_space)
        .filter(|field| !field.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if let Some((offset, _)) = flat.char_indices().nth(limit) {
        let prior = flat[..offset]
            .char_indices()
            .next_back()
            .expect("positive limit")
            .0;
        flat.truncate(prior);
        flat.push('…');
    }
    if flat.is_empty() {
        return "(none)".into();
    }
    let mut longest = 0;
    let mut run = 0;
    for ch in flat.chars() {
        run = if ch == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    let pad = if flat.starts_with('`') || flat.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{flat}{pad}{fence}")
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        _ => value.to_string(),
    }
}

fn row(round: &Value) -> String {
    let reviewer = &round["reviewer"];
    let name = [&reviewer["engine"], &reviewer["cli_version"]]
        .into_iter()
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let sha: String = reviewer["cli_sha256"]
        .as_str()
        .filter(|sha| !sha.is_empty())
        .unwrap_or("unknown")
        .chars()
        .take(12)
        .collect();
    let cell = |text: &str| code(text, 200).replace('|', "\\|");
    format!(
        "| R{} | `{}..{}` | {} | {} | {} | {} | {} sha256 {} | `{}` |",
        round["round"],
        short(word(&round["base"])),
        short(word(&round["head"])),
        word(&round["verdict"]),
        word(&round["outcome"]),
        word(&round["independence"]),
        if round["effort_verified"] == true {
            "effort verified"
        } else {
            "effort unverified"
        },
        cell(if name.is_empty() { "reviewer" } else { &name }),
        cell(&sha),
        word(&round["digest"])
    )
}

fn finding_line(item: &Value, handoff: bool) -> String {
    let id = shown(&item["finding_id"]);
    let axis = shown(&item["axis"]);
    let label = |value: &str| {
        if !handoff
            && !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            value.to_owned()
        } else {
            code(value, 200)
        }
    };
    format!(
        "{} {} {} {} — {}",
        label(&id),
        word(&item["severity"]),
        label(&axis),
        code(&shown(&item["location"]), 200),
        code(&shown(&item["title"]), 200)
    )
}

fn handoff_text(block: &Value) -> String {
    if block.is_null() {
        return String::new();
    }
    let reviewed = &block["reviewed"];
    let mut last = if reviewed.is_null() {
        "none (no valid receipt)".into()
    } else {
        format!(
            "`{}` (R{}, verdict {})",
            word(&reviewed["head"]),
            reviewed["round"],
            word(&reviewed["verdict"])
        )
    };
    if block["head_moved"] == true {
        write!(
            last,
            ". HEAD is `{}`, a different commit",
            word(&block["head"])
        )
        .expect("write to string");
    }
    let source = reviewed["receipt"]
        .as_str()
        .map_or("the latest receipt".into(), |name| {
            format!("the latest receipt ({name})")
        });
    let mut text = format!(
        "\n\n**Handoff** (not converged at HEAD)\n\n- **Last reviewed head:** {last}\n- **P0/P1 findings in {source}:** a correction may already be applied\n"
    );
    text.push_str(&lines(&block["findings"], "  - none", |item| {
        format!("  - {}", finding_line(item, true))
    }));
    text.push_str("\n- **Gates not met:** a structural reading of the local ledgers. Nothing was re-run and evidence freshness was not checked, so a met box can still be stale");
    let ledgers = array(&block["gates"]["ledgers"]);
    for ledger in ledgers {
        let many = ledgers.len() > 1;
        let label = if many {
            format!("ledger {}", ledger["position"])
        } else {
            "the ledger".into()
        };
        let line = match word(&ledger["state"]) {
            "missing" => format!("{label} is missing"),
            "unreadable" => format!("{label} could not be read"),
            _ => {
                let listed = array(&ledger["gates"])
                    .iter()
                    .map(|gate| {
                        format!("{} {}", code(word(&gate["id"]), 200), word(&gate["state"]))
                    })
                    .reduce(|left, right| format!("{left}, {right}"))
                    .unwrap_or_else(|| "none in this reading".into());
                if many {
                    format!("{label}: {listed}")
                } else {
                    listed
                }
            }
        };
        write!(text, "\n  - {line}").expect("write to string");
    }
    let resume = &block["resume"];
    let command = resume["command"]
        .as_str()
        .map_or("no command".into(), |text| code(text, 800));
    write!(text, "\n- **Suggested next command:** {command}").expect("write to string");
    if let Some(note) = resume["note"].as_str() {
        write!(text, ". Note: {note}").expect("write to string");
    }
    write!(text, ". {}", word(&resume["guidance"])).expect("write to string");
    text
}

fn lines(values: &Value, none: &str, line: impl FnMut(&Value) -> String) -> String {
    let values = array(values);
    if values.is_empty() {
        none.into()
    } else {
        values.iter().map(line).collect::<Vec<_>>().join("\n")
    }
}

pub(super) fn markdown(summary: &Value, gate_text: &str) -> String {
    static VARIABLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\$[a-z_]+").expect("template variables"));
    let latest = array(&summary["rounds"]).last();
    let head = word(&summary["head"]);
    let status = if summary["status"]["converged"] == true {
        let latest = latest.expect("convergence has a receipt");
        format!(
            "converged at head `{}` ({}, `{}`)",
            short(head),
            word(&latest["receipt"]),
            word(&latest["digest"])
        )
    } else {
        format!(
            "not converged: {}",
            code(word(&summary["status"]["reason"]), 800)
        )
    };
    let problems = if array(&summary["problems"]).is_empty() {
        String::new()
    } else {
        format!(
            "\n**History problems** (`oah land` refuses until they are resolved):\n{}",
            lines(&summary["problems"], "", |problem| format!(
                "- {}",
                code(word(problem), 400)
            ))
        )
    };
    let template = TEMPLATE.replace("\r\n", "\n");
    let text = VARIABLE.replace_all(&template, |field: &regex::Captures<'_>| match &field[0] {
        "$task" => code(word(&summary["task"]), 200),
        "$intent" => summary["intent"]
            .as_str()
            .map_or("no intent binding recorded".into(), |intent| {
                code(intent, 600)
            }),
        "$head" => code(head, 200),
        "$status" => status.clone(),
        "$handoff" => handoff_text(&summary["handoff"]),
        "$rounds" => lines(&summary["rounds"], "| (none) | | | | | | | |", row),
        "$gates" => gate_text.to_owned(),
        "$follow_ups" => lines(&summary["follow_ups"], "- none", |item| {
            format!("- {}", finding_line(item, false))
        }),
        "$critical" => lines(&summary["critical_paths"], "- none", |path| {
            format!("- {}", code(word(path), 200))
        }),
        "$problems" => problems.clone(),
        other => python_repr(other),
    });
    format!("{}\n", text.trim_end_matches('\n'))
}
