pub(super) mod workspace;

use super::{Failure, contains, file_error, inputs, local_path_display, resolved};
use crate::{
    config::{SourceConfig, SourceTable, SourceValue, Value as ConfigValue},
    fsx::{read_regular_optional, write_atomic},
    intent::python_repr,
    paths::{Env, git_worktree_root},
    review::json::{pretty_bytes, sha256_hex},
};
use inputs::{Defect, Oracle};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Component, Path, PathBuf},
};
use toml_edit::Item;
use workspace::{CaseWorkspace, Status};

const RUN_INVALID: &str = "OAH_EVAL_RUN_INVALID";
const VERDICT_INVALID: &str = "OAH_EVAL_VERDICT_INVALID";
const GRADE: &str = "grade.json";
const VERDICTS: [&str; 4] = ["false-positive", "valid", "duplicate", "out-of-scope"];
const HUMAN: &str = "needs-human-judgement";

#[cfg(all(test, windows))]
mod path_display_tests {
    use super::super::local_path_display;
    use std::path::Path;

    #[test]
    fn missing_result_diagnostic_uses_native_windows_separators() {
        let shown = Path::new("cases/alpha/only/result.json");
        let message = format!(
            "{} is missing; the run folder is incomplete, so run again",
            local_path_display(shown)
        );

        assert_eq!(
            message,
            "cases\\alpha\\only\\result.json is missing; the run folder is incomplete, so run again"
        );
    }
}

pub(super) fn settings(env: &Env) -> Result<(f64, f64), Failure> {
    let root = git_worktree_root(env, env.cwd())
        .map_err(|error| Failure::new(error.code(), error.message()).with_exit(69))?;
    let Some(root) = root else {
        return Ok((1800.0, 300.0));
    };
    let mut defaults = SourceTable::new();
    defaults.insert("timeout_seconds", ConfigValue::Float(1800.0).into());
    defaults.insert("test_timeout_seconds", ConfigValue::Float(300.0).into());
    let merged = SourceConfig::load(&root)
        .and_then(|file| file.section("eval", &defaults))
        .map_err(|error| Failure::new(error.code(), error.message()).with_exit(69))?;
    let timeout = |key, default| {
        let Some(SourceValue::Value(timeout)) = merged.get(key) else {
            return default;
        };
        timeout
            .value()
            .as_float()
            .or_else(|| timeout.value().as_integer().map(|i| i as f64))
            .unwrap_or(default)
    };
    Ok((
        timeout("timeout_seconds", 1800.0),
        timeout("test_timeout_seconds", 300.0),
    ))
}

fn storage_error(path: &Path, error: &io::Error) -> String {
    format!(
        "OAH_STATE_IO: cannot access {}: {}. Check permissions and free disk space, then retry.",
        local_path_display(path),
        file_error(path, error)
    )
}

fn read(path: &Path, shown: &Path, missing: impl FnOnce() -> String) -> Result<Value, Failure> {
    let bytes = read_regular_optional(path).map_err(|error| {
        let detail = error
            .io_error()
            .map_or_else(|| error.to_string(), |error| storage_error(shown, error));
        Failure::new(RUN_INVALID, detail)
    })?;
    let data = bytes.as_ref().map(|(bytes, _)| serde_json::from_slice::<Value>(bytes)).transpose().map_err(|error| {
        Failure::new(RUN_INVALID, format!(
            "OAH_STATE_CORRUPT: {} is not valid UTF-8 JSON ({error}). oah never resets it; repair or remove the file by hand.",
            local_path_display(shown)
        ))
    })?;
    data.filter(Value::is_object)
        .ok_or_else(|| Failure::new(RUN_INVALID, missing()))
}

fn field<'a>(item: &'a Value, key: &str) -> Result<&'a str, Failure> {
    item.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| field_error(key))
}

fn array<'a>(item: &'a Value, key: &str) -> Result<&'a [Value], Failure> {
    item.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| field_error(key))
}

fn field_error(key: &str) -> Failure {
    Failure::new(RUN_INVALID, format!("invalid or missing {key}"))
}

