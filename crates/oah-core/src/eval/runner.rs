mod source;
mod workspace;

use super::{
    Failure, channels, decode_json, file_error, grade, inputs, local_path_display, resolved,
    scratch, snapshot,
};
use crate::{
    fsx::{open_regular, rename_new, write_atomic},
    paths::{Env, git_run_state},
    proc::tree::{TreeError, TreeRun, run_tree_file_with_timeout_output},
    review::json::{pretty_bytes, python_float},
    tasks::CancelToken,
};
use serde_json::{Value, json};
use source::{Digests, Source};
use std::{
    ffi::OsStr,
    fs,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use workspace::{Workspace, copy_result_tree};

const CONTROL_FLOW: &str = "control-flow-only";
const UNKNOWN: &str = "unknown";
const STREAM_LIMIT: usize = 128 << 20;

struct Prepared<'a> {
    workspace: Workspace,
    case: &'a inputs::Case,
    variant: &'a inputs::Variant,
    env: Env,
    argv: Vec<String>,
    references: Digests,
    prompt: Vec<u8>,
    timeout: Duration,
}

fn runs_root(env: &Env, override_: Option<&Path>) -> Result<PathBuf, Failure> {
    if let Some(path) = override_ {
        return Ok(env.cwd().join(path));
    }
    if let Some(state) = env.non_empty("OAH_STATE_DIR") {
        return Ok(env.cwd().join(state).join("eval/runs"));
    }
    git_run_state(env)
        .map_err(|error| Failure::new(error.code(), error.message()).with_exit(69))?
        .map(|path| path.join("eval/runs"))
        .ok_or_else(|| Failure::new("OAH_EVAL_NO_STATE", format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository; run inside a git repository, set OAH_STATE_DIR, or pass --runs-dir",
            env.cwd().display(),
        )).with_exit(69))
}

fn id() -> Result<String, Failure> {
    let mut bytes = [0; 3];
    getrandom::fill(&mut bytes).map_err(|err| Failure::environment(err.to_string()))?;
    Ok(format!(
        "{}-{:02x}{:02x}{:02x}",
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ"),
        bytes[0],
        bytes[1],
        bytes[2]
    ))
}

fn timestamp() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn time_limit(seconds: f64) -> Result<Duration, Failure> {
    if !seconds.is_finite() {
        return Err(Failure::new(
            "OAH_EVAL_PLAN_INVALID",
            "timeout_seconds must be a finite duration",
        ));
    }
    Duration::try_from_secs_f64(seconds.max(0.0))
        .ok()
        .filter(|duration| Instant::now().checked_add(*duration).is_some())
        .ok_or_else(|| {
            Failure::new(
                "OAH_EVAL_PLAN_INVALID",
                "timeout_seconds must be a finite, non-negative duration",
            )
        })
}

fn mismatch() -> Failure {
    Failure::new(
        "OAH_EVAL_PREREG_MISMATCH",
        "a variant file reference changed since preregistration; restore it or preregister again",
    )
}

