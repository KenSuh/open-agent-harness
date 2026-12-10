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

    let address = Address {
        device_home: home.to_path_buf(),
        launcher: launcher.clone(),
        key: format!(
            "test-{}",
            &Fingerprint::of(home.as_os_str().as_encoded_bytes()).to_hex()[..24]
        ),
    };
    let worker_address = Address {
        device_home: address.device_home.clone(),
        launcher: address.launcher.clone(),
        key: address.key.clone(),
    };
    let worker_env = env.clone();
    let worker = std::thread::spawn(move || run(&worker_env, worker_address));

    let client = runtime().unwrap();
    client.block_on(async {
        time::timeout(START_LIMIT, async {
            while transport::connect(&address.key).await.is_err() {
                time::sleep(TICK).await;
            }
        })
        .await
        .unwrap();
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
        for request in [worker_request(), worker_request()] {
            let reply = call(&env, &address, request).await.ok().unwrap();
            assert_eq!(reply.response().unwrap(), "fixture answer");
        }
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
            Err(Rejection::Reconfigured)
        ));
        assert_eq!(fs::read_to_string(&launches).unwrap(), "started\n");
    });
    configure(false, false, 3);
    worker.join().unwrap().unwrap();
}

fn build_browser_fixture(home: &Path) {
    let source = home.join("browser.rs");
    fs::write(
        &source,
        r##"
use std::io::{self, BufRead, Write};
fn main() {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap();
    let path = std::path::PathBuf::from(home).join("browser-starts");
    let mut launches = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    launches.write_all(b"started\n").unwrap();
    for line in io::stdin().lock().lines() {
        line.unwrap();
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
