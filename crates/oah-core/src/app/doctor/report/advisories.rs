use super::{Project, ToolProbe, printable, read_record, updates, valid_timestamp};
use crate::agents::{Probe, Resolution};
use crate::config::{SourceConfig, Table};
use crate::error::codes::UNSUPPORTED_BATCH_SHIM;
use crate::fsx;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const TIERS: [&str; 4] = ["low", "medium", "high", "max"];
const BACKEND_UNAVAILABLE: &str = "native model selection is unavailable";
const CATALOG_LIMIT: u64 = 2 * 1024 * 1024;
const MCP_LOG_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Advisories {
    mcp: Vec<McpNotice>,
    models: Vec<ModelNotice>,
    model_error: Option<&'static str>,
    agent_error: Option<&'static str>,
    updates: Vec<updates::Notice>,
}

impl Advisories {
    pub(super) fn read(project: Option<&Project>, home: Option<&Path>) -> Self {
        let Some(project) = project else {
            return Self::default();
        };
        let mcp = project
            .state
            .as_deref()
            .ok()
            .and_then(mcp_notices)
            .unwrap_or_default();
        let (models, model_error) = match model_notices(project) {
            Ok((rows, have_choices)) => (rows, have_choices.then_some(BACKEND_UNAVAILABLE)),
            Err(error) => (Vec::new(), Some(error)),
        };
        let agent_error = tier_files_present(&project.root).then(|| {
            if project.config.is_err() {
                "ConfigError"
            } else if let Err(error) = project.state.as_ref() {
                *error
            } else {
                BACKEND_UNAVAILABLE
            }
        });
        let updates = updates::read(project, home);
        Self {
            mcp,
            models,
            model_error,
            agent_error,
            updates,
        }
    }

    pub(super) fn add_json(&self, report: &mut Value) {
        report["mcp_notices"] = json!(self.mcp);
        report["model_notices"] = json!(self.models);
        if let Some(error) = self.model_error {
            report["model_notices_error"] = json!(error);
        }
        if let Some(error) = self.agent_error {
            report["agent_notices_error"] = json!(error);
        }
        if !self.updates.is_empty() {
            report["update_notices"] = json!(self.updates);
        }
    }

    pub(super) fn write_text(&self, output: &mut String) {
        if !self.mcp.is_empty() {
            output.push_str("\nMCP template pins with a newer npm version (from the last oah skills update; no network used):\n");
            for notice in &self.mcp {
                write!(
                    output,
                    "  {}: {} {} -> {}",
                    notice.pin.name, notice.pin.package, notice.pin.version, notice.latest
                )
                .unwrap();
                if !notice.checked.is_empty() {
                    write!(output, " (checked {})", notice.checked).unwrap();
                }
                output.push('\n');
            }
            output.push_str("      you: change the version in your MCP config when you choose to; oah never edits it\n      kit maintainers: bump the mcp/ templates and the catalog entry\n");
        }
        if !self.models.is_empty() {
            output.push_str("\nListed models in no tier pool (from the stored catalog and current config; no network used):\n");
            for notice in &self.models {
                write!(output, "  {}", notice.message).unwrap();
                if !notice.date.is_empty() {
                    write!(output, " (checked {})", notice.date).unwrap();
                }
                output.push('\n');
            }
            output.push_str(
                "      this includes every currently unpooled model, not only new ones\n",
            );
        }
        if let Some(error) = self.agent_error {
            output.push_str("\nSubagent files (from the stored catalog, the stored or packaged scores and current config; no network used):\n");
            write!(
                output,
                "  The subagent files could not be checked ({error})"
            )
            .unwrap();
            if error != BACKEND_UNAVAILABLE {
                output.push_str("; fix .oah/config.toml, then run oah doctor");
            }
            output.push('\n');
        }
        if !self.updates.is_empty() {
            output.push_str("\nTool updates (oah update status shows the last pass):\n");
            for notice in &self.updates {
                writeln!(output, "  {}", printable(&notice.message)).unwrap();
            }
        }
    }

    pub(super) fn write_model_status(&self, output: &mut String) {
        match self.model_error {
            Some(BACKEND_UNAVAILABLE) => {
                writeln!(
                    output,
                    "Model choices were not computed ({BACKEND_UNAVAILABLE})."
                )
                .unwrap();
            }
            Some(error) => {
                writeln!(
                    output,
                    "Model notices could not be read ({error}); run oah models to see why."
                )
                .unwrap();
            }
            None => {}
        }
    }
}

#[derive(Deserialize)]
struct Catalog {
    mcp: Vec<McpPin>,
}

#[derive(Deserialize, Serialize)]
struct McpPin {
    #[serde(rename(serialize = "item"))]
    name: String,
    package: String,
    #[serde(rename(serialize = "pinned"))]
    version: String,
    templates: Vec<String>,
}

#[derive(Serialize)]
struct McpNotice {
    #[serde(flatten)]
    pin: McpPin,
    latest: String,
    checked: String,
}

