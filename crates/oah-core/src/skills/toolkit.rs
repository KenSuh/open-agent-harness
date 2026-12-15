mod frontmatter;

use crate::fsx::skill_publish::Engine;
use crate::intent::python_repr;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub(super) const SHIPPED_CATALOG: &str =
    include_str!("../../../../src/oah/templates/toolkit/upstreams.json");
const UPSTREAM: &str = "UPSTREAM.json";
const MARKER: &str = ".oah-skill.json";

pub(super) fn cache_dir(state: &Path) -> PathBuf {
    state.join("toolkit").join("cache")
}

pub(super) fn published_item(root: &Path, name: &str) -> Option<PathBuf> {
    let item = root.join(name);
    item.join(UPSTREAM).is_file().then_some(item)
}

#[derive(Deserialize)]
struct Catalog {
    bundled: Vec<Bundled>,
    linked: Vec<Linked>,
    mcp: Vec<Mcp>,
}

#[derive(Deserialize)]
struct Bundled {
    name: String,
    repository: String,
    commit: String,
    spdx: String,
}

#[derive(Deserialize)]
struct Linked {
    name: String,
    source: String,
    version: String,
    license: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Step {
    Run { run: Vec<String> },
    Manual { manual: String },
}

#[derive(Deserialize)]
struct Mcp {
    name: String,
    package: String,
    version: String,
    templates: Vec<String>,
    source: String,
    license: String,
}

#[derive(Serialize)]
pub struct Row {
    pub name: String,
    pub status: String,
    pub version: String,
    pub source: String,
    pub license: String,
    pub location: String,
}

pub fn list_rows(
    bundle: Option<&Path>,
    state: &Path,
    repo: &Path,
    home: &Path,
) -> io::Result<Vec<Row>> {
    let catalog: Catalog = serde_json::from_str(SHIPPED_CATALOG)?;
    let mut rows = Vec::new();
    let cache = super::inventory::path_spelling(&cache_dir(state));
    let bundle = bundle.map(super::inventory::path_spelling);
    for entry in &catalog.bundled {
        let bundled = bundle
            .as_deref()
            .and_then(|root| published_item(root, &entry.name));
        rows.push(item_row(entry, bundled.as_deref(), "bundled"));
        if let Some(cached) = published_item(&cache, &entry.name) {
            rows.push(item_row(entry, Some(&cached), "cached"));
        }
    }
    rows.extend(catalog.linked.into_iter().map(|entry| {
        let steps = entry.steps.into_iter().map(|step| match step {
            Step::Run { run } => run.join(" "),
            Step::Manual { manual } => format!("(type in the tool) {manual}"),
        });
        Row {
            name: entry.name,
            status: "linked".into(),
            version: entry.version,
            source: entry.source,
            license: entry.license,
            location: format!("install: {}", steps.collect::<Vec<_>>().join(" && ")),
        }
    }));
    rows.extend(catalog.mcp.into_iter().map(|entry| Row {
        name: entry.name,
        status: "mcp template (pinned)".into(),
        version: format!("{}@{}", entry.package, entry.version),
        source: entry.source,
        license: entry.license,
        location: format!("templates: {}", entry.templates.join(", ")),
    }));
    for (base, scope) in [(repo, "project"), (home, "global")] {
        for (engine, label) in [(Engine::Claude, "claude"), (Engine::Codex, "codex")] {
            let root = base.join(engine.skill_folder()).join("skills");
            if !root.is_dir() {
                continue;
            }
            let mut folders = fs::read_dir(&root)?
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()?;
            folders.sort_by_cached_key(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if cfg!(windows) {
                    name.to_lowercase()
                } else {
                    name.into_owned()
                }
            });
            for folder in folders {
                let name = folder.file_name().unwrap_or_default().to_string_lossy();
                if !name.starts_with('.') && folder.join("SKILL.md").is_file() {
                    rows.push(installed_row(&folder, &name, label, scope));
                }
            }
        }
    }
    Ok(rows)
}

fn short(version: &str) -> String {
    match version.chars().count() {
        0 => "-".into(),
        40 => version.chars().take(12).collect(),
        _ => version.into(),
    }
}

fn item_row(entry: &Bundled, folder: Option<&Path>, status: &str) -> Row {
    let (version, location) = match folder {
        None => (
            short(&entry.commit),
            "(fetched from upstream on install)".into(),
        ),
        Some(folder) => match upstream_commit(&folder.join(UPSTREAM)) {
            Ok(commit) => (short(&commit), folder.display().to_string()),
            Err(error) => (
                "-".into(),
                format!("(unreadable: OAH_TOOLKIT_CATALOG_INVALID: {error})"),
            ),
        },
    };
    Row {
        name: entry.name.clone(),
        status: status.into(),
        version,
        source: entry.repository.clone(),
        license: entry.spdx.clone(),
        location,
    }
}

fn string<'a>(record: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    record
        .get(key)
        .ok_or_else(|| format!("missing {}", python_repr(key)))?
        .as_str()
        .filter(|text| key == "subpath" || !text.is_empty())
        .ok_or_else(|| format!("{key} must be a non-empty string"))
}

