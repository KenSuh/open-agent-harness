use super::search_fixture::{Fixture, QUERY};
use super::*;
use std::io::{BufRead, BufReader};

pub(super) struct Ipc {
    _app: tauri::App<MockRuntime>,
    pub(super) shell: Shell,
    window: WebviewWindow<MockRuntime>,
    events: mpsc::Receiver<Value>,
    pub(super) event_timeout: Duration,
    pub(super) id: String,
}

impl Ipc {
    pub(super) fn open(fixture: &Fixture) -> Self {
        let session = Arc::new(app::Session::new(fixture.env.clone()));
        let shell = Shell {
            session: Arc::clone(&session),
        };
        let id = shell
            .call(|ctx| app::project_open(ctx, &fixture.root))
            .unwrap()
            .id;
        let (send, events) = mpsc::channel();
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
                start_wiki_index,
                crate::commands::task_cancel
            ]))
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
            .build()
            .unwrap();
        Self {
            _app: app,
            shell,
            window,
            events,
            event_timeout: Duration::from_secs(25),
            id,
        }
    }

    pub(super) fn call(&self, command: &str, args: Value) -> Result<Value, Value> {
        get_ipc_response(
            &self.window,
            InvokeRequest {
                cmd: command.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: self.window.url().unwrap(),
                body: InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.into(),
            },
        )
        .map(|reply| reply.deserialize().unwrap())
    }

    pub(super) fn start(&self, id: &str, query: &str) -> Result<Value, Value> {
        self.call("start_wiki_index", json!({"req": {"project_id": id, "input": {"action": "search", "query": query}}, "onEvent": "__CHANNEL__:2"}))
    }

    pub(super) fn terminal(&self) -> Value {
        loop {
            let event = self.event();
            if event["event"] != "progress" {
                return event;
            }
        }
    }

    pub(super) fn event(&self) -> Value {
        self.events.recv_timeout(self.event_timeout).unwrap()
    }

    pub(super) fn result(&self, fixture: &Fixture) -> Value {
        let before = inventory(&fixture.area.0);
        let reply = self.query();
        assert!(
            before == inventory(&fixture.area.0),
            "Search changed the fixture"
        );
        reply
    }

    fn query(&self) -> Value {
        assert!(self.start(&self.id, QUERY).unwrap().is_string());
        let event = self.terminal();
        assert_eq!(event["event"], "done", "{event}");
        let mut fields = event["data"].as_object().unwrap().clone();
        assert_eq!(fields.remove("project_id").unwrap(), self.id);
        assert_eq!(fields.remove("action").unwrap(), "search");
        Value::Object(fields)
    }
}

pub(super) fn check_query_lock(fixture: &Fixture, ipc: &Ipc, checkout: &Path) {
    let before = inventory(&fixture.area.0);
    let python = std::env::var_os("OAH_WIKI_STATUS_PYTHON").unwrap_or_else(|| "python3.14".into());
    let mut child = Command::new(python)
        .args([
            "-I",
            "-S",
            "-B",
            "-c",
            r#"
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1] + '/src')
from oah.lockfile import StateLock
with StateLock(Path(sys.argv[2])):
    print('held', flush=True)
    sys.stdin.read(1)
"#,
        ])
        .arg(checkout)
        .arg(fixture.index(&ipc.id).join("query.lock"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = child.stdin.take().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line.trim_end(), "held");
    // Windows locks the bytes exclusively. Snapshot the fixture outside the held lock.
    let reply = ipc.query();
    pipe.write_all(b"x").unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(reply["mode"], "text");
    assert_eq!(reply["code"], "OAH_WIKI_INDEX_BUSY");
    assert!(
        before == inventory(&fixture.area.0),
        "Search changed the fixture"
    );
}