fn prepare<'a>(env: &Env, source: &'a Source, timeout: f64) -> Result<Vec<Prepared<'a>>, Failure> {
    let runtime = channels::runtime(env)?;
    let python = source
        .variants
        .iter()
        .flat_map(|entry| &entry.variant.command)
        .any(|arg| arg.contains("{python}"))
        .then(|| channels::python(&runtime))
        .flatten();
    for entry in &source.variants {
        for (arg, digest) in &entry.files {
            let path = PathBuf::from(channels::substitute(
                arg,
                &source.plan_dir,
                python.as_deref(),
            ));
            if !path.is_file() || inputs::file_digest(&path).ok().as_ref() != Some(digest) {
                return Err(Failure::new(
                    "OAH_EVAL_PREREG_MISMATCH",
                    format!(
                        "variant {}: {} changed since preregistration; restore it or preregister again",
                        entry.variant.name,
                        local_path_display(&path),
                    ),
                ));
            }
        }
    }
    let mut variants = Vec::new();
    for entry in &source.cases {
        let case = &entry.case;
        let backing = scratch(env, "oah-eval-src-")?;
        let backing_path = resolved(backing.environment_path());
        source.grader.separate(&backing_path)?;
        let tree = snapshot::load(case, env, &backing_path)?;
        let files = channels::CaseChannels::load(case, tree)?;
        let mut start_commit = None;
        for variant in &source.variants {
            let timeout = time_limit(variant.variant.timeout.unwrap_or(timeout))?;
            let workspace = Workspace::build(
                env,
                &backing_path,
                case,
                &files,
                variant.variant.config.as_deref(),
                &source.grader,
            )?;
            let checked = channels::checked_launch(
                &runtime,
                &source.grader,
                &workspace.root,
                &files,
                channels::LaunchSpec {
                    variant: &variant.variant,
                    plan: &source.plan_dir,
                    python: python.as_deref(),
                    label: &format!("variant {}", variant.variant.name),
                },
            )?;
            if source.pinned.is_some()
                && variant.channel_files.get(&case.id).is_none_or(|known| {
                    checked
                        .files
                        .iter()
                        .any(|(path, digest)| known.get(path) != Some(digest))
                })
            {
                return Err(mismatch());
            }
            if start_commit.get_or_insert_with(|| workspace.commit.clone()) != &workspace.commit {
                return Err(Failure::new(
                    "OAH_EVAL_WORKSPACE",
                    format!(
                        "case {}: the variants did not get the same starting commit; report this as an oah bug",
                        case.id,
                    ),
                ));
            }
            let mut env = runtime.clone();
            workspace.set_runtime(&mut env, &files);
            variants.push(Prepared {
                workspace,
                case,
                variant: &variant.variant,
                env,
                timeout,
                argv: checked.argv,
                references: checked.files,
                prompt: files.prompt.clone(),
            });
        }
    }
    for entry in &source.cases {
        if inputs::case_digest(&entry.case.folder)? != entry.digest {
            return Err(Failure::new(
                "OAH_EVAL_PREREG_MISMATCH",
                format!(
                    "case {} changed while being checked; retry with a stable case folder",
                    entry.case.id,
                ),
            ));
        }
    }
    for item in &variants {
        verify_references(item)?;
    }
    Ok(variants)
}

fn verify_references(item: &Prepared<'_>) -> Result<(), Failure> {
    for (name, expected) in &item.references {
        let path = name.strip_prefix("{workspace}/").map_or_else(
            || PathBuf::from(name),
            |name| item.workspace.root.join(name),
        );
        if !path.is_file() || inputs::file_digest(&path).ok().as_ref() != Some(expected) {
            return Err(mismatch());
        }
    }
    Ok(())
}

pub fn run_eval(
    env: &Env,
    path: &Path,
    expected: Option<&str>,
    directory: Option<&Path>,
    timeout: Option<f64>,
) -> Result<String, Failure> {
    let (configured, _) = grade::settings(env)?;
    let source = Source::load(env, path, expected)?;
    let root = runs_root(env, directory)?;
    let run_id = id()?;
    let destination = resolved(&root).join(&run_id);
    source.grader.separate(&destination)?;
    let prepared = prepare(
        env,
        &source,
        timeout.filter(|value| *value != 0.0).unwrap_or(configured),
    )?;
    let started_at = timestamp();
    let io_error = |detail| {
        Failure::new(
            "OAH_EVAL_IO",
            format!(
                "cannot write the run folder {} ({detail}); check free space and permissions",
                destination.display(),
            ),
        )
        .with_exit(69)
    };
    let map_io = |error: io::Error| io_error(file_error(&destination, &error));
    let parent = destination.parent().expect("runs root exists as a path");
    fs::create_dir_all(parent).map_err(map_io)?;
    let staging = tempfile::Builder::new()
        .prefix(".oah-eval-run-")
        .tempdir_in(parent)
        .map_err(map_io)?;
    source.grader.separate(staging.path())?;
    let payload = staging.path().join("run");
    fs::create_dir(&payload).map_err(map_io)?;
    let mut folders = Vec::with_capacity(prepared.len());
    for item in &prepared {
        let relative = format!("cases/{}/{}", item.case.id, item.variant.name);
        let folder = payload.join(&relative);
        fs::create_dir_all(folder.parent().expect("result folder has a parent")).map_err(map_io)?;
        fs::create_dir(&folder).map_err(map_io)?;
        folders.push((relative, folder));
    }
    let mut records = Vec::new();
    let mut results = Vec::new();
    for (item, (relative, folder)) in prepared.iter().zip(folders) {
        verify_references(item)?;
        let result = launch(item, &folder, source.pinned.as_deref(), &io_error)?;
        records.push(result);
        results.push(json!({"case": item.case.id, "variant": item.variant.name, "path": format!("{relative}/result.json")}));
    }
    let run = json!({
        "format": "oah-eval-run/1", "run_id": run_id, "prereg_sha256": source.pinned,
        "source": format!("sha256:{}", source.digest),
        "started_at": started_at, "finished_at": timestamp(),
        "cases": source.cases.iter().map(|entry| &entry.record).collect::<Vec<_>>(),
        "variants": source.variants.iter().map(|entry| json!({
            "name": entry.variant.name, "fake": entry.variant.fake,
        })).collect::<Vec<_>>(),
        "results": results,
    });
    write_record(&payload.join("run.json"), &run, &io_error)?;
    rename_new(&payload, &destination).map_err(map_io)?;
    let mut rendered = String::new();
    for record in records {
        let text = |key: &str| record[key].as_str().expect("record has the text field");
        let status = if record["timed_out"] == true {
            "timed out".into()
        } else {
            format!("exit {}", grade::python_string(&record["exit_code"], false))
        };
        let tag = if text("label") == CONTROL_FLOW {
            " [control-flow-only]"
        } else {
            ""
        };
        rendered.push_str(&format!(
            "case {} ({}) variant {}: {status} in {} s · output {} · isolation oracle {}{tag}\n",
            text("case"),
            text("split"),
            text("variant"),
            python_float(record["wall_seconds"].as_f64().expect("duration")),
            text("output"),
            record["isolation"]["oracle"]
                .as_str()
                .expect("isolation value"),
        ));
    }
    rendered.push_str(&format!(
        "OAH_EVAL_RUN_DONE run={run_id} folder={}\nNext: oah eval grade {} --oracle <oracle file>\n",
        destination.display(), destination.display(),
    ));
    Ok(rendered)
}

