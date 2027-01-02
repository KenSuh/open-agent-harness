use super::{
    Engine, StoredModels,
    catalog::{Entry, Model, read_bounded},
    families::claude_aliases,
    settings::EngineSettings,
};
use crate::{
    dto::rfc3339_utc,
    lease_document::lease_expired,
    paths::{Env, user_home},
    proc::{
        self,
        resolve::{self, Resolution, Rule},
    },
};
use regex::Regex;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

static VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d+\.\d+\.\d+[0-9A-Za-z.+-]*").expect("CLI version"));
static LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-z][a-z0-9-]{0,31}\z").expect("effort label"));
static ALIAS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"'([A-Za-z0-9][A-Za-z0-9._-]*)'").expect("Claude alias"));

pub(super) struct CurrentCatalog {
    pub entry: Entry,
    pub fresh: bool,
    pub refreshed: Option<String>,
    pub previous: Option<Entry>,
    pub version: Option<String>,
    pub warnings: Vec<String>,
}

impl StoredModels {
    pub(super) fn current(
        &self,
        engine: Engine,
        config: &EngineSettings,
        env: &Env,
        ttl_hours: f64,
        refresh: bool,
    ) -> Result<CurrentCatalog, String> {
        let base = command(engine, config, env)?;
        let entries = self.entries.as_ref().map_err(Clone::clone)?;
        let stored = entries[engine as usize].as_ref().map_err(|()| format!(
            "OAH_STATE_CORRUPT: {} contains invalid {engine} model entries. oah never resets it; repair or remove the file by hand.",
            self.dir.join("catalog.json").display()
        ))?.as_ref();
        let version_output = match probe(env, &base, "--version") {
            Ok(output) => output,
            Err(proc::ProcError::Spawn(_)) => {
                return Err(format!(
                    "OAH_ENGINE_MISSING: the configured {engine} command could not be started; check [engines.{engine}] command in .oah/config.toml"
                ));
            }
            Err(_) => None,
        };
        let version = version_output.and_then(|text| {
            VERSION
                .find(&text)
                .map(|version| version.as_str().to_owned())
        });
        let mut warnings = Vec::new();
        if version.is_none() {
            warnings.push(format!("OAH_MODELS_VERSION_UNKNOWN: `{engine} --version` gave no version, so the catalog cannot tell whether the CLI changed; run `oah doctor` to check the installation"));
        }
        let now = SystemTime::now();
        let refreshed = match stored {
            _ if refresh => "refresh requested".to_owned(),
            None => "no catalog yet".to_owned(),
            Some(stored) if stored.cli_version != version => format!(
                "CLI version changed {} -> {}",
                shown_optional(&stored.cli_version),
                shown_optional(&version)
            ),
            Some(stored)
                if stored
                    .checked_at
                    .as_deref()
                    .is_some_and(|checked| within_ttl(checked, now, ttl_hours))
                    && !stored
                        .models
                        .iter()
                        .any(|m| m.listed && m.available.is_none() && m.marked_dead.is_none()) =>
            {
                return Ok(CurrentCatalog {
                    entry: stored.clone(),
                    fresh: !stored.models.is_empty(),
                    refreshed: None,
                    previous: None,
                    version,
                    warnings,
                });
            }
            Some(_) => format!("catalog older than {} h", general_number(ttl_hours)),
        };
        let (models, source) = match engine {
            Engine::Codex => (codex_models(env), "models_cache.json in CODEX_HOME"),
            Engine::Claude => current_claude_models(
                env,
                &base,
                config.command.as_ref().is_some_and(|argv| argv.len() == 1),
            ),
        };
        if models.is_empty() {
            let kept = stored.map_or_else(
                || "no earlier catalog exists".into(),
                |entry| {
                    format!(
                        "keeping the catalog checked at {}",
                        entry.checked_at.as_deref().unwrap_or("None")
                    )
                },
            );
            warnings.push(format!("OAH_MODELS_REFRESH_FAILED: {engine} reported no models ({source}); {kept}. Run the {engine} CLI once so it refreshes its model list, then `oah models --refresh`"));
            return Ok(CurrentCatalog {
                entry: stored.cloned().unwrap_or_else(|| Entry {
                    cli_version: version.clone(),
                    source: source.to_owned(),
                    ..Entry::default()
                }),
                fresh: false,
                refreshed: None,
                previous: None,
                version,
                warnings,
            });
        }
        Ok(CurrentCatalog {
            entry: Entry {
                cli_version: version.clone(),
                checked_at: Some(timestamp(now)),
                source: source.to_owned(),
                models,
            },
            fresh: true,
            refreshed: Some(refreshed),
            previous: stored.cloned(),
            version,
            warnings,
        })
    }
}

