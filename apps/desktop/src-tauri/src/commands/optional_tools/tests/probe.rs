use super::*;
use std::io::{BufRead, BufReader, Read};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

const MODEL: &str = "example/bge-m3";
const MOCK: &str = r#"
use std::{env, fs, io::{self, Write}, path::PathBuf};
fn main() {
    let exe = env::current_exe().unwrap();
    let mode = exe.file_stem().unwrap().to_str().unwrap();
    let args: Vec<_> = env::args_os().skip(1).collect();
    if mode == "bun" {
        assert_eq!(args.len(), 3);
        assert_eq!(args[0], "run");
        assert_eq!(fs::read(&args[1]).unwrap(), b"trusted cli entry");
        assert_eq!(args[2], "--version");
    } else {
        assert_eq!(args, ["--version"]);
    }
    assert!(env::var_os("GBRAIN_PROBE_FORBIDDEN").is_none());
    assert!(env::var_os("OAH_HOME").is_none());
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    assert_eq!(env::var_os("GBRAIN_HOME").unwrap(), home);
    let root = home.parent().unwrap();
    assert_eq!(env::current_dir().unwrap(), root.join("work"));
    let tmp = PathBuf::from(env::var_os("TMP").unwrap());
    assert!(tmp.starts_with(root));
    assert!(env::var("OLLAMA_BASE_URL").unwrap().starts_with("http://127.0.0.1:"));
    for (key, value) in [("GBRAIN_SELF_UPGRADE_MODE", "off"), ("GBRAIN_SKIP_STARTUP_HOOKS", "1"),
                        ("GBRAIN_NO_AUTOPILOT_INSTALL", "1"), ("GBRAIN_TELEMETRY", "off")] {
        assert_eq!(env::var(key).unwrap(), value);
    }
    fs::write(home.join("probe-marker"), "disposable").unwrap();
    fs::write(tmp.join("probe-temp"), "disposable").unwrap();
    fs::write("probe-cwd", "disposable").unwrap();
    match mode {
        "gbrain-fails" => std::process::exit(42),
        "gbrain-overflows" => io::stdout().write_all(&[b'x'; 70 * 1024]).unwrap(),
        _ => println!("gbrain fixture 1.0"),
    }
}
"#;

#[test]
fn probe_uses_the_desktop_command_and_task_reply() {
    exercise_probe(None);
}

#[test]
#[ignore = "requires CPython and the unchanged public 1.7.14 checkout"]
fn desktop_probe_matches_the_public_runner() {
    let checkout = PathBuf::from(std::env::var_os(ORACLE_CHECKOUT).unwrap());
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), RELEASE);
    assert!(
        git(
            &checkout,
            &[
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--ignored=matching",
                "--",
                "src",
            ]
        )
        .is_empty()
    );
    exercise_probe(Some(&checkout));
}

