mod channels;
mod grade;
mod inputs;
mod runner;
mod snapshot;

pub use grade::grade_run;
pub use runner::run_eval;

use crate::{
    fsx,
    intent::python_repr,
    paths::Env,
    review::json::{pretty_bytes, sha256_hex},
};
use channels::{CaseChannels, Grader, OracleFingerprints};
use inputs::{Case, Plan};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs, io,
    path::{Component, Path, PathBuf},
};

#[derive(Debug)]
pub struct Failure {
    code: &'static str,
    message: String,
    pub exit: u8,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            exit: 1,
        }
    }

    fn with_exit(mut self, exit: u8) -> Self {
        self.exit = exit;
        self
    }

    pub fn environment(message: impl Into<String>) -> Self {
        Self::new("OAH_EVAL_IO", message).with_exit(69)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

fn os_error(error: &io::Error) -> String {
    error
        .to_string()
        .split(" (os error ")
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn file_error(path: &Path, error: &io::Error) -> String {
    let code = match error.kind() {
        io::ErrorKind::NotFound => 2,
        io::ErrorKind::PermissionDenied => 13,
        io::ErrorKind::AlreadyExists => 17,
        io::ErrorKind::NotADirectory => 20,
        io::ErrorKind::IsADirectory => 21,
        _ => error.raw_os_error().unwrap_or(5),
    };
    let text = match code {
        2 => "No such file or directory".into(),
        13 => "Permission denied".into(),
        17 => "File exists".into(),
        20 => "Not a directory".into(),
        21 => "Is a directory".into(),
        _ => os_error(error),
    };
    format!(
        "[Errno {code}] {text}: {}",
        python_repr(&path.to_string_lossy())
    )
}

fn absolute(base: &Path, path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in base.join(path).components() {
        if component == Component::ParentDir {
            result.pop();
        } else if component != Component::CurDir {
            result.push(component);
        }
    }
    result
}

fn resolved(path: &Path) -> PathBuf {
    if let Ok(path) = crate::paths::canonical_folder(path) {
        return path;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => resolved(parent).join(name),
        _ => absolute(Path::new(""), path),
    }
}

fn slash(path: &Path) -> String {
    if cfg!(windows) {
        path.to_string_lossy().replace('\\', "/")
    } else {
        path.to_string_lossy().into_owned()
    }
}

fn casefold(value: &str) -> String {
    caseless::default_case_fold_str(value)
}

fn contains(folder: &Path, path: &Path) -> bool {
    if cfg!(windows) {
        let folder = casefold(&slash(folder));
        let path = casefold(&slash(path));
        path == folder
            || path
                .strip_prefix(folder.trim_end_matches('/'))
                .is_some_and(|tail| tail.starts_with('/'))
    } else {
        path.starts_with(folder)
    }
}

pub fn redact(text: &str) -> String {
    let mut needles = std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.to_string_lossy().to_ascii_uppercase();
            (["_KEY", "_TOKEN", "_PASSWORD", "_SECRET"]
                .iter()
                .any(|suffix| key.ends_with(suffix))
                && !value.is_empty())
            .then(|| value.to_string_lossy().into_owned())
        })
        .flat_map(|raw| {
            let text = raw.replace("\r\n", "\n");
            let json = serde_json::to_string(&text).expect("string serialization");
            let repr = python_repr(&text);
            [
                raw,
                text,
                json[1..json.len() - 1].into(),
                repr[1..repr.len() - 1].into(),
            ]
        })
        .collect::<Vec<_>>();
    needles.sort_unstable_by_key(|needle| std::cmp::Reverse(needle.len()));
    needles.dedup();
    needles.iter().fold(text.to_owned(), |text, needle| {
        text.replace(needle, "[REDACTED]")
    })
}

fn exists(out: &Path) -> Failure {
    Failure::new(
        "OAH_EVAL_PREREG_EXISTS",
        format!(
            "{} already exists; a preregistration is never rewritten, so choose a new --out file",
            local_path_display(out)
        ),
    )
}

pub(super) fn local_path_display(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        path.replace('/', "\\")
    } else {
        path.into_owned()
    }
}

#[cfg(all(test, windows))]
mod path_display_tests {
    use super::local_path_display;
    use std::path::Path;

    #[test]
    fn diagnostics_use_pathlib_style_windows_separators() {
        assert_eq!(
            local_path_display(Path::new("out/등록.json")),
            "out\\등록.json"
        );
    }
}

fn output_error(path: &Path, error: impl fmt::Display) -> Failure {
    Failure::environment(format!(
        "OAH_STATE_IO: cannot access {}: {error}. Check permissions and free disk space, then retry.",
        path.display()
    ))
}

