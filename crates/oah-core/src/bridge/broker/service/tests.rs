use super::*;
use crate::bridge::{setup::Phase, workers::WorkerGrant};
use serde_json::json;
use std::fs;
use std::process::Command;

#[test]
fn separate_local_clients_share_the_browser_and_stale_requests_fail() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let device = home.join("gemini-bridge.json");
    let launches = home.join("browser-starts");
    let env = Env::new(home.to_path_buf())
        .unwrap()
        .with("HOME", home)
        .with("USERPROFILE", home)
        .with("OAH_HOME", home)
        .with("PATH", home);
    let own = process::identity(std::process::id()).unwrap();
    let launcher = own.image.canonicalize().unwrap();
    let scope = json!({"Folder": home});
    fs::write(
        home.join(format!("gemini-worker-{}.json", own.pid)),
        serde_json::to_vec(&json!({"scope": scope, "created": own.created})).unwrap(),
    )
    .unwrap();
    let configure = |enabled: bool, workers: bool, generation: u64| {
        fsx::write_atomic(
            &device,
            &serde_json::to_vec(&json!({
                "enabled": enabled,
                "checkout": home,
                "registered": {"cli": launcher, "device": home, "agents": []},
                "generation": generation,
                "worker_projects": if workers { vec![scope.clone()] } else { Vec::new() },
            }))
            .unwrap(),
        )
        .unwrap();
    };
    configure(true, true, 1);
    build_browser_fixture(home);

    let mut address = Address::resolve(&env).unwrap();
    address.daemon = launcher.clone();
    let worker_address = address.clone();
    let worker_env = env.clone();
    let worker = std::thread::spawn(move || run(&worker_env, worker_address));

    let client = runtime().unwrap();
    client.block_on(async {
        wait_until_listening(&address).await;
        assert!(transport::Listener::bind(&address.key).is_err());
        let worker_request = || Request {
            generation: 1,
            operation: Operation::Ask {
                question: "Compare two public designs.".into(),
                deep_research: false,
                worker: Some(
                    serde_json::from_value::<WorkerGrant>(
                        json!({"launcher": own.pid, "created": own.created, "scope": scope}),
                    )
                    .unwrap(),
                ),
            },
        };
        assert!(matches!(
            call(&env, &address, worker_request()).await,
            Err(Rejection::Disconnected)
        ));
        assert!(!launches.exists());
        let ready = Request {
            generation: 1,
            operation: Operation::Check,
        };
        let checked = call(&env, &address, ready)
            .await
            .ok()
            .unwrap()
            .setup_phase()
            .unwrap();
        assert!(matches!(checked, Phase::Ready));
        let (first, second) = tokio::join!(
            call(&env, &address, worker_request()),
            call(&env, &address, worker_request()),
        );
        for result in [first, second] {
            let reply = result.ok().unwrap();
            assert_eq!(reply.response().unwrap(), "fixture answer");
        }
        let mut abandoned = transport::connect(&address.key).await.unwrap();
        time::timeout(IO_LIMIT, transport::server_peer(&mut abandoned))
            .await
            .unwrap()
            .unwrap();
        let mut held = worker_request();
        if let Operation::Ask { question, .. } = &mut held.operation {
            *question = "Hold this fixture question.".into();
        }
        write_frame(&mut abandoned, &held, FRAME_LIMIT)
            .await
            .unwrap();
        time::timeout(IO_LIMIT, async {
            while !home.join("pending-request").exists() {
                time::sleep(TICK).await;
            }
        })
        .await
        .unwrap();
        drop(abandoned);
        let remaining = call(&env, &address, worker_request()).await.ok().unwrap();
        assert_eq!(remaining.response().unwrap(), "fixture answer");
        assert_eq!(fs::read_to_string(&launches).unwrap(), "started\n");
        configure(true, false, 1);
        assert!(matches!(
            call(&env, &address, worker_request()).await,
            Err(Rejection::Refused)
        ));
        assert_eq!(fs::read_to_string(&launches).unwrap(), "started\n");
        configure(true, true, 2);
        assert!(matches!(
            call(&env, &address, worker_request()).await,
            Err(Rejection::Reconfigured | Rejection::Disconnected)
        ));
        assert_eq!(fs::read_to_string(&launches).unwrap(), "started\n");
    });
    configure(false, false, 3);
    worker.join().unwrap().unwrap();
}

