use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::{Binding, MAX_REVISION_DIGITS, Problem, normalize_newlines, python_repr, python_space};

pub(crate) const RETURN_INVALID: &str = "OAH_INTENT_RETURN_INVALID";
const AC_FORMAT: &str = "'AC<n>: met|unmet|deferred — <evidence>'";

static INTENT_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\AINTENT ([^ ]+)@r([1-9][0-9]*) (sha256:[0-9a-f]{64})\z").unwrap()
});
static AC_CANDIDATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\AAC[0-9]+[\s\x1c-\x1f]*:").unwrap());
static AC_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(AC[1-9][0-9]*): (met|unmet|deferred) (?:—|--) (.+)\z").unwrap()
});

pub(crate) fn check_return(text: &str, binding: &Binding<'_>) -> Result<Vec<String>, Vec<Problem>> {
    let normalized = normalize_newlines(text);
    let expected = binding.line();
    let quoted = python_repr(&expected);
    let problem = |message| Problem::new(RETURN_INVALID, message);
    let mut intent_problems = Vec::new();
    let mut ac_problems = Vec::new();
    let (mut intent_count, mut received) = (0, "");
    let mut counts = HashMap::new();
    let bound_acs: HashSet<_> = binding.acs.iter().map(String::as_str).collect();
    let mut invented = Vec::new();
    for (index, raw) in normalized.split('\n').enumerate() {
        let number = index + 1;
        let line = raw.trim_matches(python_space);
        if line.starts_with("INTENT") {
            match INTENT_LINE
                .captures(line)
                .filter(|matched| !matched[1].chars().any(python_space))
            {
                None => intent_problems.push(problem(format!(
                    "line {number}: malformed INTENT line {}; write exactly {quoted}",
                    python_repr(line)
                ))),
                Some(matched) if matched[2].len() > MAX_REVISION_DIGITS => {
                    intent_problems.push(problem(format!(
                        "line {number}: INTENT revision is too large; write exactly {quoted}"
                    )));
                }
                Some(_) => {
                    intent_count += 1;
                    received = line;
                }
            }
        } else if AC_CANDIDATE.is_match(line) {
            if let Some(matched) = AC_LINE
                .captures(line)
                .filter(|matched| !matched[3].starts_with(python_space))
            {
                let id = matched.get(1).expect("AC id capture").as_str();
                let status = matched.get(2).expect("AC status capture").as_str();
                let entry = counts.entry(id).or_insert_with(|| {
                    if !bound_acs.contains(id) {
                        invented.push(id);
                    }
                    (0, status)
                });
                entry.0 += 1;
            } else {
                ac_problems.push(problem(format!(
                    "line {number}: malformed AC line {}; write {AC_FORMAT}",
                    python_repr(line)
                )));
            }
        }
    }
    match intent_count {
        0 => intent_problems.push(problem(format!(
            "the INTENT line is missing; end the return with {quoted}"
        ))),
        1 if received != expected => intent_problems.push(problem(format!(
            "{received} does not match the bound intent; write {quoted}"
        ))),
        1 => {}
        _ => intent_problems.push(problem(
            "there is more than one INTENT line; keep exactly one".into(),
        )),
    }

    let mut statuses = Vec::with_capacity(binding.acs.len());
    for id in binding.acs {
        match counts.get(id.as_str()) {
            None => ac_problems.push(problem(format!(
                "the {id} line is missing; add one {AC_FORMAT} line for it"
            ))),
            Some((1, status)) => statuses.push((*status).to_owned()),
            Some(_) => ac_problems.push(problem(format!(
                "there is more than one {id} line; keep exactly one"
            ))),
        }
    }
    for id in invented {
        ac_problems.push(problem(format!(
            "{id} is not a success condition of {}@r{}; remove that line",
            binding.id, binding.revision_decimal
        )));
    }
    intent_problems.extend(ac_problems);
    if intent_problems.is_empty() {
        Ok(statuses)
    } else {
        Err(intent_problems)
    }
}