fn launch(
    item: &Prepared<'_>,
    folder: &Path,
    pin: Option<&str>,
    fail: &impl Fn(String) -> Failure,
) -> Result<Value, Failure> {
    let repo = item.workspace.root.join("repo");
    let output = item.workspace.root.join("output");
    let env = item
        .env
        .vars()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect::<Vec<_>>();
    let run = TreeRun {
        program: Path::new(&item.argv[0]),
        args: &item.argv[1..].iter().map(OsStr::new).collect::<Vec<_>>(),
        cwd: &repo,
        env: &env,
        deadline: item.timeout,
        grace: Duration::ZERO,
        stdout_limit: STREAM_LIMIT,
        stderr_limit: STREAM_LIMIT,
    };
    let mut prompt =
        tempfile::tempfile_in(&item.workspace.root).map_err(|error| fail(error.to_string()))?;
    prompt
        .write_all(&item.prompt)
        .and_then(|()| prompt.rewind())
        .map_err(|error| fail(error.to_string()))?;
    let started = Instant::now();
    let mut partial = [Vec::new(), Vec::new()];
    let (exit, timed_out, [stdout, stderr], error) =
        match run_tree_file_with_timeout_output(&run, &CancelToken::new(), prompt, &mut partial) {
            Ok(result) => (
                exit_code(result.status),
                false,
                [result.stdout, result.stderr],
                None,
            ),
            Err(TreeError::Timeout) => (None, true, partial, None),
            Err(TreeError::Spawn(error)) => {
                (None, false, partial, Some(file_error(run.program, &error)))
            }
            Err(error) => (
                None,
                false,
                partial,
                Some(match error {
                    TreeError::TooLarge => "variant output exceeded the capture limit".into(),
                    TreeError::Wait(error) => error.to_string(),
                    _ => "variant did not run".into(),
                }),
            ),
        };
    let wall_seconds = (started.elapsed().as_secs_f64() * 1000.0).round_ties_even() / 1000.0;
    for (file, bytes) in [("stdout.txt", stdout), ("stderr.txt", stderr)] {
        write_atomic(
            &folder.join(file),
            String::from_utf8_lossy(&bytes).as_bytes(),
        )
        .map_err(|error| fail(error.to_string()))?;
    }
    let (output_state, data) = read_output(&output);
    copy_result_tree(&repo, &folder.join("workspace")).map_err(|error| fail(error.to_string()))?;
    copy_result_tree(&output, &folder.join("output")).map_err(|error| fail(error.to_string()))?;
    let count = |key: &str| data[key].as_u64().map_or(json!(UNKNOWN), |n| json!(n));
    let usage = data["usage"]
        .as_object()
        .filter(|values| !values.is_empty() && values.values().all(Value::is_number))
        .map_or(json!(UNKNOWN), |values| json!(values));
    let findings = data["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, item)| item.is_object())
        .map(|(index, item)| finding(item, index + 1))
        .collect::<Vec<_>>();
    let record = json!({
        "case": item.case.id, "split": item.case.split, "variant": item.variant.name,
        "label": if item.variant.fake || data["engine"] == "fake" { CONTROL_FLOW } else { "engine-run" },
        "prereg_sha256": pin, "snapshot_commit": item.case.commit, "workspace_commit": item.workspace.commit,
        "command": item.argv, "exit_code": exit, "timed_out": timed_out, "wall_seconds": wall_seconds,
        "launch_error": error, "output": output_state, "usage": usage, "rounds": count("rounds"),
        "corrections": count("corrections"), "findings": findings,
        "isolation": { "objects": "checked", "oracle": if pin.is_some() { "checked" } else { "not-checked" },
            "forbidden_patterns": item.case.forbidden.len(), "channels": channels::CHANNELS },
    });
    write_record(&folder.join("result.json"), &record, fail)?;
    Ok(record)
}

fn exit_code(status: std::process::ExitStatus) -> Option<i64> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .map(i64::from)
            .or_else(|| status.signal().map(|signal| -i64::from(signal)))
    }
    #[cfg(windows)]
    {
        status.code().map(|code| i64::from(code.cast_unsigned()))
    }
}