pub(super) fn shown_optional(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("None")
}

fn general_number(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string().to_lowercase();
    }
    let scientific = format!("{value:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("scientific format");
    let exponent: i32 = exponent.parse().expect("scientific exponent");
    if (-4..6).contains(&exponent) {
        let places = (5 - exponent) as usize;
        let fixed = format!("{value:.places$}");
        if places == 0 {
            fixed
        } else {
            fixed.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
    } else {
        format!(
            "{}e{exponent:+03}",
            mantissa.trim_end_matches('0').trim_end_matches('.')
        )
    }
}

pub(super) fn timestamp(time: SystemTime) -> String {
    let seconds = rfc3339_utc(time);
    let micros = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |age| age.subsec_micros());
    if micros == 0 {
        seconds
    } else {
        format!("{}.{micros:06}Z", seconds.trim_end_matches('Z'))
    }
}

pub(super) fn within_ttl(checked: &str, now: SystemTime, ttl_hours: f64) -> bool {
    let cutoff = Duration::try_from_secs_f64(ttl_hours * 3600.0)
        .ok()
        .and_then(|age| now.checked_sub(age));
    let Some(cutoff) = cutoff.filter(|cutoff| *cutoff >= UNIX_EPOCH) else {
        return lease_expired(checked.as_bytes(), checked.as_bytes()).is_ok();
    };
    let cutoff = timestamp(cutoff);
    lease_expired(checked.as_bytes(), cutoff.as_bytes()) == Ok(false)
}

fn command(engine: Engine, config: &EngineSettings, env: &Env) -> Result<Vec<OsString>, String> {
    let parts = config.command.as_ref().filter(|parts| !parts.is_empty() && !parts.iter().any(String::is_empty))
        .ok_or_else(|| format!(r#"OAH_CONFIG_INVALID: [engines.{engine}] command must be a non-empty list of strings, such as ["{engine}"]"#))?;
    let first = &parts[0];
    let shim = |path: &Path, reason: &str| {
        format!(
            r#"OAH_UNSUPPORTED_BATCH_SHIM: {}: {reason}. Install the tool's native executable, or configure an explicit command such as ["node.exe", "<path to the script>"] in .oah/config.toml."#,
            path.display()
        )
    };
    let mut argv = if first.contains(['/', '\\']) {
        let path = Path::new(first);
        if [".cmd", ".bat"]
            .iter()
            .any(|suffix| first.to_ascii_lowercase().ends_with(suffix))
        {
            return Err(shim(path, "batch files are never launched directly"));
        }
        vec![env.cwd().join(path).into_os_string()]
    } else {
        match resolve::resolve(env, first, Rule::host()) {
            Resolution::Found(found) => found.argv,
            Resolution::Missing => {
                return Err(format!(
                    "OAH_ENGINE_MISSING: {first} was not found on PATH; install it (`oah doctor` prints the install command) or set [engines.{engine}] command in .oah/config.toml"
                ));
            }
            Resolution::UnsupportedShim { path, reason } => return Err(shim(&path, &reason)),
        }
    };
    argv.extend(parts.iter().skip(1).map(OsString::from));
    Ok(argv)
}

fn probe(env: &Env, base: &[OsString], flag: &str) -> Result<Option<String>, proc::ProcError> {
    let (program, args) = base.split_first().expect("resolved engine command");
    let mut args = args.to_vec();
    args.push(flag.into());
    let result = proc::run_args_in(
        env,
        Path::new(program),
        &args,
        Duration::from_secs(30),
        1024 * 1024,
        Some(env.cwd()),
        None,
    )?;
    Ok(result
        .status
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).into_owned()))
}

