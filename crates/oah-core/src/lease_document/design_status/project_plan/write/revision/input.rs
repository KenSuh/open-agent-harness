use super::{BigInt, BigUint, Parts, PlanResult, conflict, input_error, refused};
use crate::design_records::{check_part, pages, valid_digest, valid_event};
use crate::intent::{python_repr, python_space, read_source};
use regex::Regex;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

const MAX_BYTES: usize = 1024 * 1024;

pub(super) fn read_parts<'a>(
    file: Option<&'a str>,
    items: Vec<&'a str>,
    mut stdin: impl Read,
) -> PlanResult<Vec<(&'a str, String)>> {
    let mut stdin_used = false;
    let mut read = |file: &str, name: &str| {
        let what = format!("{name} part");
        if file != "-" {
            let mut path: PathBuf = Path::new(file)
                .components()
                .filter(|component| *component != Component::CurDir)
                .collect();
            if path.as_os_str().is_empty() {
                path.push(".");
            }
            return read_source(&path).map_err(|error| {
                input_error(format!("cannot use {file} for the {what}: {error}"))
            });
        }
        if std::mem::replace(&mut stdin_used, true) {
            return Err(input_error("standard input (-) can give only one part"));
        }
        let mut bytes = Vec::new();
        (&mut stdin)
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| input_error(format!("cannot read standard input: {error}")))?;
        if bytes.len() >= MAX_BYTES {
            return Err(input_error(format!(
                "the {what} text on standard input must be under {MAX_BYTES} bytes (1 MiB)"
            )));
        }
        String::from_utf8(bytes)
            .map_err(|_| input_error(format!("the {what} text on standard input is not UTF-8")))
    };
    let mut parts = Vec::new();
    if let Some(file) = file {
        parts.push(("design", read(file, "design")?));
    }
    for item in items {
        let (name, file) = item
            .split_once('=')
            .filter(|(_, file)| !file.is_empty())
            .ok_or_else(|| {
                input_error(format!(
                    "--part {}: write NAME=FILE, such as request=request.md",
                    python_repr(item)
                ))
            })?;
        check_part(name)?;
        if parts.iter().any(|(given, _)| *given == name) {
            return Err(input_error(format!("the {name} part is given twice")));
        }
        parts.push((name, read(file, name)?));
    }
    Ok(parts)
}

pub(super) fn normalize_parts(parts: Vec<(&str, String)>) -> PlanResult<Parts> {
    parts
        .into_iter()
        .map(|(name, text)| Ok((name.into(), normalize(name, &text)?)))
        .collect()
}

fn normalize(name: &str, text: &str) -> PlanResult<Vec<u8>> {
    let text = pages::normal(text.as_bytes()).expect("UTF-8 input");
    if text.contains('\0') {
        return Err(input_error(format!(
            "the {name} part text holds a NUL character; remove it"
        )));
    }
    if text.trim_matches(python_space).is_empty() {
        return Err(input_error(format!(
            "the {name} part text is empty; give the text, or drop the part"
        )));
    }
    if text.len() >= MAX_BYTES {
        return Err(input_error(format!(
            "the {name} part text is {} bytes; a part must be under {MAX_BYTES} bytes (1 MiB)",
            text.len()
        )));
    }
    for (row, line) in text.split('\n').enumerate() {
        if line
            .trim_start_matches(python_space)
            .as_bytes()
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"<!-- oah"))
        {
            let number = row + 1;
            return Err(input_error(format!(
                "line {number} of the {name} part text starts with '<!-- oah', which oah keeps for its own markers; indent it inside a code example or reword it"
            )));
        }
    }
    Ok(text.into_bytes())
}

pub(super) fn validate_parts(parts: &Parts, previous_request: Option<&str>) -> PlanResult<()> {
    if !parts.contains_key("design") {
        return Err(input_error("a design needs its design part (--file)"));
    }
    if parts.len() > 16 {
        return Err(input_error("a revision holds at most 16 parts"));
    }
    if let Some(previous) = previous_request
        && !parts
            .get("request")
            .is_some_and(|text| text.starts_with(previous.as_bytes()))
    {
        return Err(input_error(
            "the request part keeps the user's own words: a new revision's request must start with the previous request text, with corrections added after it, and it cannot be dropped",
        ));
    }
    Ok(())
}