fn exercise_probe(oracle: Option<&Path>) {
    let temp = if cfg!(windows) {
        PathBuf::from(std::env::var_os("USERPROFILE").unwrap())
    } else {
        std::env::temp_dir()
    };
    let dir = Temp(canonical_folder(&temp).unwrap().join(format!(
        "oah-wiki-probe-{}-{}",
        std::process::id(),
        oracle.is_some()
    )));
    fs::create_dir(&dir.0).unwrap();
    let home = dir.0.join("home");
    let oah = home.join(".oah");
    let tools = dir.0.join("trusted tools");
    let main = dir.0.join("main");
    let tree = dir.0.join("linked tree");
    for folder in [&main, &tools, &oah] {
        fs::create_dir_all(folder).unwrap();
    }
    git(&main, &["init", "-q", "--object-format=sha1"]);
    git(&main, &["commit", "-qm", "fixture", "--allow-empty"]);
    git(
        &main,
        &["worktree", "add", "-qb", "probe", tree.to_str().unwrap()],
    );
    fs::write(tree.join("uncommitted.md"), "project bytes").unwrap();
    let config = tree.join(".oah/config.toml");
    fs::create_dir(config.parent().unwrap()).unwrap();

    let local = dir.0.join("local");
    let scratch = if cfg!(windows) {
        local.join("oah/scratch")
    } else {
        home.join("Library/Caches/oah/scratch")
    };
    fs::create_dir_all(&scratch).unwrap();
    private_base(&scratch);
    let old_env = Env::from_process().unwrap();
    let path = std::env::join_paths(
        [tools.clone()]
            .into_iter()
            .chain(std::env::split_paths(old_env.var("PATH").unwrap())),
    )
    .unwrap();
    let env = old_env
        .with("PATH", path)
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("LOCALAPPDATA", &local)
        .with("OAH_HOME", &oah)
        .with("OAH_SCRATCH_DIR", &scratch)
        .with("OAH_STATE_DIR", dir.0.join("unused-machine-state"))
        .with("GIT_CEILING_DIRECTORIES", &dir.0)
        .with("GBRAIN_PROBE_FORBIDDEN", "ambient value");
    let gbrain = mock_tool(&tools);
    let failing = tools.join(executable("gbrain-fails"));
    let overflowing = tools.join(executable("gbrain-overflows"));
    let bun = tools.join(executable("bun"));
    let entry = tools.join("cli.ts");
    let project_tool = tree.join(executable("gbrain"));
    let common_tool = main.join(".git").join(executable("gbrain"));
    for copy in [&failing, &overflowing, &bun, &project_tool, &common_tool] {
        fs::copy(&gbrain, copy).unwrap();
    }
    fs::write(&entry, b"trusted cli entry").unwrap();
    let project_entry = tree.join("cli.ts");
    fs::copy(&entry, &project_entry).unwrap();

    let session = Arc::new(app::Session::new(env.clone()));
    let shell = Shell {
        session: Arc::clone(&session),
    };
    let id = shell.call(|ctx| app::project_open(ctx, &tree)).unwrap().id;
    let (send, recv) = mpsc::channel();
    let app = mock_builder()
        .manage(Shell { session })
        .channel_interceptor(move |_, callback, _, body| {
            if callback.0 != 2 {
                return false;
            }
            send.send(body.clone().deserialize::<Value>().unwrap())
                .unwrap();
            true
        })
        .invoke_handler(crate::commands::graph::guard(tauri::generate_handler![
            start_wiki_index
        ]))
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    assert_eq!(
        invoke_wiki(&window, "wrong-selection", "probe").unwrap_err()["code"],
        "OAH_PROJECT_CHANGED"
    );
    if std::env::var_os("OAH_WIKI_PROBE_REQUIRE_NO_RUNNER").is_some() {
        assert!(!bundled::project_tools_source().exists());
    }

    let check = |label: &str,
                 program: &Path,
                 cli: &Path,
                 model: (&str, &str),
                 mode,
                 expected: Value,
                 parity: bool| {
        let (configured, resolved) = model;
        let requested = if configured.is_empty() {
            resolved
        } else {
            configured
        };
        let server = OllamaFixture::start(mode, requested, resolved);
        let device = json!({"gbrain": program, "bun_entry": cli, "ollama_port": server.port});
        fs::write(
            oah.join("settings.toml"),
            format!(
                "[wiki_index]\ngbrain = {}\nbun_entry = {}\nollama_port = {}\n",
                device["gbrain"], device["bun_entry"], device["ollama_port"]
            ),
        )
        .unwrap();
        fs::write(
            &config,
            format!(
                "[project_tools.wiki_index]\nembedding_model = {}\n",
                json!(configured)
            ),
        )
        .unwrap();
        let before = inventory(&dir.0);
        let task = invoke_wiki(&window, &id, "probe").unwrap();
        assert!(task.is_string());
        for done in 0..=2 {
            let event = recv.recv_timeout(Duration::from_secs(20)).unwrap();
            assert_eq!(event["event"], "progress", "{label}: {event}");
            assert_eq!(
                event["data"],
                json!({"phase": "wiki-index", "done": done, "total": 2})
            );
        }
        let event = recv.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(event["event"], "done", "{label}: {event}");
        let mut result = event["data"].clone();
        let fields = result.as_object_mut().unwrap();
        assert_eq!(fields.remove("project_id").unwrap(), id);
        assert_eq!(fields.remove("action").unwrap(), "probe");
        assert_eq!(result, expected, "{label}");
        assert_eq!(before, inventory(&dir.0), "{label} changed the fixture");
        let compared = if let Some(checkout) = oracle.filter(|_| parity) {
            assert_eq!(
                result,
                reference(
                    checkout,
                    &env,
                    &tree,
                    "probe",
                    &json!({
                        "wiki_dir": "docs/wiki", "exclude": [], "model": configured, "device": device,
                    })
                ),
                "{label}"
            );
            assert_eq!(
                before,
                inventory(&dir.0),
                "{label} oracle changed the fixture"
            );
            true
        } else {
            false
        };
        let paths = server.finish();
        let sequence = mode.paths();
        assert_eq!(
            paths,
            sequence.repeat(if compared { 2 } else { 1 }),
            "{label}"
        );
        println!("probe: {label} => {result} (oracle: {compared}, requests: {paths:?})");
    };

    let empty = Path::new("");
    let model = (MODEL, "example/bge-m3:latest");
    let success =
        |name| json!({"ok": true, "state": "ready", "model": {"name": name, "dimensions": 3}});
    let problem = |code, message| json!({"ok": false, "state": "unavailable", "code": code, "message": message});
    let rejected = || {
        problem(
            "OAH_WIKI_INDEX_TOOL_REJECTED",
            "Use a gbrain executable installed outside this project.",
        )
    };
    let failed = || {
        problem(
            "OAH_WIKI_INDEX_TOOL_FAILED",
            "gbrain could not complete this action. Check your device's installation.",
        )
    };
    use Serve::*;
    check(
        "explicit device",
        &gbrain,
        empty,
        model,
        Ready,
        success(MODEL),
        true,
    );
    check(
        "device PATH and default",
        empty,
        empty,
        ("", "bge-m3:latest"),
        Ready,
        success("bge-m3:latest"),
        true,
    );
    check(
        "Bun entry",
        &bun,
        &entry,
        model,
        Ready,
        success(MODEL),
        true,
    );
    check(
        "program in worktree",
        &project_tool,
        empty,
        model,
        NoneExpected,
        rejected(),
        true,
    );
    check(
        "program in common Git directory",
        &common_tool,
        empty,
        model,
        NoneExpected,
        rejected(),
        true,
    );
    check(
        "entry in worktree",
        &bun,
        &project_entry,
        model,
        NoneExpected,
        rejected(),
        true,
    );
    check(
        "missing program",
        &tools.join(executable("missing")),
        empty,
        model,
        NoneExpected,
        problem(
            "OAH_WIKI_INDEX_TOOL_MISSING",
            "The gbrain executable was not found. Check your device's PATH.",
        ),
        true,
    );
    check(
        "missing model",
        &gbrain,
        empty,
        model,
        MissingModel,
        problem(
            "OAH_WIKI_INDEX_MODEL_MISSING",
            "Choose an embedding model available in your local Ollama server.",
        ),
        true,
    );
    check(
        "unusable model",
        &gbrain,
        empty,
        model,
        EmptyVector,
        problem(
            "OAH_WIKI_INDEX_MODEL_UNUSABLE",
            "Choose a local embedding model that can produce vectors in Ollama.",
        ),
        true,
    );
    check(
        "redirect",
        &gbrain,
        empty,
        model,
        Redirect,
        problem(
            "OAH_WIKI_INDEX_OLLAMA_DOWN",
            "Start Ollama on the port in Local Tools Setup and try again.",
        ),
        true,
    );
    check(
        "version failed",
        &failing,
        empty,
        model,
        Ready,
        failed(),
        true,
    );
    check(
        "version output limit",
        &overflowing,
        empty,
        model,
        Ready,
        failed(),
        false,
    );

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::symlink;
        let alias = tools.join("aliased-gbrain");
        symlink(&project_tool, &alias).unwrap();
        check(
            "program resolves into worktree",
            &alias,
            empty,
            model,
            NoneExpected,
            rejected(),
            true,
        );
        fs::remove_file(&alias).unwrap();
        symlink("/bin/sh", &alias).unwrap();
        check(
            "alias resolves to a shell",
            &alias,
            empty,
            model,
            NoneExpected,
            rejected(),
            false,
        );
        fs::remove_file(&alias).unwrap();

        let index = oah.join("state/wiki-index").join(&id);
        let generation = index.join("generations/g-old");
        fs::create_dir_all(&generation).unwrap();
        for folder in [
            index.parent().unwrap(),
            &index,
            generation.parent().unwrap(),
            &generation,
        ] {
            private_base(folder);
        }
        fs::write(generation.join("manifest.json"), b"{}").unwrap();
        fs::write(
            index.join("pending.json"),
            br#"{"schema":1,"generation":"g-next","fingerprint":"keep"}"#,
        )
        .unwrap();
        fs::write(index.join("current.json"), br#"{"schema":1,"generation":"g-old","manifest_digest":"fixture","model":{"resolved":"qwen3-embedding:0.6b","dimensions":768}}"#).unwrap();
        check(
            "saved legacy model",
            &gbrain,
            empty,
            ("", "qwen3-embedding:0.6b"),
            Ready,
            success("qwen3-embedding:0.6b"),
            true,
        );
        check(
            "explicit model overrides saved index",
            &gbrain,
            empty,
            model,
            Ready,
            success(MODEL),
            true,
        );
    }

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&scratch, fs::Permissions::from_mode(0o755)).unwrap();
        check(
            "unsafe scratch base",
            &gbrain,
            empty,
            model,
            Ready,
            problem(
                "OAH_WIKI_INDEX_STATE",
                "Check that your OAH state folder is accessible.",
            ),
            true,
        );
    }
}

fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn mock_tool(folder: &Path) -> PathBuf {
    let source = folder.join("version-probe.rs");
    let executable = folder.join(executable("gbrain"));
    fs::write(&source, MOCK).unwrap();
    let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = Command::new(compiler)
        .arg(&source)
        .arg("-o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(output.status.success(), "rustc fixture: {output:?}");
    executable
}

#[cfg(target_os = "macos")]
pub(super) fn private_base(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(windows)]
pub(super) fn private_base(path: &Path) {
    let who = Command::new("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .unwrap();
    assert!(who.status.success(), "{who:?}");
    let who = String::from_utf8_lossy(&who.stdout);
    let sid = who.trim().rsplit('"').nth(1).unwrap();
    assert!(sid.starts_with("S-1-"));
    let output = Command::new("icacls.exe")
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &format!("*{sid}:(OI)(CI)F")])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new("icacls.exe")
        .arg(path)
        .args(["/setowner", &format!("*{sid}")])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[derive(Clone, Copy)]
pub(super) enum Serve {
    NoneExpected,
    Redirect,
    MissingModel,
    EmptyVector,
    Ready,
    #[cfg(target_os = "macos")]
    Build,
}

impl Serve {
    fn paths(self) -> &'static [&'static str] {
        match self {
            Self::NoneExpected => &[],
            Self::Redirect => &["GET /api/version"],
            Self::MissingModel => &["GET /api/version", "GET /api/tags"],
            Self::EmptyVector | Self::Ready => {
                &["GET /api/version", "GET /api/tags", "POST /api/embed"]
            }
            #[cfg(target_os = "macos")]
            Self::Build => unreachable!(),
        }
    }
}