fn codex_models(env: &Env) -> Vec<Model> {
    let home = env
        .var("CODEX_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| user_home(env).ok().map(|home| home.join(".codex")));
    let Some(home) = home else { return Vec::new() };
    let Ok(Some(bytes)) = read_bounded(
        &env.cwd().join(home).join("models_cache.json"),
        8 * 1024 * 1024,
    ) else {
        return Vec::new();
    };
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let Ok(data) = serde_json::from_slice::<Value>(bytes) else {
        return Vec::new();
    };
    let rows = data.get("models").unwrap_or(&data).as_array();
    let mut seen = BTreeSet::new();
    rows.into_iter()
        .flatten()
        .filter_map(|row| {
            let name = ["slug", "id", "model"]
                .into_iter()
                .find_map(|key| row[key].as_str().filter(|name| !name.is_empty()))?;
            if !seen.insert(name) {
                return None;
            }
            let listed = !matches!(row["visibility"].as_str(), Some("hide" | "hidden"))
                && row["hidden"].as_bool() != Some(true);
            let efforts = labels(
                row["supported_reasoning_levels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|value| value.as_str().or_else(|| value["effort"].as_str())),
            );
            let context_window = row["context_window"]
                .as_u64()
                .or_else(|| row["max_context_tokens"].as_u64())
                .and_then(|v| usize::try_from(v).ok());
            let max_output_tokens = row["max_output_tokens"]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok());
            let opt_bool = |key: &str| -> Result<Option<bool>, ()> {
                match row.get(key) {
                    None | Some(Value::Null) => Ok(None),
                    Some(Value::Bool(flag)) => Ok(Some(*flag)),
                    Some(_) => Err(()),
                }
            };
            let supports_tools = opt_bool("supports_tools").ok()?;
            let supports_structured_output = opt_bool("supports_structured_output").ok()?;
            let shared_context_window = opt_bool("shared_context_window").ok()?;
            // L1R-C7: Reject malformed non-boolean evidence (e.g. "available":"unknown"),
            // and attribute liveness to live Codex cache listing when explicit keys are absent.
            let available = opt_bool("available").ok()?.or(listed.then_some(true));
            let marked_dead = opt_bool("marked_dead").ok()?.or(listed.then_some(false));
            let supports_vision = match row.get("supports_vision") {
                Some(Value::Bool(flag)) => Some(*flag),
                Some(Value::Null) | None => row["input_modalities"]
                    .as_array()
                    .map(|mods| mods.iter().any(|m| m.as_str() == Some("image"))),
                Some(_) => return None,
            };
            Some(Model {
                name: name.into(),
                default: row["is_default"].as_bool() == Some(true)
                    || row["default"].as_bool() == Some(true),
                listed,
                efforts,
                supports_tools,
                supports_vision,
                supports_structured_output,
                context_window,
                max_output_tokens,
                shared_context_window,
                available,
                marked_dead,
                ..Model::default()
            })
        })
        .collect()
}

fn labels<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    values
        .filter(|value| LABEL.is_match(value) && seen.insert(*value))
        .map(str::to_owned)
        .collect()
}