pub(super) fn line<'a>(value: &'a str, field: &str) -> PlanResult<&'a str> {
    let text = value.trim_matches(python_space);
    if text.is_empty() || text.chars().count() > 200 || text.bytes().any(|b| b.is_ascii_control()) {
        return Err(input_error(format!(
            "give the {field} as one line of up to 200 characters, without tabs, control characters or characters UTF-8 cannot store"
        )));
    }
    Ok(text)
}

pub(super) fn event(value: Option<&str>) -> PlanResult<String> {
    match value {
        Some(value) if valid_event(value) => Ok(value.into()),
        Some(value) => Err(refused(
            "OAH_DESIGN_ID_INVALID",
            format!(
                "event ID {}: use letters, digits, '.', '_' or '-' (up to 64, starting with a letter or digit)",
                python_repr(value)
            ),
        )),
        None => super::token::<8>(),
    }
}

pub(super) fn revision(value: &BigInt, field: &str) -> PlanResult<BigUint> {
    value
        .to_biguint()
        .filter(|n| n != &BigUint::ZERO && n <= &999_999_999u32.into())
        .ok_or_else(|| {
            refused(
                "OAH_DESIGN_ID_INVALID",
                format!("{field} {value}: use a whole number from 1"),
            )
        })
}

pub(super) fn digest(value: &str, field: &str) -> PlanResult<()> {
    if !valid_digest(value) {
        return Err(refused(
            "OAH_DESIGN_ID_INVALID",
            format!(
                "{field} {}: use the sha256:<64 hex> digest that oah design status or show printed",
                python_repr(value)
            ),
        ));
    }
    Ok(())
}

pub(super) fn wiki_parts(
    path: &str,
    bytes: Option<&[u8]>,
    state: &str,
    record: &super::DesignRecord<'_>,
) -> PlanResult<Parts> {
    if state == "missing" {
        return Err(refused(
            "OAH_DESIGN_NOT_FOUND",
            format!("{path} does not exist, so there is no edit to register"),
        ));
    }
    if state == "foreign" {
        return Err(refused(
            "OAH_DESIGN_PAGE_FOREIGN",
            format!("{path} has no `oah: design-page` mark; oah does not read parts from it"),
        ));
    }
    static REVISION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^<!-- OAH:DESIGN revision=([1-9][0-9]{0,8}) digest=(sha256:[0-9a-f]{64}) format=([1-9][0-9]{0,3}) -->$").unwrap()
    });
    static PART: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^<!-- OAH:DESIGN_PART ([a-z0-9]+(?:-[a-z0-9]+)*) -->$").unwrap()
    });
    let text = bytes.and_then(pages::normal).expect("marked text is UTF-8");
    let lines = text.split('\n').collect::<Vec<_>>();
    let mut revisions = lines
        .iter()
        .enumerate()
        .filter_map(|(row, line)| REVISION.captures(line).map(|found| (row, found)));
    let unreadable = || {
        refused(
            "OAH_DESIGN_UNREGISTERED_EDIT",
            format!(
                "{path} lost its revision or part markers, so oah cannot tell the parts apart; restore the markers, then retry"
            ),
        )
    };
    let (row, found) = revisions.next().ok_or_else(unreadable)?;
    if revisions.next().is_some() || &found[3] != "1" {
        return Err(unreadable());
    }
    let markers = lines
        .iter()
        .enumerate()
        .filter_map(|(number, line)| {
            let found = PART.captures(line)?;
            Some((number, found.get(1)?.as_str()))
        })
        .collect::<Vec<_>>();
    if markers.first().map(|(number, _)| *number) != Some(row + 1)
        || markers
            .iter()
            .map(|(_, name)| name)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != markers.len()
    {
        return Err(unreadable());
    }
    let number = found[1].parse::<BigUint>().expect("decimal page revision");
    let current = record.current();
    if record
        .revision(&number)
        .is_none_or(|info| info.digest != found[2])
    {
        return Err(conflict(format!(
            "{path} shows revision {number}, which is not in this design's history; merge the edit by hand"
        )));
    }
    if number != current.revision {
        return Err(conflict(format!(
            "{path} was edited from revision {number}, but the design is at revision {}; copy the edit, delete the page, run `oah design reconcile`, re-apply the edit, then retry",
            current.revision
        )));
    }
    markers
        .iter()
        .enumerate()
        .map(|(index, (start, name))| {
            check_part(name)?;
            let end = markers.get(index + 1).map_or(lines.len(), |(row, _)| *row);
            let segment = &lines[start + 1..end];
            let segment = segment.strip_prefix(&[""]).unwrap_or(segment);
            Ok(((*name).into(), normalize(name, &segment.join("\n"))?))
        })
        .collect()
}