fn decode_json(bytes: &[u8]) -> Result<Value, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| crate::error::python_utf8_error(bytes, error))?;
    if text.starts_with('\u{feff}') {
        return Err(
            "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)".into(),
        );
    }
    serde_json::from_str(text).map_err(|error| {
        crate::lease_document::core_decode_reason(text).unwrap_or_else(|| error.to_string())
    })
}

fn scratch(env: &Env, prefix: &str) -> Result<fsx::scratch::ScratchDirectory, Failure> {
    fsx::scratch::create_eval(env, prefix).map_err(|error| {
        let hint = if cfg!(windows) {
            "make sure only your account, SYSTEM and Administrators can change that folder and the folders above it and that only your account can use the scratch folder itself, or point LOCALAPPDATA at your own AppData\\Local folder, then retry"
        } else {
            "make that folder and the folders above it belong to your account (or root) with no write access for other accounts, and the scratch folder itself owner-only (chmod 700), then retry"
        };
        Failure::new("OAH_SCRATCH_UNSAFE", format!("cannot use the private scratch folder {}: {}; {hint}",
            error.path().display(), error.detail())).with_exit(69)
    })
}

fn holdout(case: &Case) -> Failure {
    Failure::new(
        "OAH_EVAL_HOLDOUT_USED",
        format!(
            "case {} was used for development, so it cannot be a holdout case; set split = \"dev\" in {}",
            case.id,
            case.folder.join("case.toml").display()
        ),
    )
}

fn duplicate(plan: &Plan, id: &str) -> Failure {
    Failure::new(
        "OAH_EVAL_PLAN_INVALID",
        format!(
            "{}: case id {id} appears twice; list each case once",
            plan.path.display()
        ),
    )
}