fn claude_models(text: &str) -> Vec<Model> {
    let block = |option: &str| {
        text.split(['\n', '\r'])
            .map(str::trim)
            .skip_while(|line| {
                *line != option
                    && !line
                        .strip_prefix(option)
                        .is_some_and(|rest| rest.starts_with(' '))
            })
            .enumerate()
            .take_while(|(index, line)| *index == 0 || !line.starts_with('-'))
            .map(|(_, line)| line)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let efforts = block("--effort");
    let efforts = efforts
        .split_once('(')
        .and_then(|(_, tail)| tail.split_once(')'))
        .map_or_else(Vec::new, |(list, _)| labels(list.split(',').map(str::trim)));
    let mut seen = BTreeSet::new();
    ALIAS
        .captures_iter(&block("--model"))
        .filter_map(|row| {
            let name = row.get(1)?.as_str();
            seen.insert(name.to_owned())
                .then(|| Model::live_listed(name.to_owned(), efforts.clone(), false))
        })
        .collect()
}

fn current_claude_models(env: &Env, base: &[OsString], bare: bool) -> (Vec<Model>, &'static str) {
    let mut models = probe(env, base, "--help")
        .ok()
        .flatten()
        .map_or_else(Vec::new, |text| claude_models(&text));
    let confirmed = if bare && !models.is_empty() {
        confirm_aliases(
            env,
            base,
            claude_aliases().filter(|name| !models.iter().any(|row| row.name == *name)),
        )
    } else {
        Vec::new()
    };
    let source = if confirmed.is_empty() {
        "claude --help"
    } else {
        "claude --help + alias check"
    };
    if let Some(efforts) = models.first().map(|row| row.efforts.clone()) {
        models.extend(
            confirmed
                .into_iter()
                .map(|name| Model::live_listed(name.to_owned(), efforts.clone(), false)),
        );
    }
    (models, source)
}

fn confirm_aliases(
    env: &Env,
    base: &[OsString],
    aliases: impl Iterator<Item = &'static str>,
) -> Vec<&'static str> {
    const UNKNOWN: &[u8] = b"[claude-code:unrecognized_model]";
    let mut aliases = aliases.peekable();
    if aliases.peek().is_none() {
        return Vec::new();
    }
    let run = |alias: &str| -> Option<proc::Output> {
        let scratch = tempfile::Builder::new()
            .prefix("oah-alias-")
            .tempdir()
            .ok()?;
        let mut child = Env::new(scratch.path()).ok()?;
        for name in ["PATH", "PATHEXT", "SYSTEMROOT", "WINDIR"] {
            if let Some(value) = env.var(name) {
                child.set(name, value);
            }
        }
        for name in [
            "HOME",
            "USERPROFILE",
            "CLAUDE_CONFIG_DIR",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_DATA_HOME",
            "TMPDIR",
            "TEMP",
            "TMP",
        ] {
            child.set(name, scratch.path().as_os_str());
        }
        let (program, args) = base.split_first()?;
        let mut args = args.to_vec();
        args.extend(
            [
                "--bare",
                "-p",
                "x",
                "--model",
                alias,
                "--no-session-persistence",
                "--tools",
                "",
            ]
            .map(OsString::from),
        );
        proc::run_args_in(
            &child,
            Path::new(program),
            &args,
            Duration::from_secs(10),
            1024 * 1024,
            Some(scratch.path()),
            None,
        )
        .ok()
    };
    let contains =
        |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).any(|part| part == needle);
    let mut random = [0_u8; 4];
    if getrandom::fill(&mut random).is_err() {
        return Vec::new();
    }
    let control = format!("oah-control-{:08x}", u32::from_be_bytes(random));
    if !run(&control).is_some_and(|out| contains(&out.stderr, UNKNOWN)) {
        return Vec::new();
    }
    aliases
        .filter(|alias| {
            run(alias).is_some_and(|out| {
                !out.status.success()
                    && !contains(&out.stderr, UNKNOWN)
                    && contains(&[out.stdout, out.stderr].concat(), b"Not logged in")
            })
        })
        .collect()
}

#[cfg(test)]
pub(super) fn codex_models_for_test(env: &Env) -> Vec<Model> {
    codex_models(env)
}

#[cfg(test)]
pub(super) fn claude_models_for_test(text: &str) -> Vec<Model> {
    claude_models(text)
}