fn result_path(dir: &Path, relative: &str) -> Result<PathBuf, Failure> {
    let unsafe_path = || {
        Failure::new(
            RUN_INVALID,
            "a result path must name a regular file inside the run folder without linked ancestors",
        )
    };
    let relative = Path::new(relative);
    if relative.file_name().is_none()
        || !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return Err(unsafe_path());
    }
    #[cfg(windows)]
    crate::review::identity::portable_paths(&[super::slash(relative)])
        .map_err(|_| unsafe_path())?;
    let mut path = dir.to_path_buf();
    for component in relative.components() {
        path.push(component);
        match path.symlink_metadata() {
            Ok(meta) if inputs::linked(&meta) || (!meta.is_file() && !meta.is_dir()) => {
                return Err(unsafe_path());
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(Failure::new(RUN_INVALID, storage_error(&path, &error))),
        }
    }
    Ok(dir.join(relative))
}

type VerdictKey = (String, String, String);
type Verdicts = BTreeMap<VerdictKey, Verdict>;

struct Verdict {
    position: usize,
    value: String,
    note: String,
}

fn load_verdicts(path: &Path, shown: &Path) -> Result<(Verdicts, String), Failure> {
    let (data, bytes) =
        inputs::document(path, VERDICT_INVALID, "human verdict file").map_err(|error| {
            Failure::new(
                VERDICT_INVALID,
                error
                    .message
                    .replace(&local_path_display(path), &local_path_display(shown)),
            )
        })?;
    let fail = |message| {
        Failure::new(
            VERDICT_INVALID,
            format!("{}: {message}", local_path_display(shown)),
        )
    };
    let missing = || fail("each [[verdict]] needs case, variant and finding".to_owned());
    let mut result = BTreeMap::new();
    if let Some(items) = data.get("verdict") {
        for (position, item) in inputs::tables(Some(items))
            .ok_or_else(missing)?
            .into_iter()
            .enumerate()
        {
            let key = |name| {
                item.get(name)
                    .and_then(Item::as_str)
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(missing)
            };
            let key = (key("case")?, key("variant")?, key("finding")?);
            let verdict = item.get("verdict");
            let value = verdict
                .and_then(Item::as_str)
                .filter(|value| VERDICTS.contains(value))
                .ok_or_else(|| {
                    let text = verdict
                        .and_then(Item::as_str)
                        .map_or_else(|| toml_string(verdict), python_repr);
                    fail(format!(
                        "verdict {text} for {} is not one of {}",
                        key.2,
                        VERDICTS.join(", ")
                    ))
                })?;
            if result.contains_key(&key) {
                return Err(fail(format!(
                    "{} of {} has two verdicts; keep one",
                    key.2, key.1
                )));
            }
            result.insert(
                key,
                Verdict {
                    position,
                    value: value.to_owned(),
                    note: item
                        .get("note")
                        .map_or(String::new(), |note| toml_string(Some(note))),
                },
            );
        }
    }
    Ok((result, sha256_hex(&bytes)))
}

fn toml_string(item: Option<&Item>) -> String {
    match item {
        None => "None".into(),
        Some(item) if item.as_str().is_some() => item.as_str().unwrap_or_default().to_owned(),
        Some(item) if item.as_bool().is_some() => if item.as_bool() == Some(true) {
            "True"
        } else {
            "False"
        }
        .into(),
        Some(item) if item.as_integer().is_some() => {
            item.as_integer().unwrap_or_default().to_string()
        }
        Some(item) => item.to_string().trim().to_owned(),
    }
}