fn strings<'a>(record: &'a Map<String, Value>, key: &str) -> Result<Vec<&'a str>, String> {
    let read = |items: &'a [Value]| {
        items
            .iter()
            .map(|entry| entry.as_str().filter(|text| !text.is_empty()))
            .collect::<Option<_>>()
    };
    match record.get(key) {
        None => Ok(Vec::new()),
        Some(value) => value
            .as_array()
            .and_then(|items| read(items))
            .ok_or_else(|| format!("{key} must be a list of strings")),
    }
}

fn full_commit(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn upstream_commit(path: &Path) -> Result<String, String> {
    let read = || -> Result<String, String> {
        let value = json_file(path).map_err(|error| format!("cannot be read ({error})"))?;
        let record = value.as_object().ok_or("expected a JSON object")?;
        for key in [
            "name",
            "repository",
            "subpath",
            "ref",
            "commit",
            "spdx",
            "license_path",
            "license_file",
            "license_sha256",
        ] {
            string(record, key)?;
        }
        let mut paths = vec![string(record, "license_file")?];
        for key in ["notice_files", "executables"] {
            paths.extend(strings(record, key)?);
        }
        let files = record
            .get("files")
            .and_then(Value::as_object)
            .filter(|files| {
                files
                    .values()
                    .all(|value| value.as_str().is_some_and(full_commit))
            })
            .ok_or("files must map each path to its git blob id")?;
        string(record, "fetched")?;
        strings(record, "include")?;
        let commit = string(record, "commit")?;
        if !full_commit(commit) {
            return Err("commit must be a full 40-character commit id".into());
        }
        for name in paths.into_iter().chain(files.keys().map(String::as_str)) {
            if name.contains(['\\', ':'])
                || name.split('/').any(|part| matches!(part, "" | "." | ".."))
            {
                return Err(format!(
                    "{} must be a relative path inside the item",
                    python_repr(name)
                ));
            }
        }
        Ok(commit.into())
    };
    read().map_err(|error| format!("{}: {error}", path.display()))
}

fn json_file(path: &Path) -> io::Result<Value> {
    let text = fs::read_to_string(path)?
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    serde_json::from_str(&text).map_err(|error| {
        let problem = match error
            .to_string()
            .split(" at line ")
            .next()
            .unwrap_or_default()
        {
            "key must be a string" => "Expecting property name enclosed in double quotes",
            "expected value" | "EOF while parsing a value" => "Expecting value",
            "expected `:`" => "Expecting ':' delimiter",
            "expected `,` or `}`" | "expected `,` or `]`" => "Expecting ',' delimiter",
            "trailing characters" => "Extra data",
            _ => return io::Error::new(io::ErrorKind::InvalidData, error),
        };
        let row = error.line().max(1);
        let head: usize = text
            .split_inclusive('\n')
            .take(row - 1)
            .map(|line| line.chars().count())
            .sum();
        let line = text.split('\n').nth(row - 1).unwrap_or_default();
        let offset = if error.is_eof() {
            error.column()
        } else {
            error.column().saturating_sub(1)
        };
        let column = line
            .char_indices()
            .take_while(|(index, _)| *index < offset)
            .count();
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{problem}: line {row} column {} (char {})",
                column + 1,
                head + column
            ),
        )
    })
}

fn metadata_at(path: &Path) -> Result<Option<Map<String, Value>>, String> {
    match json_file(path) {
        Ok(Value::Object(record)) => Ok(Some(record)),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "{}: unreadable ({error}); reinstall the skill with oah skills install",
            path.display()
        )),
    }
}

fn installed_row(folder: &Path, name: &str, engine: &str, scope: &str) -> Row {
    let location = folder.display().to_string();
    match installed_metadata(folder) {
        Ok((skill, origin)) => Row {
            name: skill.name,
            status: format!("installed ({engine} {scope}, {origin})"),
            version: short(skill.version.as_deref().unwrap_or_default()),
            source: skill.source.unwrap_or_else(|| "-".into()),
            license: skill.license.unwrap_or_else(|| "-".into()),
            location,
        },
        Err(error) => Row {
            name: name.into(),
            status: format!("installed ({engine} {scope}, unreadable)"),
            version: "-".into(),
            source: "-".into(),
            license: "-".into(),
            location: format!("{location}: OAH_SKILL_INVALID: {error}"),
        },
    }
}

fn installed_metadata(folder: &Path) -> Result<(frontmatter::Metadata, &'static str), String> {
    let path = folder.join("SKILL.md");
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("{}: cannot be read ({error})", path.display()))?;
    let mut skill = frontmatter::metadata(&text, &path.display().to_string())?;
    let mut record = metadata_at(&folder.join(MARKER))?;
    let managed = record
        .as_ref()
        .and_then(|marker| marker.get("kit"))
        .and_then(Value::as_str)
        == Some("open-agent-harness");
    if record.is_none() {
        for ancestor in folder.ancestors().take(5) {
            record = metadata_at(&ancestor.join(UPSTREAM))?;
            if record.is_some() {
                break;
            }
        }
    }
    if let Some(record) = record {
        skill.version = frontmatter::text(record.get("commit")).or(skill.version);
        skill.source = frontmatter::text(record.get("repository"));
        skill.license = frontmatter::text(record.get("spdx")).or(skill.license);
    }
    Ok((skill, if managed { "oah" } else { "other" }))
}
