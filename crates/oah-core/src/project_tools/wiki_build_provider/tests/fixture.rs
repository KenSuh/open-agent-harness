use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader};
use std::num::NonZeroU16;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;

use sha2::{Digest, Sha256};

use crate::app::{Session, project_open};
use crate::paths::{Env, canonical_folder};
use crate::project_tools::wiki_generation_mirror;
use crate::project_tools::wiki_source_snapshot::{self, RELEASED_LIMITS, Selection};

use super::*;

pub(super) struct Fixture {
    pub(super) prepared: Prepared,
    _temp: tempfile::TempDir,
    pub(super) path: PathBuf,
    pub(super) python: PathBuf,
    pub(super) root: PathBuf,
    pub(super) index: PathBuf,
    pub(super) previous: PathBuf,
    pub(super) generation: PathBuf,
    pub(super) env: Env,
    pub(super) session: Session,
    pub(super) program: PathBuf,
}

impl Fixture {
    pub(super) fn new(mode: &str, python: &str) -> Self {
        let python = Command::new(python)
            .args(["-I", "-S", "-B", "-c", "import sys; print(sys.executable)"])
            .output()
            .unwrap();
        assert!(
            python.status.success(),
            "{}",
            String::from_utf8_lossy(&python.stderr)
        );
        let python = Path::new(String::from_utf8(python.stdout).unwrap().trim())
            .canonicalize()
            .unwrap();
        let temp = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let path = canonical_folder(temp.path()).unwrap();
        let root = path.join("project");
        let profile = path.join("profile");
        private_dir(&root);
        private_dir(&profile);
        let env = Env::new(&path)
            .unwrap()
            .with("PATH", "/usr/bin:/bin")
            .with("HOME", profile)
            .with("OAH_STATE_DIR", path.join("state-never-used"))
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with("GIT_CONFIG_GLOBAL", "/dev/null");
        let git = |args: &[&str]| {
            let output = Command::new("/usr/bin/git")
                .current_dir(&root)
                .env_clear()
                .envs(env.vars())
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "argv={args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q", "-b", "main"]);
        fs::create_dir_all(root.join("docs/wiki")).unwrap();
        fs::write(root.join(NOTE), TEXT).unwrap();
        fs::write(
            root.join(UNINDEXED),
            "---\nslug: elsewhere\n---\n\nHeld note.\n",
        )
        .unwrap();
        fs::write(
            root.join("docs/outside.md"),
            "This file is outside the wiki.",
        )
        .unwrap();
        git(&["add", "--all"]);
        git(&["commit", "-qm", "seed"]);
        fs::write(root.join(NOTE), "Dirty bytes must not be indexed.\n").unwrap();
        let session = Session::new(env.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);
        let project = project_open(&ctx, &root).unwrap();
        let snapshot = wiki_source_snapshot::read(
            &ctx,
            &project.id,
            &Selection::new("docs/wiki", &[]).unwrap(),
            None,
            RELEASED_LIMITS,
        )
        .unwrap();
        let index = path.join("index");
        let generations = index.join("generations");
        let generation = generations.join("g-native");
        let previous = generations.join("g-live");
        for folder in [&index, &generations, &generation, &previous] {
            private_dir(folder);
        }
        fs::write(previous.join("last-good"), b"previous generation").unwrap();
        fs::write(index.join("current.json"), br#"{"generation":"g-live"}"#).unwrap();
        let program = path.join("fixture-gbrain");
        fs::write(
            &program,
            format!(
                "#!{} -I\n{}",
                python.display(),
                include_str!("../fixture.py")
            ),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        let prepared =
            wiki_generation_mirror::prepare(&ctx, &snapshot, &generation, 0x1234).unwrap();
        fs::write(generation.join("mode"), mode).unwrap();
        Self {
            prepared,
            _temp: temp,
            path,
            python,
            root,
            index,
            previous,
            generation,
            env,
            session,
            program,
        }
    }

    pub(super) fn calls(&self, generation: &Path) -> Vec<Value> {
        lines(&generation.join("work/calls.jsonl"))
    }

    pub(super) fn preserved(&self) -> (FileTree, FileTree, FileTree) {
        assert!(!self.index.join("pending.json").exists());
        assert!(!self.path.join("state-never-used").exists());
        let mut index = files(&self.index);
        index.retain(|path, _| {
            !path.starts_with("generations/g-native")
                && !path.starts_with("generations/g-reference")
        });
        (
            files(&self.root),
            index,
            files(&self.generation.join("mirror")),
        )
    }

    pub(super) fn check_mirror_input(&self, generation: &Path) {
        let state = json_file(&generation.join("home/.gbrain/state.json"));
        let notes = state["notes"].as_object().unwrap();
        assert_eq!(notes.len(), 2);
        let entry = self.prepared.manifest()["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["path"] == NOTE)
            .unwrap();
        let mirrored = format!("{}.md", entry["id"].as_str().unwrap());
        let expected: String = Sha256::digest(TEXT.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(notes[&mirrored], expected);
        assert_eq!(state["commit"], self.prepared.manifest()["mirror_commit"]);
    }

    pub(super) fn replay(
        &self,
        checkout: &Path,
        reference: &Path,
        server: &Server,
    ) -> (Value, Duration) {
        use crate::proc::tree::{TreeRun, run_tree};

        private_dir(reference);
        let port = server.port.to_string();
        let script = self.path.join("oracle.py");
        fs::write(&script, include_str!("../oracle.py")).unwrap();
        let args = ["-I", "-S", "-B"].map(std::ffi::OsStr::new);
        let args = [
            args.as_slice(),
            &[
                script.as_os_str(),
                checkout.as_os_str(),
                self.generation.as_os_str(),
                reference.as_os_str(),
                self.program.as_os_str(),
                std::ffi::OsStr::new(&port),
            ],
        ]
        .concat();
        let env = self
            .env
            .vars()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect::<Vec<_>>();
        let started = Instant::now();
        let output = run_tree(
            &TreeRun {
                program: &self.python,
                args: &args,
                env: &env,
                cwd: &self.path,
                deadline: Duration::from_secs(15),
                grace: Duration::ZERO,
                stdout_limit: 65536,
                stderr_limit: 65536,
            },
            &CancelToken::new(),
        )
        .unwrap();
        let elapsed = started.elapsed();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        (serde_json::from_slice(&output.stdout).unwrap(), elapsed)
    }
}

type FileTree = BTreeMap<PathBuf, Vec<u8>>;

pub(super) fn files(path: &Path) -> FileTree {
    fn collect(root: &Path, child: &Path, result: &mut FileTree) {
        for entry in fs::read_dir(child).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = path.strip_prefix(root).unwrap().to_owned();
            let bytes = if entry.file_type().unwrap().is_dir() {
                collect(root, &path, result);
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            result.insert(name, bytes);
        }
    }
    let mut result = BTreeMap::new();
    collect(path, path, &mut result);
    result
}

pub(super) fn json_file(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn lines(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn private_dir(path: &Path) {
    fs::DirBuilder::new().mode(0o700).create(path).unwrap();
}

pub(super) struct Server {
    pub(super) port: u16,
    child: Child,
    log: PathBuf,
    stderr: PathBuf,
}

impl Server {
    pub(super) fn start(fixture: &Fixture, label: &str) -> Self {
        const STARTUP_TIMEOUT: Duration = Duration::from_secs(3);

        let log = fixture.path.join(format!("{label}-ollama.jsonl"));
        let stderr = fixture.path.join(format!("{label}-ollama.stderr"));
        let stderr_file = fs::File::create(&stderr)
            .unwrap_or_else(|err| panic!("create {label} Ollama fixture stderr file: {err}"));
        let child = Command::new(&fixture.python)
            .env_clear()
            .args(["-I", "-S", "-B"])
            .arg(&fixture.program)
            .arg("serve")
            .arg(&log)
            .stdout(Stdio::piped())
            .stderr(stderr_file)
            .spawn()
            .unwrap_or_else(|err| {
                panic!(
                    "spawn {label} Ollama fixture with {:?}: {err}",
                    fixture.python
                )
            });
        let mut server = Self {
            port: 0,
            child,
            log,
            stderr,
        };
        let stdout = server.child.stdout.take().unwrap();
        let (send, receive) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let _ = send.send(BufReader::new(stdout).lines().next());
        });
        let readiness = receive.recv_timeout(STARTUP_TIMEOUT);
        drop(receive);
        let port = match readiness {
            Ok(Some(Ok(line))) => line
                .parse::<NonZeroU16>()
                .map_err(|err| format!("invalid port line {line:?}: {err}")),
            Ok(Some(Err(err))) => Err(format!("could not read the port: {err}")),
            Ok(None) => Err("stdout closed before publishing a port".into()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(format!("no port published within {STARTUP_TIMEOUT:?}"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("port reader disconnected".into()),
        };
        match port {
            Ok(port) => {
                reader.join().unwrap();
                server.port = port.get();
                server
            }
            Err(reason) => {
                let pid = server.child.id();
                let status = server.stop().map_or_else(
                    |err| format!("could not reap child: {err}"),
                    |status| status.to_string(),
                );
                let _ = reader.join();
                let stderr = server.read_stderr();
                panic!(
                    "{label} Ollama fixture (pid {pid}) failed to start: {reason}\nchild status: {status}\nstderr:\n{stderr}"
                );
            }
        }
    }

    pub(super) fn traffic(&self) -> Vec<Value> {
        lines(&self.log)
    }

    fn stop(&mut self) -> io::Result<ExitStatus> {
        if let Ok(Some(status)) = self.child.try_wait() {
            return Ok(status);
        }
        let _ = self.child.kill();
        self.child.wait()
    }

    fn read_stderr(&self) -> String {
        match fs::read(&self.stderr) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(err) => format!("could not read {:?}: {err}", self.stderr),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Err(err) = self.stop() {
            eprintln!("reap Ollama fixture {:?}: {err}", self.log);
        }
        if self.port != 0 {
            let stderr = self.read_stderr();
            if !stderr.is_empty() {
                eprintln!("Ollama fixture {:?} stderr:\n{stderr}", self.log);
            }
        }
    }
}