/// Read-only live model discovery for non-legacy agent families (`antigravity`, `gemini`,
/// `copilot`, `opencode`, `cursor`, `grok`) through the [`crate::agents::Probe`] seam.
///
/// Only called when `catalog.json` has no listed models for the signed-in agent.
/// Never invents unsupported effort levels: Antigravity models with explicit effort suffixes
/// (`-low`, `-medium`, `-high`, `-xhigh`) advertise only that literal effort; other CLIs
/// parse advertised effort labels directly from their `--help` output when present.
pub(super) fn live_agent_entry(
    family: crate::router::filter::AgentFamily,
    probe: &dyn crate::agents::Probe,
    configured_command: Option<&[String]>,
) -> Option<Entry> {
    use crate::agents::{Resolution, antigravity, copilot, grok, resolve_agent_command};
    use crate::router::filter::AgentFamily;

    let run_probe = |resolution: Resolution, args: &[&str]| -> Option<String> {
        let Resolution::Found(program) = resolution else {
            return None;
        };
        let out = probe.run(&program, args, Duration::from_secs(15)).ok()?;
        (out.exit == Some(0)).then_some(out.stdout)
    };

    let resolve_cmd = |default_name: &str| -> Resolution {
        if let Some(cmd) = configured_command.filter(|c| !c.is_empty()) {
            let mut res = resolve_agent_command(probe, &cmd[0]);
            if let Resolution::Found(ref mut prog) = res {
                prog.argv.extend(cmd.iter().skip(1).map(OsString::from));
            }
            return res;
        }
        resolve_agent_command(probe, default_name)
    };

    let (source, models) = match family {
        AgentFamily::Antigravity => {
            let resolution = if configured_command.is_some_and(|c| !c.is_empty()) {
                resolve_cmd("agy")
            } else {
                antigravity::resolve(probe)
            };
            let output = run_probe(resolution.clone(), &["models"])?;
            let help_efforts = run_probe(resolution, &["--help"])
                .map(|text| parse_effort_flag_choices(&text, "--effort"))
                .unwrap_or_default();
            let mut seen = BTreeSet::new();
            let models: Vec<Model> = output
                .lines()
                .filter_map(|line| {
                    let (id, name) = line.split_once('\t')?;
                    let id = id.trim();
                    if id.is_empty() || name.trim().is_empty() || !seen.insert(id.to_owned()) {
                        return None;
                    }
                    let efforts = effort_suffix_for_model(id)
                        .map(|effort| vec![effort.to_owned()])
                        .unwrap_or_else(|| help_efforts.clone());
                    Some(Model::live_listed(id.to_owned(), efforts, false))
                })
                .collect();
            ("agy models", models)
        }
        AgentFamily::Gemini => {
            let resolution = resolve_cmd("gemini");
            let help = run_probe(resolution.clone(), &["--help"])?;
            if !help.lines().any(|line| line.contains("gemini models ")) {
                return None;
            }
            let raw = run_probe(resolution, &["models", "list", "--output-format", "json"])?;
            let items: Vec<Value> = serde_json::from_str(&raw).ok()?;
            let help_efforts = parse_effort_flag_choices(&help, "--effort");
            let mut seen = BTreeSet::new();
            let models: Vec<Model> = items
                .into_iter()
                .filter_map(|item| {
                    let id = item["modelId"].as_str()?.trim();
                    if id.is_empty() || !seen.insert(id.to_owned()) {
                        return None;
                    }
                    Some(Model::live_listed(
                        id.to_owned(),
                        help_efforts.clone(),
                        id == "auto",
                    ))
                })
                .collect();
            ("gemini models list", models)
        }
        AgentFamily::OpenCode => {
            let resolution = resolve_cmd("opencode");
            let output = run_probe(
                resolution.clone(),
                &["models", "--standalone", "--log-level", "error"],
            )?;
            let help_efforts = run_probe(resolution, &["run", "--help"])
                .map(|text| parse_effort_flag_choices(&text, "--variant"))
                .unwrap_or_default();
            let mut seen = BTreeSet::new();
            let models: Vec<Model> = output
                .lines()
                .filter_map(|line| {
                    let id = line.trim();
                    let (provider, model) = id.split_once('/')?;
                    if provider.is_empty() || model.is_empty() || !seen.insert(id.to_owned()) {
                        return None;
                    }
                    Some(Model::live_listed(
                        id.to_owned(),
                        help_efforts.clone(),
                        false,
                    ))
                })
                .collect();
            ("opencode models", models)
        }
        AgentFamily::Copilot => {
            let list = copilot::models(probe).ok()?;
            let mut seen = BTreeSet::new();
            let models: Vec<Model> = list
                .into_iter()
                .filter(|id| !id.is_empty() && seen.insert(id.clone()))
                .map(|id| Model::live_listed(id, Vec::new(), false))
                .collect();
            ("copilot models", models)
        }
        AgentFamily::Cursor => {
            let resolution = resolve_cmd("cursor-agent");
            let help = run_probe(resolution.clone(), &["--help"])?;
            if !help.contains("Cursor Agent")
                || !help
                    .lines()
                    .any(|line| line.trim_start().starts_with("models "))
            {
                return None;
            }
            let output = run_probe(resolution, &["models"])?;
            let mut seen = BTreeSet::new();
            let models: Vec<Model> = output
                .lines()
                .filter_map(|line| {
                    let (id, _) = line.trim().split_once(" - ")?;
                    (!id.is_empty() && seen.insert(id.to_owned()))
                        .then(|| Model::live_listed(id.to_owned(), Vec::new(), false))
                })
                .collect();
            ("cursor-agent models", models)
        }
        AgentFamily::Grok => {
            let resolution = if configured_command.is_some_and(|c| !c.is_empty()) {
                resolve_cmd("grok")
            } else {
                grok::resolve(probe)
            };
            let output = run_probe(resolution.clone(), &["models"])?;
            let help_efforts = run_probe(resolution, &["--help"])
                .map(|text| {
                    let from_reasoning = parse_effort_flag_choices(&text, "--reasoning-effort");
                    if !from_reasoning.is_empty() {
                        from_reasoning
                    } else {
                        parse_effort_flag_choices(&text, "--effort")
                    }
                })
                .unwrap_or_default();
            let models = parse_grok_live_models(&output, &help_efforts);
            ("grok models", models)
        }
        AgentFamily::Claude | AgentFamily::Codex => return None,
    };

    if models.is_empty() {
        return None;
    }
    Some(Entry {
        cli_version: None,
        checked_at: Some(timestamp(SystemTime::now())),
        source: source.to_owned(),
        models,
    })
}

