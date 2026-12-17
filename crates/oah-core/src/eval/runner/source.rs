use super::super::{
    Failure, channels, decode_json, duplicate, file_error, holdout,
    inputs::{self, Case, Variant},
    resolved, snapshot, source_data,
};
use crate::{
    fsx::{Fingerprint, RegularOpenError, open_regular},
    paths::Env,
    review::json::{sha256_hex, spaced},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

const PLAN: &str = "OAH_EVAL_PLAN_INVALID";
const MISMATCH: &str = "OAH_EVAL_PREREG_MISMATCH";
const HASH: &str = "OAH_EVAL_PREREG_HASH";
const FORMAT: &str = "oah-eval-prereg/1";
pub(super) type Digests = BTreeMap<String, String>;

pub(super) struct Source {
    pub plan_dir: PathBuf,
    pub digest: String,
    pub pinned: Option<String>,
    pub cases: Vec<RunCase>,
    pub variants: Vec<RunVariant>,
    pub grader: channels::Grader,
}

pub(super) struct RunCase {
    pub case: Case,
    pub digest: String,
    pub record: Value,
}

#[derive(Deserialize)]
struct FrozenCase {
    id: String,
    split: String,
    path: PathBuf,
    case_sha256: String,
    snapshot_commit: String,
    used_for_development: bool,
    oracle_sha256: String,
    oracle_match_sha256: Vec<String>,
    oracle_block_checks: Vec<Value>,
}

#[derive(Deserialize)]
struct FrozenVariant {
    name: String,
    command: Vec<String>,
    fake: bool,
    timeout_seconds: Option<f64>,
    config_text: Option<String>,
    files: Digests,
    channel_files: BTreeMap<String, Digests>,
}

pub(super) struct RunVariant {
    pub variant: Variant,
    pub files: Digests,
    pub channel_files: BTreeMap<String, Digests>,
}

fn record(case: &Case, digest: &str, used: bool, oracle: Option<&str>) -> Value {
    json!({
        "id": case.id, "split": case.split, "path": case.folder,
        "case_sha256": digest, "oracle_sha256": oracle, "used_for_development": used,
    })
}

fn sidecar(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}.sha256", filename(path)))
}

fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn missing_checks(what: &str) -> Failure {
    Failure::new(
        "OAH_EVAL_CHANNEL_UNCHECKED",
        format!("this preregistration {what}; preregister again before running"),
    )
}

fn valid_digest(digest: &str) -> bool {
    Fingerprint::from_hex(digest).is_some()
}