pub(super) fn python_string(value: &Value, nested: bool) -> String {
    match value {
        Value::String(s) if nested => python_repr(s),
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|item| python_string(item, true))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(items) => format!(
            "{{{}}}",
            items
                .iter()
                .map(|(key, value)| format!("{}: {}", python_repr(key), python_string(value, true)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Number(_) => crate::review::json::canonical(value),
    }
}

struct Finding<'a> {
    id: String,
    files: Vec<&'a str>,
    text: String,
}

fn finding(raw: &Value, position: usize) -> Result<Finding<'_>, Failure> {
    if !raw.is_object() {
        return Err(field_error("finding"));
    }
    let fallback = || format!("F{position}");
    let id = &raw["id"];
    let nonempty = |v: &Value| match v {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
        Value::Bool(true) => true,
    };
    if let (Some(files), Some(text)) = (raw["files"].as_array(), raw.get("text")) {
        return Ok(Finding {
            id: if nonempty(id) {
                python_string(id, false)
            } else {
                fallback()
            },
            files: files
                .iter()
                .map(|file| file.as_str().ok_or_else(|| field_error("finding file")))
                .collect::<Result<_, _>>()?,
            text: python_string(text, false),
        });
    }
    let files = raw["file"]
        .as_str()
        .into_iter()
        .chain(
            raw["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        )
        .filter(|file| !file.is_empty())
        .collect();
    let text = ["title", "summary", "detail", "evidence", "text"]
        .into_iter()
        .filter_map(|key| raw[key].as_str())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let id = if id.is_i64()
        || id.is_u64()
        || id.is_boolean()
        || id.as_str().is_some_and(|text| !text.is_empty())
    {
        python_string(id, false)
    } else {
        fallback()
    };
    Ok(Finding { id, files, text })
}

fn match_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.trim_start_matches("./").to_owned()
}

fn hits(defect: &Defect, finding: &Finding<'_>) -> bool {
    if !defect.files.is_empty()
        && !defect.files.iter().any(|expected| {
            finding
                .files
                .iter()
                .any(|file| match_path(file) == match_path(expected))
        })
    {
        return false;
    }
    let text = finding.text.to_lowercase();
    defect
        .keywords
        .iter()
        .all(|keyword| text.contains(&keyword.to_lowercase()))
}

fn grade_findings(
    defects: &[Defect],
    result: &Value,
) -> Result<(Value, BTreeSet<String>), Failure> {
    let raw = if result.get("findings").is_some() {
        array(result, "findings")?
    } else {
        &[]
    };
    let findings = raw
        .iter()
        .enumerate()
        .map(|(index, raw)| finding(raw, index + 1))
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen = BTreeSet::new();
    if !findings.iter().all(|item| seen.insert(&item.id)) {
        return Err(Failure::new(
            "OAH_EVAL_FINDING_DUPLICATE",
            "finding IDs repeat after normalization; give every finding in this variant result a unique ID, then grade again",
        ));
    }
    let (mut matched, mut missed, mut used) = (Vec::new(), Vec::new(), BTreeSet::new());
    for defect in defects {
        let ids: Vec<_> = findings
            .iter()
            .filter(|f| hits(defect, f))
            .map(|f| &f.id)
            .collect();
        if ids.is_empty() {
            missed.push(&defect.id);
        } else {
            used.extend(ids.iter().map(|id| (*id).clone()));
            matched.push(json!({"defect": defect.id, "findings": ids}));
        }
    }
    let unmatched: Vec<_> = findings
        .iter()
        .filter(|f| !used.contains(&f.id))
        .map(|f| json!({"id": f.id, "file": f.files.first(), "text": f.text, "verdict": HUMAN}))
        .collect();
    Ok((
        json!({"matched": matched, "missed": missed, "unmatched": unmatched, "label": result["label"]}),
        used,
    ))
}

fn apply_verdicts(
    case: &str,
    variant: &str,
    verdicts: &Verdicts,
    used: &mut BTreeSet<VerdictKey>,
    matched: &BTreeSet<String>,
    grade: &mut Value,
) -> Result<(), Failure> {
    for item in grade["unmatched"]
        .as_array_mut()
        .expect("graded findings array")
    {
        let key = (
            case.to_owned(),
            variant.to_owned(),
            item["id"].as_str().expect("finding id").to_owned(),
        );
        if let Some(verdict) = verdicts.get(&key) {
            item["verdict"] = json!(verdict.value);
            if !verdict.note.is_empty() {
                item["note"] = json!(verdict.note);
            }
            used.insert(key);
        }
    }
    if let Some(((_, _, finding), _)) = verdicts
        .iter()
        .filter(|((case_id, name, finding), _)| {
            case_id == case && name == variant && matched.contains(finding)
        })
        .min_by_key(|(_, verdict)| verdict.position)
    {
        return Err(Failure::new(
            VERDICT_INVALID,
            format!(
                "{finding} of {variant} matched an expected defect; verdicts apply only to unmatched findings, so remove that verdict"
            ),
        ));
    }
    Ok(())
}

pub fn grade_run(
    env: &Env,
    run_dir: &Path,
    oracle_paths: &[PathBuf],
    verdicts_path: Option<&Path>,
) -> Result<(String, PathBuf), Failure> {
    let (_, timeout) = settings(env)?;
    let dir = resolved(&env.cwd().join(run_dir));
    let run = read(&dir.join("run.json"), &run_dir.join("run.json"), || {
        format!(
            "{} is not an oah eval run folder (no run.json); pass the folder that oah eval run printed",
            local_path_display(run_dir)
        )
    })?;
    let mut oracles = BTreeMap::<String, Oracle>::new();
    for path in oracle_paths {
        let oracle = inputs::load_oracle(resolved(&env.cwd().join(path)))?;
        if oracles.contains_key(&oracle.case) {
            return Err(Failure::new(
                "OAH_EVAL_ORACLE_INVALID",
                format!("two oracle files are for case {}; pass one", oracle.case),
            ));
        }
        oracles.insert(oracle.case.clone(), oracle);
    }
    let (verdicts, verdict_digest) = match verdicts_path {
        Some(path) => {
            let (verdicts, digest) = load_verdicts(&env.cwd().join(path), path)?;
            (verdicts, Some(digest))
        }
        None => (Verdicts::new(), None),
    };
    let mut results = BTreeMap::<&str, Vec<&Value>>::new();
    for entry in array(&run, "results")? {
        results
            .entry(field(entry, "case")?)
            .or_default()
            .push(entry);
    }
    let (mut used_verdicts, mut cases, mut order) = (BTreeSet::new(), Map::new(), Vec::new());
    for entry in array(&run, "cases")? {
        let id = field(entry, "id")?;
        let oracle = oracles.get(id).ok_or_else(|| {
            Failure::new(
                "OAH_EVAL_ORACLE_MISSING",
                format!("no oracle file for case {id}; pass it with --oracle"),
            )
        })?;
        let case_path = field(entry, "path")?;
        let folder = resolved(&env.cwd().join(case_path));
        if contains(&folder, &oracle.path) {
            return Err(Failure::new(
                "OAH_EVAL_ORACLE_IN_CASE",
                format!(
                    "{} is inside the case folder {case_path}, where agents would see it; move it outside and preregister again",
                    local_path_display(&oracle.path)
                ),
            ));
        }
        if let Some(expected) = entry["oracle_sha256"]
            .as_str()
            .filter(|value| !value.is_empty())
        {
            let actual = oracle.digest();
            if actual != expected {
                return Err(Failure::new(
                    "OAH_EVAL_ORACLE_CHANGED",
                    format!(
                        "{} has changed since preregistration (SHA-256 {actual}, preregistered {expected}); grade with the preregistered oracle",
                        local_path_display(&oracle.path)
                    ),
                ));
            }
        }
        if inputs::case_digest(&folder)? != field(entry, "case_sha256")? {
            return Err(Failure::new(
                "OAH_EVAL_CASE_CHANGED",
                format!(
                    "the case folder {case_path} changed after the run; restore it before grading"
                ),
            ));
        }
        let workspace = if oracle.tests.is_empty() {
            None
        } else {
            Some(CaseWorkspace::load(env, folder)?)
        };
        let before: Vec<_> = oracle
            .tests
            .iter()
            .map(|rule| {
                workspace
                    .as_ref()
                    .expect("case has test rules")
                    .test(env, rule, timeout, None)
            })
            .collect::<Result<_, _>>()?;
        let snapshot: Vec<_> = oracle
            .tests
            .iter()
            .zip(&before)
            .map(|(rule, status)| json!({"id": rule.id, "snapshot": status.snapshot()}))
            .collect();
        let (mut variants, mut names) = (Map::new(), Vec::new());
        for result_entry in results.get(id).into_iter().flatten() {
            let relative = field(result_entry, "path")?;
            let stored = result_path(&dir, relative)?;
            let shown = run_dir.join(relative);
            let result = read(&stored, &shown, || {
                format!(
                    "{} is missing; the run folder is incomplete, so run again",
                    local_path_display(&shown)
                )
            })?;
            let name = field(result_entry, "variant")?;
            let (mut grade, matched) = grade_findings(&oracle.defects, &result)?;
            apply_verdicts(
                id,
                name,
                &verdicts,
                &mut used_verdicts,
                &matched,
                &mut grade,
            )?;
            let mut tests = Vec::with_capacity(before.len());
            let variant = stored
                .parent()
                .expect("result has a parent")
                .join("workspace");
            for (rule, status) in oracle.tests.iter().zip(&before) {
                let result = match status {
                    Status::Failed => match workspace::variant_dir(&variant)? {
                        true => workspace
                            .as_ref()
                            .expect("case has test rules")
                            .test(env, rule, timeout, Some(&variant))?
                            .variant(),
                        false => "unknown",
                    },
                    _ => "oracle-invalid",
                };
                tests.push(json!({"id": rule.id, "result": result}));
            }
            grade["tests"] = json!(tests);
            if variants.insert(name.to_owned(), grade).is_none() {
                names.push(name);
            }
        }
        let expected: Vec<_> = oracle.defects.iter().map(|defect| &defect.id).collect();
        let split = field(entry, "split")?;
        let graded =
            json!({"split": split, "expected": expected, "tests": snapshot, "variants": variants});
        if cases.insert(id.to_owned(), graded).is_none() {
            order.push((id, names));
        } else if let Some((_, previous)) = order.iter_mut().find(|(key, _)| *key == id) {
            *previous = names;
        }
    }
    if let Some((case, variant, finding)) =
        verdicts.keys().find(|key| !used_verdicts.contains(*key))
    {
        return Err(Failure::new(
            VERDICT_INVALID,
            format!(
                "the verdict for {finding} of {variant} in case {case} names no unmatched finding of this run; correct or remove it"
            ),
        ));
    }
    let digests: BTreeMap<_, _> = oracles
        .iter()
        .map(|(case, oracle)| (case, oracle.digest()))
        .collect();
    let grade = json!({
        "format": "oah-eval-grade/1", "run_id": run["run_id"], "prereg_sha256": run["prereg_sha256"],
        "oracles": digests, "verdicts_sha256": verdict_digest, "cases": cases
    });
    let output = dir.join(GRADE);
    write_atomic(&output, pretty_bytes(&grade, 2).as_bytes()).map_err(|error| {
        let shown = run_dir.join(GRADE);
        Failure::environment(
            error
                .io_error()
                .map_or_else(|| error.to_string(), |error| storage_error(&shown, error)),
        )
    })?;
    Ok((render(&grade["cases"], &order), output))
}

fn items(value: &Value) -> &[Value] {
    value.as_array().expect("internal grade array")
}

fn text(value: &Value) -> &str {
    value.as_str().expect("internal grade text")
}

fn render(cases: &Value, order: &[(&str, Vec<&str>)]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for (id, names) in order {
        let case = &cases[*id];
        let tests: Vec<_> = items(&case["tests"])
            .iter()
            .map(|test| {
                format!(
                    "test {} {} on the starting snapshot",
                    text(&test["id"]),
                    text(&test["snapshot"])
                )
            })
            .collect();
        write!(out, "case {id} ({})", text(&case["split"])).unwrap();
        if !tests.is_empty() {
            write!(out, ": {}", tests.join(", ")).unwrap();
        }
        out.push('\n');
        for name in names {
            let variant = &case["variants"][*name];
            let missed = items(&variant["missed"]);
            let unmatched = items(&variant["unmatched"]);
            let tests = items(&variant["tests"]);
            let fixed = tests
                .iter()
                .filter(|test| test["result"] == "fixed")
                .count();
            let detail = if missed.is_empty() {
                String::new()
            } else {
                format!(
                    " ({})",
                    missed.iter().map(text).collect::<Vec<_>>().join(", ")
                )
            };
            writeln!(out, "  {name}: matched {} · missed {}{detail} · unmatched {} · tests fixed {fixed} of {}",
                items(&variant["matched"]).len(), missed.len(), unmatched.len(), tests.len()).unwrap();
            for item in unmatched {
                let file = item["file"]
                    .as_str()
                    .filter(|file| !file.is_empty())
                    .unwrap_or("(no file)");
                writeln!(
                    out,
                    "    {} {file}: {} — {}",
                    text(&item["id"]),
                    text(&item["verdict"]),
                    text(&item["text"])
                )
                .unwrap();
            }
        }
    }
    out.push_str("Unmatched findings are not counted as false positives. To record a human verdict, pass --verdicts FILE (see docs/eval.md).\n");
    out
}