fn parse_grok_live_models(output: &str, help_efforts: &[String]) -> Vec<Model> {
    crate::agents::grok::parse_available_models(output)
        .into_iter()
        .map(|(id, recommended)| grok_model_with_documented_specs(&id, recommended, help_efforts))
        .collect()
}

/// Attaches verified xAI documented capabilities and literal supported reasoning effort levels
/// for known official Grok models (`docs.x.ai`, checked 2027-01-02). Unknown future model IDs
/// fall back conservatively to `help_efforts` with `None` capabilities (fail-closed).
fn grok_model_with_documented_specs(id: &str, recommended: bool, help_efforts: &[String]) -> Model {
    let mut model = Model::live_listed(id.to_owned(), help_efforts.to_vec(), recommended);
    match id {
        "grok-5-beta" | "grok-5" => {
            model.efforts = vec!["low".into(), "medium".into(), "high".into(), "max".into()];
            model.supports_tools = Some(true);
            model.supports_vision = Some(true);
            model.supports_structured_output = Some(true);
            model.context_window = Some(576_000);
            model.max_output_tokens = Some(128_000);
            model.shared_context_window = Some(true);
            model.input_cost_per_mtok = Some(2.0);
            model.output_cost_per_mtok = Some(6.0);
        }
        "grok-4.7" | "grok-4.6" => {
            model.efforts = vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()];
            model.supports_tools = Some(true);
            model.supports_vision = Some(true);
            model.supports_structured_output = Some(true);
            model.context_window = Some(500_000);
            model.max_output_tokens = Some(128_000);
            model.shared_context_window = Some(true);
        }
        "grok-4.5" => {
            model.efforts = vec!["low".into(), "medium".into(), "high".into()];
            model.supports_tools = Some(true);
            model.supports_vision = Some(true);
            model.supports_structured_output = Some(true);
            model.context_window = Some(500_000);
            model.max_output_tokens = Some(128_000);
            model.shared_context_window = Some(true);
        }
        _ => {}
    }
    model
}

fn effort_suffix_for_model(id: &str) -> Option<&'static str> {
    if id.ends_with("-xhigh") {
        Some("xhigh")
    } else if id.ends_with("-high") {
        Some("high")
    } else if id.ends_with("-medium") {
        Some("medium")
    } else if id.ends_with("-low") {
        Some("low")
    } else if id.ends_with("-minimal") {
        Some("minimal")
    } else if id.ends_with("-none") {
        Some("none")
    } else {
        None
    }
}

