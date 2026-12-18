// 가짜 에이전트 확인 통로: 이름별 찾기 결과와 명령줄별 실행 결과를 미리 적어 두고, 실제로 묻거나 실행한 것을 순서대로 기록한다.
#![allow(dead_code)]

use oah_core::agents::{Os, Probe, Resolution, Resolved, RunError, RunOutput};
use oah_core::paths::Env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// A synthetic text a status command prints; it must never come back out of core.
pub const STATUS_SENTINEL: &str = "status-text-sentinel-7f3a";

/// Answers lookups, runs and bundle checks from what a test wrote down; everything else is missing, fails to
/// launch or does not exist. Every question is recorded in `asked`.
pub struct FakeProbe {
    env: Env,
    os: Os,
    found: Vec<(String, Resolution)>,
    located: Vec<(String, PathBuf, Resolution)>,
    runs: Vec<(String, Result<RunOutput, RunError>)>,
    input_runs: Vec<(String, Result<RunOutput, RunError>)>,
    bundles: Vec<PathBuf>,
    files: Vec<(PathBuf, String)>,
    asked: Mutex<Vec<String>>,
    inputs: Mutex<Vec<(String, Vec<u8>)>>,
    reads: Mutex<Vec<PathBuf>>,
    forbidden_reads: Vec<PathBuf>,
}

impl FakeProbe {
    pub fn new(os: Os) -> FakeProbe {
        let root = std::env::temp_dir().join("fake-agents");
        let env = Env::new(root.join("cwd"))
            .unwrap()
            .with("HOME", root.join("home"))
            .with("USERPROFILE", root.join("home"));
        FakeProbe {
            env,
            os,
            found: Vec::new(),
            located: Vec::new(),
            runs: Vec::new(),
            input_runs: Vec::new(),
            bundles: Vec::new(),
            files: Vec::new(),
            asked: Mutex::new(Vec::new()),
            inputs: Mutex::new(Vec::new()),
            reads: Mutex::new(Vec::new()),
            forbidden_reads: Vec::new(),
        }
    }

    pub fn env(mut self, name: &str, value: &str) -> FakeProbe {
        self.env.set(name, value);
        self
    }

    pub fn home(&self) -> PathBuf {
        std::env::temp_dir().join("fake-agents").join("home")
    }

    /// `name` resolves to the program at `path`.
    pub fn program(mut self, name: &str, path: &str) -> FakeProbe {
        self.found.push((name.to_string(), found(path, &[])));
        self
    }

    pub fn resolves(mut self, name: &str, resolution: Resolution) -> FakeProbe {
        self.found.push((name.to_string(), resolution));
        self
    }

    /// `name` resolves to `path` when looked up in `folder` alone.
    pub fn located(mut self, name: &str, folder: &Path, path: &str) -> FakeProbe {
        self.located
            .push((name.to_string(), folder.to_path_buf(), found(path, &[])));
        self
    }

    /// Running the argument vector `line` (program and arguments, joined by spaces) gives `exit` and the texts.
    pub fn run(mut self, line: &str, exit: Option<i32>, stdout: &str, stderr: &str) -> FakeProbe {
        let output = RunOutput {
            exit,
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
        };
        self.runs.push((line.to_string(), Ok(output)));
        self
    }

    pub fn run_fails(mut self, line: &str, error: RunError) -> FakeProbe {
        self.runs.push((line.to_string(), Err(error)));
        self
    }

    pub fn run_with_input(
        mut self,
        line: &str,
        exit: Option<i32>,
        stdout: &str,
        stderr: &str,
    ) -> FakeProbe {
        let output = RunOutput {
            exit,
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
        };
        self.input_runs.push((line.to_string(), Ok(output)));
        self
    }

    pub fn bundle(mut self, path: &str) -> FakeProbe {
        self.bundles.push(PathBuf::from(path));
        self
    }

    pub fn file(mut self, path: impl Into<PathBuf>, contents: &str) -> FakeProbe {
        self.files.push((path.into(), contents.to_string()));
        self
    }