fn mcp_notices(state: &Path) -> Option<Vec<McpNotice>> {
    let pins: Catalog = serde_json::from_str(include_str!(
        "../../../../../../src/oah/templates/toolkit/upstreams.json"
    ))
    .expect("release MCP catalog");
    let raw = read_record(&state.join("toolkit/updates.jsonl"), MCP_LOG_LIMIT).ok()??;
    let lines = raw.strip_suffix(b"\n")?;
    let mut latest = HashMap::new();
    for line in lines.split(|byte| *byte == b'\n') {
        let record = serde_json::from_slice::<Value>(line).ok()?;
        let row = record.as_object()?;
        if row.get("kind").and_then(Value::as_str) == Some("mcp")
            && row.get("status").and_then(Value::as_str) == Some("notice")
            && let Some(item) = row.get("item").and_then(Value::as_str)
        {
            latest.insert(item.to_owned(), record);
        }
    }
    Some(
        pins.mcp
            .into_iter()
            .filter_map(|pin| {
                let record = latest.get(&pin.name)?;
                let latest = record["new_version"].as_str()?;
                newer(latest, &pin.version).then(|| McpNotice {
                    pin,
                    latest: latest.to_owned(),
                    checked: utc_stamp(&record["ts"]).unwrap_or_default(),
                })
            })
            .collect(),
    )
}

fn newer(candidate: &str, pinned: &str) -> bool {
    static SEMVER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\A(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)",
            r"(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?",
            r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?\z",
        ))
        .expect("npm version pattern")
    });
    let Some(candidate) = (candidate.len() <= 64)
        .then(|| SEMVER.captures(candidate))
        .flatten()
    else {
        return false;
    };
    let Some(pinned) = SEMVER.captures(pinned) else {
        return false;
    };
    let numeric = |left: &str, right: &str| (left.len(), left).cmp(&(right.len(), right));
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let candidate_pre = candidate.get(4).map(|part| part.as_str());
    if candidate_pre.is_some_and(|pre| {
        pre.split('.')
            .any(|part| digits(part) && part.len() > 1 && part.starts_with('0'))
    }) {
        return false;
    }
    for i in 1..=3 {
        match numeric(&candidate[i], &pinned[i]) {
            Ordering::Equal => {}
            ordering => return ordering.is_gt(),
        }
    }
    let pinned_pre = pinned.get(4).map(|part| part.as_str());
    match (candidate_pre, pinned_pre) {
        (None, Some(_)) => true,
        (Some(left), Some(right)) => {
            let mut parts = right.split('.');
            for a in left.split('.') {
                let Some(b) = parts.next() else { return true };
                let order = match (digits(a), digits(b)) {
                    (true, true) => numeric(a, b),
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => a.cmp(b),
                };
                if !order.is_eq() {
                    return order.is_gt();
                }
            }
            false
        }
        _ => false,
    }
}

fn utc_stamp(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    let utc = text
        .strip_suffix('Z')
        .or_else(|| text.strip_suffix("+00:00"))?;
    if utc.len() < 19
        || !utc
            .bytes()
            .all(|byte| byte.is_ascii_digit() || b"-T:.".contains(&byte))
    {
        return None;
    }
    valid_timestamp(text).then(|| format!("{utc}Z"))
}

#[derive(Serialize)]
struct ModelNotice {
    code: &'static str,
    engine: &'static str,
    model: String,
    date: String,
    message: String,
}

fn model_notices(project: &Project) -> Result<(Vec<ModelNotice>, bool), &'static str> {
    let config = project.config.as_ref().map_err(|_| "ConfigError")?;
    let engines = [
        ("claude", model_pool(config, "claude")?),
        ("codex", model_pool(config, "codex")?),
    ];
    let state = project.state.as_ref().map_err(|error| *error)?;
    let Some(raw) = read_record(&state.join("models/catalog.json"), CATALOG_LIMIT)
        .ok()
        .flatten()
    else {
        return Ok((Vec::new(), false));
    };
    let Ok(stored) = serde_json::from_slice::<Value>(&raw) else {
        return Ok((Vec::new(), false));
    };
    let mut notices = Vec::new();
    let mut have_choices = false;
    for (engine, pool) in engines {
        let Some(rows) = stored[engine]["models"].as_array() else {
            continue;
        };
        let named = rows.iter().filter(|row| row["name"].is_string());
        if named.clone().any(|row| !row["listed"].is_boolean()) {
            continue;
        }
        have_choices = true;
        let Some(pool) = pool else { continue };
        let date = utc_stamp(&stored[engine]["checked_at"])
            .map_or_else(String::new, |stamp| stamp[..10].to_owned());
        let names: BTreeSet<_> = named
            .filter(|row| row["listed"] == true)
            .filter_map(|row| row["name"].as_str())
            .filter(|model| plain_name(model) && !pool.contains(model))
            .collect();
        for model in names {
            const CODE: &str = "OAH_MODEL_NEW_UNPOOLED";
            notices.push(ModelNotice {
                code: CODE,
                engine,
                model: model.to_owned(),
                date: date.clone(),
                message: format!("{CODE}: the {engine} CLI lists {model}, which is in no [engines.{engine}.tier_pools] entry, so the judge will not pick it. To qualify it, add the name to [engines.{engine}.tier_pools] in .oah/config.toml; oah will not add it for you"),
            });
        }
    }
    Ok((notices, have_choices))
}

