// doctor 영역 실행기: 고정 사례의 입력을 실제 oah-core doctor 함수 호출로 바꾸고 결과를 기대값과 JSON 으로 비교한다.
//! The `doctor` area. A case's `function` names the v0.4.0 function it pins; the matching real core function runs
//! with the case's inputs and its result must equal `expect.json`'s `ok` as parsed JSON. `_check_tool` rows run
//! against [`FixtureProbe`], which answers only the resolve and the command lines the row gives.

use oah_core::agents::doctor::{ToolStatus, check_tool, python_status, render_json};
use oah_core::agents::{
    Os, Probe, Resolution, Resolved, RunError, RunOutput, catalog, first_line, signed_in,
};
use oah_core::paths::Env;
use serde_json::{Map, Value as Json, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// What v0.4.0's fixture recorded as `sys.executable` (the case note says so).
const PYTHON_EXECUTABLE: &str = "<python-executable>";

pub fn run_case(function: &str, input: &Map<String, Json>, expect: &Json) -> Result<(), String> {
    let wanted = expect
        .get("ok")
        .ok_or("the case expects an error; the doctor functions return values")?;
    let actual = match function {
        "oah.setup.guide.signed_in" => table(input, |call| {
            Ok(json!(signed_in(exit_code(call)?, text(call, "stdout")?)))
        })?,
        "oah.doctor.first_line" => table(input, |call| Ok(json!(first_line(text(call, "text")?))))?,
        "oah.doctor._check_tool" => table(input, check_tool_row)?,
        "oah.doctor.python_status" => table(input, python_row)?,
        "oah.doctor.render_json" => rendered(input)?,
        other => return Err(format!("no core function is registered for {other}")),
    };
    if actual == *wanted {
        Ok(())
    } else {
        Err(format!("expected {wanted}\n    actual {actual}"))
    }
}

/// A table case: `calls` maps row names to arguments; the result maps the same names to results.
fn table(
    input: &Map<String, Json>,
    call: impl Fn(&Map<String, Json>) -> Result<Json, String>,
) -> Result<Json, String> {
    let calls = input
        .get("calls")
        .and_then(Json::as_object)
        .ok_or("input.json has no calls object")?;
    let mut results = Map::new();
    for (name, arguments) in calls {
        let arguments = arguments
            .as_object()
            .ok_or(format!("{name}: not an object"))?;
        let result = call(arguments).map_err(|detail| format!("{name}: {detail}"))?;
        results.insert(name.clone(), result);
    }
    Ok(Json::Object(results))
}

fn text<'a>(call: &'a Map<String, Json>, key: &str) -> Result<&'a str, String> {
    call.get(key)
        .and_then(Json::as_str)
        .ok_or(format!("{key} is not a string"))
}

/// A Python return code: an integer, or `null` for none.
fn exit_code(call: &Map<String, Json>) -> Result<Option<i32>, String> {
    match call.get("returncode") {
        Some(Json::Null) => Ok(None),
        Some(code) => code
            .as_i64()
            .and_then(|code| i32::try_from(code).ok())
            .map(Some)
            .ok_or(format!("returncode {code} is not an exit code")),
        None => Err("returncode is missing".into()),
    }
}

fn check_tool_row(spec: &Map<String, Json>) -> Result<Json, String> {
    let name = text(spec, "tool")?;
    let tool = catalog()
        .into_iter()
        .find(|tool| tool.name == name)
        .ok_or(format!("{name} is not a catalog tool"))?;
    let timeout = spec
        .get("timeout")
        .and_then(Json::as_f64)
        .ok_or("timeout is not a number")?;
    let gates = spec
        .get("gates")
        .and_then(Json::as_bool)
        .ok_or("gates is not a boolean")?;
    let env = Env::new(std::env::temp_dir()).map_err(|error| format!("{error:?}"))?;
    let probe = FixtureProbe::new(
        env,
        Map::from_iter([(name.into(), Json::Object(spec.clone()))]),
    )?;
    let status = check_tool(&tool, &probe, Duration::from_secs_f64(timeout), gates);
    probe.finish()?;
    serde_json::to_value(status).map_err(|error| error.to_string())
}

fn python_row(call: &Map<String, Json>) -> Result<Json, String> {
    let version_info: Vec<u64> = call
        .get("version_info")
        .and_then(Json::as_array)
        .ok_or("version_info is not a list")?
        .iter()
        .map(|part| part.as_u64().ok_or(format!("{part} is not a version part")))
        .collect::<Result<_, _>>()?;
    serde_json::to_value(python_status(&version_info, PYTHON_EXECUTABLE))
        .map_err(|error| error.to_string())
}

