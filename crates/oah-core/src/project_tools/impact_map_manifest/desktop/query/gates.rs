use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use super::rows::{Rows, Via};
use crate::fsx::skill_publish::{Content, Folder};
use crate::gates::ledger::parse_text;
use crate::intent::python_space;
use crate::project_tools::impact_map_manifest::{Error, Located, file_key, locate, store};
use crate::project_tools::runner::{QueryBinding as Binding, QueryLayer, QueryLayerState};

pub(super) fn project(
    root: &Folder,
    ledgers: &BTreeMap<String, String>,
    needles: &[(&str, Via)],
    rows: &mut Rows<'_>,
) -> Result<(QueryLayerState, u64), Error> {
    let (state, count, _) = project_with_diagnostic(root, ledgers, needles, rows)?;
    Ok((state, count))
}

pub(super) fn project_with_diagnostic(
    root: &Folder,
    ledgers: &BTreeMap<String, String>,
    needles: &[(&str, Via)],
    rows: &mut Rows<'_>,
) -> Result<(QueryLayerState, u64, Option<String>), Error> {
    if ledgers.is_empty() {
        return Ok((QueryLayerState::None, 0, None));
    }
    let invalid = |rows: &mut Rows<'_>, message| {
        rows.clear_gates();
        Ok((QueryLayerState::Invalid, 0, Some(message)))
    };
    let mut count = 0;
    let mut remaining = store::MAP_LIMIT;
    for (path, key) in ledgers {
        rows.check()?;
        if key == "excluded-symlink" {
            return invalid(
                rows,
                format!(
                    "OAH_GATES_INVALID: {path} is linked or outside the repository; replace it with a regular ledger inside the repository and retry"
                ),
            );
        }
        let Ok(Located::File(folder, name)) = locate(root, path) else {
            return invalid(rows, format!("OAH_GATES_INVALID: cannot locate {path}"));
        };
        let Ok(Content::Bytes(bytes)) = folder.read_working_file(name, remaining as u64) else {
            return invalid(rows, format!("OAH_GATES_INVALID: cannot read {path}"));
        };
        remaining -= bytes.len();
        if &file_key(&bytes) != key {
            return Err(Error::ChangedDuringCapture);
        }
        let ledger = parse_text(&String::from_utf8_lossy(&bytes));
        if !ledger.errors.is_empty() {
            return invalid(
                rows,
                format!(
                    "OAH_GATES_INVALID: {path} cannot be parsed ({} problems); fix it with oah gates lint before querying impact",
                    ledger.errors.len()
                ),
            );
        }
        count += ledger.gates.len() as u64;
        for gate in ledger.gates {
            rows.check()?;
            let check = gate.check.as_deref().unwrap_or("");
            let expect = gate.expect.as_deref().unwrap_or("");
            push_row(rows, needles, path, &gate.id, check, expect)?;
        }
    }
    Ok((QueryLayerState::Available, count, None))
}

pub(in crate::project_tools::impact_map_manifest) fn push_row(
    rows: &mut Rows<'_>,
    needles: &[(&str, Via)],
    ledger: &str,
    id: &str,
    check: &str,
    expect: &str,
) -> Result<(), Error> {
    if let Some(binding) = needles
        .iter()
        .filter(|(_, via)| *via != Via::Stem)
        .filter_map(|(needle, _)| binding(check, expect, needle))
        .min()
    {
        let source = format!("{ledger}#{id}");
        let detail = format!("binding={}", super::binding_word(binding));
        rows.push(
            binding,
            QueryLayer::Gates,
            "gate",
            (&source, None),
            &detail,
            0,
        )?;
    }
    Ok(())
}

fn binding(check: &str, expect: &str, needle: &str) -> Option<Binding> {
    if names(expect, needle) {
        Some(Binding::Pin)
    } else if names(check, needle) {
        Some(classify_command(check, needle).unwrap_or(Binding::Link))
    } else {
        None
    }
}

fn names(text: &str, needle: &str) -> bool {
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_.\-/\\+@~]+").expect("valid token regex"));
    TOKEN.find_iter(text).any(|token| {
        let token = token.as_str().replace('\\', "/");
        let token = token.trim_end_matches(['.', '-']);
        suffix(token, needle) || token.split(['/', '.']).any(|part| part == needle)
    })
}

fn suffix(path: &str, needle: &str) -> bool {
    path.strip_suffix(needle)
        .is_some_and(|before| before.is_empty() || before.ends_with('/'))
}

fn clean(word: &str) -> String {
    word.trim_matches(|ch| "\"'`,()[]{}<>".contains(ch))
        .replace('\\', "/")
}

pub(in crate::project_tools::impact_map_manifest) fn classify_command(
    text: &str,
    needle: &str,
) -> Option<Binding> {
    for segment in text.split("&&").flat_map(|part| part.split(['|', ';'])) {
        let words: Vec<_> = segment
            .split(python_space)
            .filter(|word| !word.is_empty())
            .skip_while(|word| {
                matches!(*word, "-" | "$" | ">" | "#" | "%") || clean(word).ends_with(':')
            })
            .map(clean)
            .collect();
        let Some(position) = words.iter().position(|word| suffix(word, needle)) else {
            continue;
        };
        let programs: Vec<_> = words[..position]
            .iter()
            .map(|word| {
                let name = word.rsplit('/').next().unwrap_or_default().to_lowercase();
                name.strip_suffix(".exe")
                    .map_or_else(|| name.clone(), str::to_owned)
            })
            .collect();
        if programs.iter().any(|word| {
            matches!(
                word.as_str(),
                "sha256sum"
                    | "sha1sum"
                    | "sha512sum"
                    | "shasum"
                    | "md5sum"
                    | "b2sum"
                    | "cksum"
                    | "hash-object"
                    | "get-filehash"
                    | "certutil"
                    | "grep"
                    | "egrep"
                    | "fgrep"
                    | "rg"
                    | "ag"
                    | "findstr"
                    | "select-string"
                    | "cmp"
                    | "diff"
            )
        }) {
            return Some(Binding::Pin);
        }
        if position == 0
            || programs.iter().any(|word| {
                matches!(
                    word.as_str(),
                    "pythonw"
                        | "py"
                        | "node"
                        | "bash"
                        | "sh"
                        | "zsh"
                        | "dash"
                        | "pwsh"
                        | "powershell"
                        | "ruby"
                        | "perl"
                        | "deno"
                        | "bun"
                        | "tsx"
                        | "ts-node"
                        | "php"
                        | "uv"
                        | "npx"
                        | "pipx"
                        | "source"
                        | "."
                        | "call"
                        | "exec"
                        | "env"
                ) || word.strip_prefix("python").is_some_and(|version| {
                    version
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || byte == b'.')
                })
            })
        {
            return Some(Binding::Exec);
        }
    }
    None
}