    /// Marks `path` as a credential file that exists on disk but MUST NEVER be opened by `read_file`.
    pub fn forbid_read(mut self, path: impl Into<PathBuf>, contents: &str) -> FakeProbe {
        let path = path.into();
        self.forbidden_reads.push(path.clone());
        self.files.push((path, contents.to_string()));
        self
    }

    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    /// The command lines that were run.
    pub fn ran(&self) -> Vec<String> {
        self.asked()
            .into_iter()
            .filter_map(|entry| entry.strip_prefix("run ").map(str::to_string))
            .collect()
    }

    /// Every `(command_line, stdin_bytes)` delivered through `run_with_input`.
    pub fn ran_with_input(&self) -> Vec<(String, Vec<u8>)> {
        self.inputs.lock().unwrap().clone()
    }

    /// Every file path opened through `read_file`.
    pub fn files_read(&self) -> Vec<PathBuf> {
        self.reads.lock().unwrap().clone()
    }

    fn note(&self, entry: String) {
        self.asked.lock().unwrap().push(entry);
    }
}

pub fn found(path: &str, extra: &[&str]) -> Resolution {
    let mut argv = vec![OsString::from(path)];
    argv.extend(extra.iter().map(OsString::from));
    Resolution::Found(Resolved {
        argv,
        source: PathBuf::from(path),
    })
}

impl Probe for FakeProbe {
    fn env(&self) -> &Env {
        &self.env
    }

    fn os(&self) -> Os {
        self.os
    }

    fn resolve(&self, command: &str) -> Resolution {
        self.note(format!("resolve {command}"));
        let answer = self.found.iter().find(|(name, _)| name == command);
        answer.map_or(Resolution::Missing, |(_, resolution)| resolution.clone())
    }

    fn resolve_in(&self, command: &str, folder: &Path) -> Resolution {
        self.note(format!("resolve {command} in {}", folder.display()));
        let answer = self
            .located
            .iter()
            .find(|(name, place, _)| name == command && place == folder);
        answer.map_or(Resolution::Missing, |(_, _, resolution)| resolution.clone())
    }

    fn run(
        &self,
        program: &Resolved,
        args: &[&str],
        _deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        let mut parts: Vec<String> = program
            .argv
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        parts.extend(args.iter().map(|arg| arg.to_string()));
        let line = parts.join(" ");
        self.note(format!("run {line}"));
        let answer = self.runs.iter().find(|(known, _)| *known == line);
        answer.map_or(
            Err(RunError::Launch(String::from("not scripted"))),
            |(_, result)| result.clone(),
        )
    }

    fn run_with_input(
        &self,
        program: &Resolved,
        args: &[&str],
        input: &[u8],
        _deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        let mut parts: Vec<String> = program
            .argv
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        parts.extend(args.iter().map(|arg| arg.to_string()));
        let line = parts.join(" ");
        self.inputs
            .lock()
            .unwrap()
            .push((line.clone(), input.to_vec()));
        let answer = self.input_runs.iter().find(|(known, _)| *known == line);
        answer.map_or(
            Err(RunError::Launch(String::from("not scripted"))),
            |(_, result)| result.clone(),
        )
    }

    fn exists(&self, path: &Path) -> bool {
        self.note(format!("exists {}", path.display()));
        self.bundles.iter().any(|bundle| bundle == path)
            || self.files.iter().any(|(known, _)| known == path)
    }

    fn has_app_bundle(&self, path: &Path) -> bool {
        self.note(format!("exists {}", path.display()));
        self.bundles.iter().any(|bundle| bundle == path)
    }

    fn read_file(&self, path: &Path) -> Option<String> {
        assert!(
            !self.forbidden_reads.iter().any(|blocked| blocked == path),
            "routine probe MUST NOT read credential file: {}",
            path.display()
        );
        self.reads.lock().unwrap().push(path.to_path_buf());
        self.files
            .iter()
            .find(|(known, _)| known == path)
            .map(|(_, contents)| contents.clone())
    }
}