pub fn preregister(
    env: &Env,
    plan: &Path,
    oracles: &[PathBuf],
    out: &Path,
) -> Result<(String, PathBuf), Failure> {
    let plan = inputs::load_plan(resolved(&env.cwd().join(plan)))?;
    let destination = env.cwd().join(out);
    if destination.exists() {
        return Err(exists(out));
    }
    let mut oracle_order = Vec::new();
    let mut oracle_index = BTreeMap::new();
    for path in oracles {
        let oracle = inputs::load_oracle(resolved(&env.cwd().join(path)))?;
        if oracle_index
            .insert(oracle.case.clone(), oracle_order.len())
            .is_some()
        {
            return Err(Failure::new(
                "OAH_EVAL_ORACLE_INVALID",
                format!("two oracle files are for case {}; pass one", oracle.case),
            ));
        }
        oracle_order.push(oracle);
    }
    let mut cases = Vec::new();
    let mut folders = BTreeMap::new();
    for (folder, used) in &plan.cases {
        let case = inputs::load_case(folder.clone())?;
        if !oracle_index.contains_key(&case.id) {
            return Err(Failure::new(
                "OAH_EVAL_ORACLE_MISSING",
                format!(
                    "no oracle file for case {}; pass it with --oracle FILE",
                    case.id
                ),
            ));
        }
        folders.insert(case.id.clone(), case.folder.clone());
        cases.push((case, *used));
    }
    for oracle in &oracle_order {
        if !folders.contains_key(&oracle.case) {
            return Err(Failure::new(
                "OAH_EVAL_ORACLE_INVALID",
                format!(
                    "{} is for case {}, which the plan does not list",
                    oracle.path.display(),
                    oracle.case
                ),
            ));
        }
        for folder in folders.values() {
            if contains(folder, &oracle.path) {
                return Err(Failure::new(
                    "OAH_EVAL_ORACLE_IN_CASE",
                    format!(
                        "{} is inside the case folder {}, where agents would see it; move it outside the case folder",
                        oracle.path.display(),
                        folder.display()
                    ),
                ));
            }
        }
    }
    let grader = Grader::new(oracles, &oracle_order, env.cwd());
    for folder in folders.values() {
        grader.separate(folder)?;
    }
    let scratch = scratch(env, "oah-eval-prereg-")?;
    let scratch_path = resolved(scratch.environment_path());
    let folder = plan.path.parent().expect("plan has an absolute path");
    let python = plan
        .variants
        .iter()
        .flat_map(|variant| &variant.command)
        .any(|argument| argument.contains("{python}"))
        .then(|| channels::python(env))
        .flatten();
    let mut case_digests = Vec::with_capacity(cases.len());
    let mut channel_files = vec![BTreeMap::new(); plan.variants.len()];
    for (index, (case, _)) in cases.iter().enumerate() {
        case_digests.push(inputs::case_digest(&case.folder)?);
        let source = scratch_path.join(format!("source-{index}"));
        fs::create_dir(&source).map_err(|_| channels::refusal("unreadable", true))?;
        let snapshot = snapshot::load(case, env, &source)?;
        let case_channels = CaseChannels::load(case, snapshot)?;
        for (variant, files) in plan.variants.iter().zip(&mut channel_files) {
            let root = scratch_path.join(format!("ws-{index}-{}", variant.name));
            let checked = channels::check(
                env,
                &grader,
                &root,
                &case_channels,
                variant,
                folder,
                python.as_deref(),
            )?;
            files.insert(case.id.clone(), checked);
        }
    }
    let mut seen = BTreeSet::new();
    let mut frozen_cases = Vec::new();
    for ((case, used), digest) in cases.iter().zip(case_digests) {
        if !seen.insert(&case.id) {
            return Err(duplicate(&plan, &case.id));
        }
        if *used && case.split == "holdout" {
            return Err(holdout(case));
        }
        if inputs::case_digest(&case.folder)? != digest {
            return Err(Failure::new(
                "OAH_EVAL_CASE_INVALID",
                format!(
                    "case {} changed while being checked; retry with a stable case folder",
                    case.id
                ),
            ));
        }
        let oracle = &oracle_order[oracle_index[&case.id]];
        let fingerprints = OracleFingerprints::from_bytes(&oracle.bytes);
        frozen_cases.push(json!({
            "id": case.id, "split": case.split, "path": case.folder,
            "case_sha256": digest, "snapshot_commit": case.commit,
            "used_for_development": used, "oracle_sha256": oracle.digest(),
            "oracle_match_sha256": fingerprints.hashes, "oracle_block_checks": fingerprints.blocks(),
        }));
    }
    let mut variants = Vec::new();
    for (variant, channel_files) in plan.variants.iter().zip(channel_files) {
        let mut files = BTreeMap::new();
        for argument in variant
            .command
            .iter()
            .filter(|arg| arg.as_str() != "{python}")
        {
            let path = PathBuf::from(channels::substitute(argument, folder, python.as_deref()));
            if path.is_absolute() && path.is_file() {
                let digest =
                    inputs::file_digest(&path).map_err(|_| channels::refusal("reference", true))?;
                files.insert(argument, digest);
            }
        }
        variants.push(json!({
            "name": variant.name, "command": variant.command, "fake": variant.fake, "timeout_seconds": variant.timeout,
            "config_text": variant.config, "files": files, "channel_files": channel_files,
        }));
    }
    let mut data = source_data(&plan, folder, frozen_cases, variants);
    data["oracle_path_checks"] = json!(grader.path_checks());
    data["oracle_normalization"] = json!(channels::NORMALIZATION);
    data["created_at"] = json!(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string());
    let text = pretty_bytes(&data, 2);
    let digest = sha256_hex(text.as_bytes());
    let parent = destination
        .parent()
        .ok_or_else(|| output_error(out, "output has no parent directory"))?;
    fs::create_dir_all(parent).map_err(|error| {
        let display = out
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(parent);
        output_error(out, file_error(display, &error))
    })?;
    fsx::publish_new(&destination, text.as_bytes()).map_err(|error| {
        if error.kind() == fsx::FsxErrorKind::Exists {
            exists(out)
        } else {
            output_error(out, error)
        }
    })?;
    let filename = destination
        .file_name()
        .expect("published path has a filename")
        .to_string_lossy();
    let sidecar = destination.with_file_name(format!("{filename}.sha256"));
    fsx::write_atomic(&sidecar, format!("{digest}  {filename}\n").as_bytes())
        .map_err(|error| output_error(&out.with_file_name(format!("{filename}.sha256")), error))?;
    Ok((digest, resolved(&destination)))
}

fn source_data(plan: &Plan, folder: &Path, cases: Vec<Value>, variants: Vec<Value>) -> Value {
    json!({
        "format": "oah-eval-prereg/1",
        "plan": plan.path,
        "plan_dir": folder,
        "cases": cases,
        "variants": variants,
        "metrics": [
            "matched", "missed", "unmatched", "human_verdicts", "tests_fixed", "exit_code",
            "timed_out", "wall_seconds", "rounds", "corrections", "usage",
        ],
        "grader": {
            "defect": "a finding matches an expected defect when it names one of the defect's files (when files are listed) and contains every keyword, ignoring case",
            "test": "a test command must fail on the starting snapshot; passing on the variant's workspace is fixed",
            "unmatched_findings": "human-judgement",
            "false_positives": "only from a human verdict file",
        },
    })
}