#[test]
fn registered_desktop_can_check_but_cannot_ask() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let device = home.join("gemini-bridge.json");
    let env = Env::new(home)
        .unwrap()
        .with("HOME", home)
        .with("USERPROFILE", home)
        .with("OAH_HOME", home)
        .with("PATH", home);
    build_browser_fixture(home);
    let launcher = home.join(format!("node{}", std::env::consts::EXE_SUFFIX));
    fsx::write_atomic(
        &device,
        &serde_json::to_vec(&json!({
            "enabled": true, "checkout": home, "generation": 1,
            "registered": { "cli": launcher, "device": home, "agents": [] },
        }))
        .unwrap(),
    )
    .unwrap();

    let process = process::identity(std::process::id()).unwrap();
    let peer = DesktopPeer::from_process(&process).unwrap();
    let mut address = Address::resolve(&env).unwrap();
    address.daemon = peer.image.clone();
    let worker_address = address.clone();
    let worker_env = env.clone();
    let worker = std::thread::spawn(move || run(&worker_env, worker_address));

    runtime().unwrap().block_on(async {
        wait_until_listening(&address).await;
        let check = || Request {
            generation: 1,
            operation: Operation::Check,
        };
        assert!(matches!(
            call(&env, &address, check()).await,
            Err(Rejection::Unavailable)
        ));
        assert!(!home.join("browser-starts").exists());

        let receipt = DesktopPeer::receipt_path(home);
        fsx::write_atomic(&receipt, &serde_json::to_vec(&peer).unwrap()).unwrap();
        let reply = call(&env, &address, check()).await.ok().unwrap();
        assert!(matches!(reply.setup_phase().unwrap(), Phase::Ready));
        let ask = Request {
            generation: 1,
            operation: Operation::Ask {
                question: "Compare two public designs.".into(),
                deep_research: false,
                worker: None,
            },
        };
        assert!(matches!(
            call(&env, &address, ask).await,
            Err(Rejection::Refused)
        ));

        let stale = DesktopPeer {
            created: peer.created - 1,
            ..peer
        };
        fsx::write_atomic(&receipt, &serde_json::to_vec(&stale).unwrap()).unwrap();
        assert!(matches!(
            call(&env, &address, check()).await,
            Err(Rejection::Unavailable)
        ));
    });
    fsx::write_atomic(
        &device,
        &serde_json::to_vec(&json!({
            "enabled": false, "checkout": home, "generation": 2, "registered": null,
        }))
        .unwrap(),
    )
    .unwrap();
    worker.join().unwrap().unwrap();
}