fn plain_name(name: &str) -> bool {
    name.len() <= 128
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn engine_table<'a>(
    config: &'a SourceConfig,
    engine: &str,
) -> Result<Option<&'a Table>, &'static str> {
    let table = config
        .file()
        .values()
        .get("engines")
        .map(|value| value.as_table().ok_or("ConfigError"))
        .transpose()?;
    table
        .and_then(|table| table.get(engine))
        .map(|value| value.as_table().ok_or("ConfigError"))
        .transpose()
}

fn model_pool<'a>(
    config: &'a SourceConfig,
    engine: &str,
) -> Result<Option<BTreeSet<&'a str>>, &'static str> {
    let Some(pool) = engine_table(config, engine)?.and_then(|table| table.get("tier_pools")) else {
        return Ok(None);
    };
    let pool = pool.as_table().ok_or("ConfigError")?;
    let mut names = BTreeSet::new();
    for (tier, entries) in pool.iter() {
        if !TIERS.contains(&tier) {
            return Err("EngineError");
        }
        for value in entries.as_array().ok_or("EngineError")? {
            names.insert(
                value
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .ok_or("EngineError")?,
            );
        }
    }
    Ok((!pool.is_empty()).then_some(names))
}

fn tier_files_present(root: &Path) -> bool {
    let claude = root.join(".claude");
    let agents = claude.join("agents");
    let real_folder = |path: &Path| {
        path.symlink_metadata()
            .is_ok_and(|meta| meta.is_dir() && !meta.is_symlink())
    };
    real_folder(&claude)
        && real_folder(&agents)
        && TIERS.iter().any(|tier| {
            agents
                .join(format!("oah-{tier}.md"))
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file())
        })
}

pub(super) fn write_reviewer_pin(
    output: &mut String,
    probe: &ToolProbe<'_>,
    project: Option<&Project>,
) {
    output.push_str("\nReviewer pin (read from disk; oah doctor never runs the reviewer CLI):\n");
    match reviewer_pin(probe, project) {
        Ok((path, sha256)) => {
            writeln!(
                output,
                "  codex entry: {}",
                printable(&path.display().to_string())
            )
            .unwrap();
            writeln!(
                output,
                "  sha256: {sha256} (the value for [review] codex_sha256)"
            )
            .unwrap();
        }
        Err(error) => {
            writeln!(output, "  the reviewer CLI file could not be read ({error}); install Codex or fix [engines.codex] command in .oah/config.toml, then run oah doctor").unwrap();
        }
    }
    output.push_str("  [review] codex_version takes the first line of `codex --version`, such as codex-cli 0.163.0\n");
}

fn reviewer_pin(
    probe: &ToolProbe<'_>,
    project: Option<&Project>,
) -> Result<(PathBuf, String), &'static str> {
    const MISSING: &str = "OAH_ENGINE_MISSING";
    const CONFIG: &str = "OAH_CONFIG_INVALID";
    let configured = match project {
        Some(project) => engine_table(
            project.config.as_ref().map_err(|error| error.code())?,
            "codex",
        )
        .map_err(|_| CONFIG)?
        .and_then(|table| table.get("command")),
        None => None,
    };
    let command = match configured {
        Some(value) => value
            .as_array()
            .ok_or(CONFIG)?
            .iter()
            .map(|value| value.as_str().filter(|text| !text.is_empty()).ok_or(CONFIG))
            .collect::<Result<Vec<_>, _>>()?,
        None => vec!["codex"],
    };
    let (name, args) = command.split_first().ok_or(CONFIG)?;
    let mut argv = if name.contains(['/', '\\']) {
        vec![OsString::from(name)]
    } else {
        match probe.resolve(name) {
            Resolution::Found(found) => found.argv,
            Resolution::Missing => return Err(MISSING),
            Resolution::UnsupportedShim { .. } => return Err(UNSUPPORTED_BATCH_SHIM),
        }
    };
    argv.extend(args.iter().map(OsString::from));
    let first = argv.first().ok_or(MISSING)?;
    let filename = Path::new(first)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let program = filename.strip_suffix(".exe").unwrap_or(&filename);
    let interpreter = matches!(program, "python" | "pythonw" | "py" | "node" | "nodejs")
        || program.starts_with("python3");
    let entry = if interpreter {
        argv.get(1).unwrap_or(first)
    } else {
        first
    };
    let path = probe
        .env()
        .cwd()
        .join(entry)
        .canonicalize()
        .map_err(|_| MISSING)?;
    if !path.is_file() {
        return Err(MISSING);
    }
    let (mut file, _) = fsx::open_regular(&path).map_err(|_| "OSError")?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 32 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|_| "OSError")?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    let mut sha256 = String::with_capacity(64);
    for byte in digest.finalize() {
        write!(sha256, "{byte:02x}").unwrap();
    }
    Ok((paths_for_display(path), sha256))
}

fn paths_for_display(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    return crate::paths::simplify_verbatim(path);
    #[cfg(not(windows))]
    path
}