pub(super) struct OllamaFixture {
    pub(super) port: u16,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Vec<String>>>,
}

impl OllamaFixture {
    pub(super) fn start(mode: Serve, requested: &str, resolved: &str) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let requested = requested.to_owned();
        let resolved = resolved.to_owned();
        let worker = thread::spawn({
            let stop = Arc::clone(&stop);
            move || {
                let mut paths = Vec::new();
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            paths.push(serve(&mut stream, mode, &requested, &resolved, port))
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2))
                        }
                        Err(e) => panic!("{e}"),
                    }
                }
                paths
            }
        });
        Self {
            port,
            stop,
            worker: Some(worker),
        }
    }

    pub(super) fn finish(mut self) -> Vec<String> {
        self.stop.store(true, Ordering::SeqCst);
        self.worker.take().unwrap().join().unwrap()
    }
}

impl Drop for OllamaFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve(
    stream: &mut TcpStream,
    mode: Serve,
    requested: &str,
    resolved: &str,
    port: u16,
) -> String {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut reader = BufReader::new(&mut *stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let (request, _) = line.trim_end().rsplit_once(' ').unwrap();
    let request = request.to_owned();
    let mut length = 0;
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse::<usize>().unwrap();
        }
    }
    assert!(length < 4096);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let answer = match request.as_str() {
        "GET /api/version" if matches!(mode, Serve::Redirect) => {
            write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/redirected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            return request;
        }
        "GET /api/version" => json!({"version": "fixture"}),
        "GET /api/tags" if matches!(mode, Serve::MissingModel) => json!({"models": []}),
        "GET /api/tags" => json!({"models": [{"name": resolved, "digest": "a".repeat(64), "size": 1}]}),
        "POST /api/embed" => {
            let payload: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(payload, json!({"model": requested, "input": "oah wiki index connection check"}));
            if matches!(mode, Serve::EmptyVector) {
                json!({"embeddings": [[]]})
            } else {
                json!({"embeddings": [[0.125, 0.25, 0.5]]})
            }
        }
        #[cfg(target_os = "macos")]
        "POST /v1/embeddings" if matches!(mode, Serve::Build) => {
            let payload: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(payload["model"], "bge-m3");
            assert_eq!(payload["input"].as_array().unwrap().len(), 1);
            json!({"data": [{"embedding": [0.125, 0.25, 0.5]}]})
        }
        unexpected => panic!("unexpected request: {unexpected}"),
    }.to_string();
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).unwrap();
    request
}