impl Source {
    pub(super) fn load(env: &Env, path: &Path, expected: Option<&str>) -> Result<Self, Failure> {
        let expected = expected.filter(|value| !value.is_empty());
        let is_plan = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));
        let path = resolved(&env.cwd().join(path));
        if is_plan {
            if expected.is_some() {
                return Err(Failure::new(
                    PLAN,
                    "--expect-sha256 applies to a preregistration .json, not to a plan .toml",
                ));
            }
            return Self::plan(env, path);
        }
        Self::frozen(&path, expected)
    }

    fn plan(env: &Env, path: PathBuf) -> Result<Self, Failure> {
        let plan = inputs::load_plan(path)?;
        let plan_dir = plan.path.parent().expect("absolute plan path").to_owned();
        let mut seen = BTreeSet::new();
        let mut cases = Vec::new();
        let mut case_data = Vec::new();
        for (folder, used) in &plan.cases {
            let case = inputs::load_case(folder.clone())?;
            if !seen.insert(case.id.clone()) {
                return Err(duplicate(&plan, &case.id));
            }
            if *used && case.split == "holdout" {
                return Err(holdout(&case));
            }
            let digest = inputs::case_digest(&case.folder)?;
            let mut entry = record(&case, &digest, *used, None);
            entry
                .as_object_mut()
                .expect("record object")
                .remove("oracle_sha256");
            entry["snapshot_commit"] = json!(case.commit);
            case_data.push(entry);
            let record = record(&case, &digest, *used, None);
            cases.push(RunCase {
                case,
                digest,
                record,
            });
        }
        let python = plan
            .variants
            .iter()
            .flat_map(|variant| &variant.command)
            .any(|arg| arg.contains("{python}"))
            .then(|| channels::python(env))
            .flatten();
        let mut variant_data = Vec::new();
        for variant in &plan.variants {
            let mut files = Digests::new();
            for arg in variant
                .command
                .iter()
                .filter(|arg| arg.as_str() != "{python}")
            {
                let path = PathBuf::from(channels::substitute(arg, &plan_dir, python.as_deref()));
                if path.is_absolute() && path.is_file() {
                    let digest = inputs::file_digest(&path)
                        .map_err(|_| channels::refusal("reference", true))?;
                    files.insert(arg.clone(), digest);
                }
            }
            variant_data.push(json!({
                "name": variant.name, "command": variant.command, "fake": variant.fake,
                "timeout_seconds": variant.timeout, "config_text": variant.config, "files": files,
            }));
        }
        let data = source_data(&plan, &plan_dir, case_data, variant_data);
        for entry in &cases {
            if entry.case.split == "holdout" {
                return Err(Failure::new(
                    "OAH_EVAL_PREREG_REQUIRED",
                    format!(
                        "case {} is a holdout case, which runs only from a matching preregistration; run oah eval prereg first and pass its .json to oah eval run",
                        entry.case.id
                    ),
                ));
            }
        }
        Ok(Self {
            plan_dir,
            digest: sha256_hex(spaced(&data).as_bytes()),
            pinned: None,
            cases,
            variants: plan
                .variants
                .into_iter()
                .map(|variant| RunVariant {
                    variant,
                    files: Digests::new(),
                    channel_files: BTreeMap::new(),
                })
                .collect(),
            grader: channels::Grader::default(),
        })
    }

    fn frozen(path: &Path, expected: Option<&str>) -> Result<Self, Failure> {
        let raw = open_regular(path)
            .map_err(|error| match error {
                RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => error,
            })
            .and_then(|(file, _)| snapshot::read_bounded(file))
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    Failure::new(
                        PLAN,
                        format!(
                            "{} does not exist; pass a plan .toml or a preregistration .json",
                            path.display()
                        ),
                    )
                } else {
                    Failure::new(
                        "OAH_EVAL_IO",
                        format!(
                            "{} cannot be read ({}); check its permissions",
                            path.display(),
                            file_error(path, &error),
                        ),
                    )
                    .with_exit(69)
                }
            })?;
        let digest = sha256_hex(&raw);
        let expected = match expected {
            Some(expected) => expected.trim().to_lowercase(),
            None => fs::read_to_string(sidecar(path)).ok()
                .and_then(|text| text.split_whitespace().next().map(str::to_lowercase))
                .ok_or_else(|| Failure::new(HASH, format!(
                    "there is no {} to check {} against; keep the file `oah eval prereg` wrote next to it, or pass --expect-sha256 HASH",
                    filename(&sidecar(path)), filename(path),
                )))?,
        };
        if digest != expected {
            return Err(Failure::new(
                HASH,
                format!(
                    "{} has SHA-256 {digest}, not the preregistered {expected}; it changed after it was frozen. Preregister again with oah eval prereg instead of editing it",
                    filename(path),
                ),
            ));
        }
        let data = decode_json(&raw).map_err(|error| {
            Failure::new(
                PLAN,
                format!("{} is not UTF-8 JSON ({error})", path.display()),
            )
        })?;
        if data["format"] != FORMAT {
            return Err(Failure::new(
                PLAN,
                format!(
                    "{} is not an oah eval preregistration ({FORMAT})",
                    path.display()
                ),
            ));
        }
        let invalid = || {
            Failure::new(
                PLAN,
                format!(
                    "{} has invalid preregistration cases, variants or paths; preregister again",
                    path.display()
                ),
            )
        };
        if !data["oracle_path_checks"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["folder"] == true))
        {
            return Err(missing_checks("has no oracle path checks"));
        }
        let entries = data["cases"]
            .as_array()
            .filter(|items| !items.is_empty())
            .ok_or_else(invalid)?;
        if entries
            .iter()
            .any(|entry| entry.get("oracle_block_checks").is_none())
        {
            return Err(missing_checks("has no oracle block checks"));
        }
        if data["oracle_normalization"] != channels::NORMALIZATION {
            return Err(missing_checks("uses an older oracle normalization"));
        }
        let entries: Vec<FrozenCase> =
            serde_json::from_value(data["cases"].clone()).map_err(|_| invalid())?;
        let mut blocks = Vec::new();
        let mut hashes = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for entry in &entries {
            if !entry.path.is_absolute()
                || !inputs::name(&entry.id)
                || !ids.insert(&entry.id)
                || !valid_digest(&entry.case_sha256)
                || !valid_digest(&entry.oracle_sha256)
                || entry
                    .oracle_match_sha256
                    .iter()
                    .any(|hash| !valid_digest(hash))
            {
                return Err(invalid());
            }
            hashes.insert(entry.oracle_sha256.clone());
            hashes.extend(entry.oracle_match_sha256.iter().cloned());
            blocks.extend(entry.oracle_block_checks.iter().cloned());
        }
        let grader = channels::Grader::from_frozen(&data, hashes, blocks)?;
        for entry in &entries {
            grader.separate(&entry.path)?;
        }
        let mut cases = Vec::new();
        for entry in entries {
            let case = inputs::load_case(entry.path)?;
            if entry.used_for_development && (case.split == "holdout" || entry.split == "holdout") {
                return Err(Failure::new(
                    "OAH_EVAL_HOLDOUT_USED",
                    format!(
                        "the preregistration says case {} was used for development, so it cannot run as holdout; set split = \"dev\" in its case.toml and preregister again",
                        case.id
                    ),
                ));
            }
            let actual = inputs::case_digest(&case.folder)?;
            let changed = [
                ("id", &case.id, &entry.id),
                ("split", &case.split, &entry.split),
                ("snapshot commit", &case.commit, &entry.snapshot_commit),
                ("contents", &actual, &entry.case_sha256),
            ]
            .into_iter()
            .filter_map(|(name, actual, pinned)| (actual != pinned).then_some(name))
            .collect::<Vec<_>>();
            if !changed.is_empty() {
                return Err(Failure::new(
                    MISMATCH,
                    format!(
                        "case {} no longer matches its preregistration ({} changed). Restore it, or preregister again; a case you used to change the implementation must be relabelled split = \"dev\"",
                        entry.id,
                        changed.join(", "),
                    ),
                ));
            }
            let record = record(
                &case,
                &actual,
                entry.used_for_development,
                Some(&entry.oracle_sha256),
            );
            cases.push(RunCase {
                case,
                digest: actual,
                record,
            });
        }
        let plan_dir = data["plan_dir"]
            .as_str()
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(invalid)?;
        let variants: Vec<FrozenVariant> =
            serde_json::from_value(data["variants"].clone()).map_err(|_| invalid())?;
        if variants.is_empty() {
            return Err(invalid());
        }
        let mut names = BTreeSet::new();
        let mut checked = Vec::new();
        for item in variants {
            if !inputs::name(&item.name)
                || !names.insert(item.name.clone())
                || item.command.is_empty()
                || item.command.iter().any(String::is_empty)
                || item
                    .timeout_seconds
                    .is_some_and(|timeout| !timeout.is_finite() || timeout <= 0.0)
                || item
                    .files
                    .values()
                    .chain(item.channel_files.values().flat_map(Digests::values))
                    .any(|hash| !valid_digest(hash))
            {
                return Err(invalid());
            }
            checked.push(RunVariant {
                variant: Variant {
                    name: item.name,
                    command: item.command,
                    fake: item.fake,
                    timeout: item.timeout_seconds,
                    config: item.config_text,
                },
                files: item.files,
                channel_files: item.channel_files,
            });
        }
        Ok(Self {
            plan_dir,
            pinned: Some(digest.clone()),
            digest,
            cases,
            variants: checked,
            grader,
        })
    }
}