fn parse_effort_flag_choices(help_text: &str, flag: &str) -> Vec<String> {
    let block = help_text
        .split(['\n', '\r'])
        .map(str::trim)
        .skip_while(|line| {
            *line != flag
                && !line
                    .strip_prefix(flag)
                    .is_some_and(|rest| rest.starts_with(' ') || rest.starts_with('='))
        })
        .enumerate()
        .take_while(|(index, line)| *index == 0 || !line.starts_with('-'))
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join(" ");
    let Some((_, tail)) = block.split_once('(') else {
        return Vec::new();
    };
    let Some((list, _)) = tail.split_once(')') else {
        return Vec::new();
    };
    labels(list.split([',', '|']).map(str::trim))
}

#[cfg(test)]
mod live_agent_tests {
    use super::*;

    #[test]
    fn effort_suffix_extracts_exact_literal_levels_only() {
        assert_eq!(effort_suffix_for_model("gemini-4-neon-low"), Some("low"));
        assert_eq!(
            effort_suffix_for_model("gemini-4-carbon-medium"),
            Some("medium")
        );
        assert_eq!(
            effort_suffix_for_model("claude-opus-5-5-high"),
            Some("high")
        );
        assert_eq!(
            effort_suffix_for_model("gemini-4-neon-xhigh"),
            Some("xhigh")
        );
        assert_eq!(effort_suffix_for_model("gemini-pro-orchestrator"), None);
    }

    #[test]
    fn parse_effort_flag_choices_handles_pipe_and_comma_lists() {
        let agy_help =
            "  --effort   Reasoning effort (none|low|medium|high|xhigh|max)\n  --model  Model\n";
        assert_eq!(
            parse_effort_flag_choices(agy_help, "--effort"),
            vec!["none", "low", "medium", "high", "xhigh", "max"]
        );
        let claude_help = "  --effort <level>  Effort level\n                    (low, medium, high, xhigh, max)\n  --model <m>\n";
        assert_eq!(
            parse_effort_flag_choices(claude_help, "--effort"),
            vec!["low", "medium", "high", "xhigh", "max"]
        );
    }

    #[test]
    fn grok_live_models_populates_documented_grok_5_and_4x_specs_fail_closed() {
        let output = "\x1b[1mDefault model:\x1b[0m grok-5-beta\n\n\x1b[32mAvailable models:\x1b[0m\n  * \x1b[36mgrok-5-beta\x1b[0m (default)\n  - grok-4.6\n  - grok-4.5\n  • grok-99-unknown\n  - Run grok login\n";
        let models = parse_grok_live_models(output, &[]);
        assert_eq!(models.len(), 4);

        let g5 = models.iter().find(|m| m.name == "grok-5-beta").unwrap();
        assert!(g5.default);
        assert_eq!(g5.efforts, vec!["low", "medium", "high", "max"]);
        assert_eq!(g5.context_window, Some(576_000));
        assert_eq!(g5.max_output_tokens, Some(128_000));
        assert_eq!(g5.supports_tools, Some(true));
        assert_eq!(g5.supports_vision, Some(true));
        assert_eq!(g5.supports_structured_output, Some(true));
        assert_eq!(g5.input_cost_per_mtok, Some(2.0));
        assert_eq!(g5.output_cost_per_mtok, Some(6.0));

        let g46 = models.iter().find(|m| m.name == "grok-4.6").unwrap();
        assert_eq!(g46.efforts, vec!["low", "medium", "high", "xhigh"]);
        assert_eq!(g46.context_window, Some(500_000));

        let g45 = models.iter().find(|m| m.name == "grok-4.5").unwrap();
        assert_eq!(g45.efforts, vec!["low", "medium", "high"]);

        let unknown = models.iter().find(|m| m.name == "grok-99-unknown").unwrap();
        assert!(unknown.efforts.is_empty());
        assert_eq!(unknown.context_window, None);
        assert_eq!(unknown.supports_tools, None);
    }
}