fn write_record(
    path: &Path,
    record: &Value,
    fail: &impl Fn(String) -> Failure,
) -> Result<(), Failure> {
    write_atomic(path, pretty_bytes(record, 2).as_bytes())
        .map_err(|error| fail(error.to_string()))?;
    Ok(())
}

fn read_output(output: &Path) -> (String, Value) {
    let path = output.join("result.json");
    let parsed = (|| {
        let root = output.symlink_metadata().ok()?;
        if !root.is_dir() || inputs::linked(&root) {
            return Some(Err("output folder is not a regular directory".to_owned()));
        }
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || inputs::linked(&meta) {
            return None;
        }
        Some(
            open_regular(&path)
                .map_err(|_| "result is not a readable regular file".to_owned())
                .and_then(|(file, _)| {
                    snapshot::read_bounded(file).map_err(|error| error.to_string())
                })
                .and_then(|bytes| {
                    let data = decode_json(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))?;
                    if !data.is_object() {
                        return Err("not a JSON object".into());
                    }
                    if data
                        .get("findings")
                        .is_some_and(|findings| !findings.is_array())
                    {
                        return Err("findings is not a list".into());
                    }
                    Ok(data)
                }),
        )
    })();
    match parsed {
        None => ("missing".into(), Value::Null),
        Some(Err(reason)) => (format!("invalid: {reason}"), Value::Null),
        Some(Ok(value)) => ("ok".into(), value),
    }
}

fn finding(raw: &Value, index: usize) -> Value {
    let id = &raw["id"];
    let fallback = || format!("F{index}");
    if let (Some(files), Some(text)) = (raw["files"].as_array(), raw.get("text")) {
        let empty = match id {
            Value::Null | Value::Bool(false) => true,
            Value::Number(number) => number.as_f64() == Some(0.0),
            Value::String(value) => value.is_empty(),
            Value::Array(value) => value.is_empty(),
            Value::Object(value) => value.is_empty(),
            Value::Bool(true) => false,
        };
        let id = if empty {
            fallback()
        } else {
            grade::python_string(id, false)
        };
        return json!({"id": id, "files": files, "text": grade::python_string(text, false)});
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
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    let text = ["title", "summary", "detail", "evidence", "text"]
        .into_iter()
        .filter_map(|key| raw[key].as_str())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let id = if id.is_i64()
        || id.is_u64()
        || id.is_boolean()
        || id.as_str().is_some_and(|s| !s.is_empty())
    {
        grade::python_string(id, false)
    } else {
        fallback()
    };
    json!({"id": id, "files": files, "text": text})
}