fn rendered(input: &Map<String, Json>) -> Result<Json, String> {
    let statuses: Vec<ToolStatus> = input
        .get("statuses")
        .cloned()
        .map(serde_json::from_value)
        .ok_or("statuses is missing")?
        .map_err(|error| format!("statuses: {error}"))?;
    let platform = text(input, "platform")?;
    let document = render_json(&statuses, platform)
        .map_err(|unknown| format!("no catalog row {}", unknown.0))?;
    serde_json::from_str(&document)
        .map_err(|error| format!("render_json printed invalid JSON: {error}"))
}

pub struct FixtureProbe {
    env: Env,
    tools: Map<String, Json>,
    trace: Mutex<Vec<Json>>,
    unexpected: Mutex<Vec<String>>,
}

impl FixtureProbe {
    pub fn new(env: Env, tools: Map<String, Json>) -> Result<FixtureProbe, String> {
        for spec in tools.values() {
            let resolve = spec.get("resolve").ok_or("resolve is missing")?;
            if !resolve.is_null()
                && resolve.get("unsupported_shim").is_none()
                && Self::resolved(resolve).is_none()
            {
                return Err("invalid resolution".into());
            }
            if !spec["runs"].is_object() {
                return Err("runs is not an object".into());
            }
        }
        Ok(FixtureProbe {
            env,
            tools,
            trace: Mutex::default(),
            unexpected: Mutex::new(Vec::new()),
        })
    }

    pub fn finish(self) -> Result<Vec<Json>, String> {
        let unexpected = self.unexpected.into_inner().map_err(|_| "probe poisoned")?;
        if !unexpected.is_empty() {
            return Err(format!("unexpected probe use: {unexpected:?}"));
        }
        self.trace.into_inner().map_err(|_| "trace poisoned".into())
    }

    fn record(&self, event: Json) {
        self.trace
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(event);
    }

    fn note(&self, what: String) {
        self.unexpected
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(what);
    }

    /// The resolved program the row gives (`kind` is not read: v0.4.0's `_check_tool` never read it either).
    fn resolved(resolve: &Json) -> Option<Resolved> {
        let argv = resolve.get("argv")?.as_array()?;
        Some(Resolved {
            argv: argv
                .iter()
                .map(|part| part.as_str().map(OsString::from))
                .collect::<Option<_>>()?,
            source: PathBuf::from(resolve.get("source")?.as_str()?),
        })
    }
}

impl Probe for FixtureProbe {
    fn env(&self) -> &Env {
        &self.env
    }

    fn os(&self) -> Os {
        Os::host()
    }

    fn resolve_in(&self, command: &str, folder: &Path) -> Resolution {
        self.note(format!("resolve {command} in {}", folder.display()));
        Resolution::Missing
    }

    fn resolve(&self, command: &str) -> Resolution {
        self.record(json!(["resolve", command]));
        let Some(tool) = self.tools.get(command) else {
            self.note(format!("resolve {command}"));
            return Resolution::Missing;
        };
        let resolve = &tool["resolve"];
        if resolve.is_null() {
            return Resolution::Missing;
        }
        if let Some(shim) = resolve.get("unsupported_shim") {
            let field = |key: &str| {
                shim.get(key)
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            return Resolution::UnsupportedShim {
                path: PathBuf::from(field("path")),
                reason: field("reason"),
            };
        }
        Self::resolved(resolve).map_or(Resolution::Missing, Resolution::Found)
    }

    fn run(
        &self,
        program: &Resolved,
        args: &[&str],
        deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        let line = args.join(" ");
        let argv: Vec<_> = program
            .argv
            .iter()
            .map(|arg| arg.to_string_lossy())
            .collect();
        self.record(json!(["run", argv, args, deadline.as_millis()]));
        let Some(answer) = self
            .tools
            .values()
            .find(|tool| Self::resolved(&tool["resolve"]).as_ref() == Some(program))
            .and_then(|tool| tool["runs"].get(&line))
        else {
            self.note(format!("run {:?} {line}", program.argv));
            return Err(RunError::Launch(String::from("not in the fixture")));
        };
        if let Some(reason) = answer.get("oserror").and_then(Json::as_str) {
            return Err(RunError::Launch(reason.to_string()));
        }
        if answer.get("timed_out").and_then(Json::as_bool) == Some(true) {
            return Err(RunError::TimedOut);
        }
        let field = |key: &str| {
            answer
                .get(key)
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Ok(RunOutput {
            exit: answer
                .get("returncode")
                .and_then(Json::as_i64)
                .and_then(|code| i32::try_from(code).ok()),
            stdout: field("stdout"),
            stderr: field("stderr"),
        })
    }

    fn exists(&self, path: &Path) -> bool {
        self.note(format!("exists {}", path.display()));
        false
    }
}