async fn wait_until_listening(address: &Address) {
    time::timeout(START_LIMIT, async {
        while transport::connect(&address.key).await.is_err() {
            time::sleep(TICK).await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn rejects_a_new_generation_and_cancels_work_on_client_close() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let env = Env::new(home).unwrap().with("OAH_HOME", home);
    let own_image = std::env::current_exe().unwrap();
    fsx::write_atomic(
        &home.join("gemini-bridge.json"),
        &serde_json::to_vec(&json!({
            "enabled": true, "checkout": home, "generation": 1,
            "registered": { "cli": own_image, "device": home, "agents": [] },
        }))
        .unwrap(),
    )
    .unwrap();
    let address = Address::resolve(&env).unwrap();

    runtime().unwrap().block_on(async move {
        let mut listener = transport::Listener::bind(&address.key).unwrap();
        let address = Arc::new(address);
        let (queue, mut work) = mpsc::channel(1);
        let mut obsolete = transport::connect(&address.key).await.unwrap();
        let obsolete_peer = listener.accept().await.unwrap();
        let old_address = address.clone();
        let old_queue = queue.clone();
        let old_handler =
            tokio::spawn(async move { handle(obsolete_peer, &old_address, &old_queue).await });
        time::timeout(IO_LIMIT, transport::server_peer(&mut obsolete))
            .await
            .unwrap()
            .unwrap();
        let replacement = Request {
            generation: 2,
            operation: Operation::Check,
        };
        write_frame(&mut obsolete, &replacement, FRAME_LIMIT)
            .await
            .unwrap();
        let stale_result = time::timeout(IO_LIMIT, read_frame::<Reply>(&mut obsolete, REPLY_LIMIT))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(stale_result, Err(Rejection::StaleBroker)));
        assert!(work.try_recv().is_err());
        drop(obsolete);
        old_handler.await.unwrap();

        let mut client = transport::connect(&address.key).await.unwrap();
        let peer = listener.accept().await.unwrap();
        let handler = tokio::spawn(async move { handle(peer, &address, &queue).await });
        time::timeout(IO_LIMIT, transport::server_peer(&mut client))
            .await
            .unwrap()
            .unwrap();
        let request = Request {
            generation: 1,
            operation: Operation::Check,
        };
        write_frame(&mut client, &request, FRAME_LIMIT)
            .await
            .unwrap();
        let pending = time::timeout(IO_LIMIT, work.recv()).await.unwrap().unwrap();
        assert!(!pending.cancel.is_cancelled());
        drop(client);
        time::timeout(IO_LIMIT, handler).await.unwrap().unwrap();
        assert!(pending.cancel.is_cancelled());
    });
}

#[test]
fn broker_accepts_full_unicode_prompt_and_long_scope_frame() {
    use crate::bridge::requests::validate_question;

    let question = "가".repeat(7_999) + "한";
    let long_scope = format!("/{}", "oah-worktree/".repeat(900));
    let request = Request {
        generation: 1,
        operation: Operation::Ask {
            question: validate_question(&question).unwrap().into(),
            deep_research: false,
            worker: Some(
                serde_json::from_value(json!({
                    "launcher": 123,
                    "created": 456,
                    "scope": { "Folder": long_scope },
                }))
                .unwrap(),
            ),
        },
    };
    runtime().unwrap().block_on(async {
        let (mut writer, mut reader) = tokio::io::duplex(1024);
        let (written, received) = tokio::join!(
            async move { write_frame(&mut writer, &request, FRAME_LIMIT).await },
            read_frame::<Request>(&mut reader, FRAME_LIMIT),
        );
        written.unwrap();
        let Operation::Ask {
            question: observed, ..
        } = received.unwrap().operation
        else {
            panic!("Expected an Ask request");
        };
        assert_eq!(observed, question);
    });
}

fn build_browser_fixture(home: &Path) {
    let source = home.join("browser.rs");
    fs::write(
        &source,
        r##"
use std::io::{self, BufRead, Write};
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("v24.24.0");
        return;
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap();
    let path = std::path::PathBuf::from(home);
    let mut launches = std::fs::OpenOptions::new().create(true).append(true).open(path.join("browser-starts")).unwrap();
    launches.write_all(b"started\n").unwrap();
    let mut holding = false;
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        if line == r#"{"action":"cancel"}"# {
            if holding {
                println!("{}", r#"{"reason":"cancelled"}"#);
                holding = false;
            }
            continue;
        }
        if line.contains("Hold this fixture question.") {
            std::fs::write(path.join("pending-request"), b"waiting").unwrap();
            holding = true;
            continue;
        }
        println!("{}", r#"{"phase":"ready","response":"fixture answer"}"#);
    }
}
        "##,
    )
    .unwrap();
    let binary = home.join(format!("node{}", std::env::consts::EXE_SUFFIX));
    let result = Command::new("rustc")
        .arg(source)
        .arg("-o")
        .arg(binary)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
