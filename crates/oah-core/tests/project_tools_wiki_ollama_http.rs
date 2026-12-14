use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use oah_core::project_tools::{
    wiki_ollama_http::{Ollama, ProbeError, Timeouts},
    wiki_ollama_metadata::{CheckedModel, MetadataError},
};
use serde_json::{Value, json};

const NAME: &str = "demo/embed_v1";
const DIGEST: &str = "789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456";
const VERSION: &str = r#"{"version":"fixture"}"#;
const EMBED: &str = r#"{"embeddings":[[0.5,-1]]}"#;
const DOWN: &str = "OAH_WIKI_INDEX_OLLAMA_DOWN";
const UNUSABLE: &str = "OAH_WIKI_INDEX_MODEL_UNUSABLE";
const NOT_LOCAL: &str = "OAH_WIKI_INDEX_NOT_LOCAL";
const WAIT: Duration = Duration::from_secs(3);
const TIMEOUTS: Timeouts = Timeouts {
    http: WAIT,
    probe_embed: WAIT,
};

enum Reply {
    Send(Vec<u8>),
    SendAfter { delay: Duration, bytes: Vec<u8> },
    HoldOpen(Vec<u8>),
}

fn ok(body: &str) -> Reply {
    Reply::Send(ok_bytes(body))
}

fn ok_bytes(body: &str) -> Vec<u8> {
    let header = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    [header.as_bytes(), body.as_bytes()].concat()
}

fn tags(name: &str) -> Reply {
    ok(&json!({"models": [{"name": name, "digest": DIGEST, "size": 42}]}).to_string())
}

fn check_request(stream: &TcpStream, addr: SocketAddr, step: usize, name: &str) {
    let mut reader = BufReader::new(stream);
    let mut lines = (&mut reader).lines();
    let expected = [
        "GET /api/version HTTP/1.1",
        "GET /api/tags HTTP/1.1",
        "POST /api/embed HTTP/1.1",
    ];
    assert_eq!(lines.next().unwrap().unwrap(), expected[step]);
    let mut headers = BTreeMap::new();
    for line in lines {
        let line = line.unwrap();
        if line.is_empty() {
            break;
        }
        let (key, value) = line.split_once(':').unwrap();
        let previous = headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
        assert!(previous.is_none());
    }
    assert_eq!(headers["host"], addr.to_string());
    assert_eq!(headers["accept"], "application/json");
    assert_eq!(headers["accept-encoding"], "identity");
    assert!(!headers.contains_key("authorization"));
    assert!(!headers.contains_key("proxy-authorization"));
    assert!(!headers.contains_key("transfer-encoding"));
    if step == 2 {
        assert_eq!(headers["content-type"], "application/json");
        let len: usize = headers["content-length"].parse().unwrap();
        assert!(len < 1024);
        let mut bytes = vec![0; len];
        reader.read_exact(&mut bytes).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"model": name, "input": "oah wiki index connection check"})
        );
    } else {
        assert!(!headers.contains_key("content-type"));
        assert!(!headers.contains_key("content-length"));
    }
}

fn exchange<'a>(
    bind: &str,
    name: &'a str,
    timeouts: Timeouts,
    replies: &[Reply],
) -> Result<CheckedModel<'a>, ProbeError> {
    let listener = TcpListener::bind(bind).unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Ollama::new(addr).unwrap();
    thread::scope(|scope| {
        let client = scope.spawn(|| server.checked_model(name, Some(2), timeouts));
        for (step, reply) in replies.iter().enumerate() {
            let start = Instant::now();
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        assert!(peer.ip().is_loopback());
                        break stream;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        assert!(
                            !client.is_finished() && start.elapsed() < WAIT,
                            "step {step}"
                        );
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => panic!("accept: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(WAIT)).unwrap();
            stream.set_write_timeout(Some(WAIT)).unwrap();
            check_request(&stream, addr, step, name);
            match reply {
                Reply::Send(bytes) => stream.write_all(bytes).unwrap(),
                Reply::SendAfter { delay, bytes } => {
                    thread::sleep(*delay);
                    stream.write_all(bytes).unwrap();
                }
                Reply::HoldOpen(prefix) => {
                    stream.write_all(prefix).unwrap();
                    assert_eq!(stream.read(&mut [0]).unwrap(), 0);
                }
            }
        }
        let result = client.join().unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
        result
    })
}

fn probe<'a>(name: &'a str, replies: &[Reply]) -> Result<CheckedModel<'a>, ProbeError> {
    exchange("127.0.0.1:0", name, TIMEOUTS, replies)
}

#[test]
fn only_literal_loopback_and_nonzero_ports_are_accepted_before_io() {
    for addr in ["127.0.0.1:1", "127.42.0.5:65535", "[::1]:11434"] {
        Ollama::new(addr.parse().unwrap()).unwrap();
    }
    for addr in [
        "127.0.0.1:0",
        "[::1]:0",
        "0.0.0.0:80",
        "[::]:11434",
        "192.0.2.1:11434",
        "[2001:db8::1]:80",
        "[::ffff:127.0.0.1]:80",
        "[::1%3]:80",
    ] {
        let error = Ollama::new(addr.parse().unwrap()).unwrap_err();
        assert_eq!(error, ProbeError::InvalidEndpoint, "{addr}");
        assert_eq!(error.code(), NOT_LOCAL);
    }
}

#[test]
fn ordered_requests_keep_the_original_spelling_on_ipv4_and_ipv6() {
    for (bind, name, resolved) in [
        ("127.0.0.1:0", NAME, "demo/embed_v1:latest"),
        ("[::1]:0", "Org/Embed:v2", "Org/Embed:v2"),
    ] {
        let checked = exchange(
            bind,
            name,
            Timeouts::default(),
            &[ok(VERSION), tags(resolved), ok(EMBED)],
        )
        .unwrap();
        assert_eq!(checked.version, "fixture");
        assert_eq!(checked.model.name, name);
        assert_eq!(checked.model.resolved, resolved);
        assert_eq!(checked.model.digest, DIGEST);
        assert_eq!(checked.dimensions, 2);
    }
}

#[test]
fn proxy_environment_is_ignored_on_ipv4_and_ipv6() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let url = format!("http://{}", proxy.local_addr().unwrap());
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "ordered_requests_keep_the_original_spelling_on_ipv4_and_ipv6",
        ])
        .envs(
            [
                "HTTP_PROXY",
                "http_proxy",
                "HTTPS_PROXY",
                "https_proxy",
                "ALL_PROXY",
                "all_proxy",
            ]
            .map(|key| (key, &url)),
        )
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the child probe test");

    let deadline = Instant::now() + Duration::from_secs(15);
    let result = loop {
        let status = child.try_wait();
        match proxy.accept() {
            Ok(_) => break Err("the child connected to the test proxy".to_owned()),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => break Err(format!("check the test proxy listener: {error}")),
        }
        match status {
            Ok(Some(_)) => break Ok(()),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => break Err("the child probe test exceeded its deadline".to_owned()),
            Err(error) => break Err(format!("poll the child probe test: {error}")),
        }
    };
    if result.is_err() {
        child.kill().expect("stop the child probe test");
    }
    let output = child.wait_with_output().expect("reap the child probe test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if let Err(error) = result {
        panic!("{error}\n{stdout}\n{stderr}");
    }
    assert!(
        output.status.success() && stdout.contains("1 passed; 0 failed; 0 ignored"),
        "the child must pass its single probe test ({})\n{stdout}\n{stderr}",
        output.status
    );
}

#[test]
fn each_metadata_refusal_stops_before_the_next_request() {
    use MetadataError::*;

    for (name, version, expected, code) in [
        ("bad name", "{}", InvalidVersion, DOWN),
        ("bad name", VERSION, InvalidName, "OAH_WIKI_INDEX_USAGE"),
        ("demo:cloud", VERSION, CloudName, NOT_LOCAL),
    ] {
        let error = probe(name, &[ok(version)]).unwrap_err();
        assert_eq!(error, ProbeError::Metadata(expected));
        assert_eq!(error.code(), code);
    }

    for (listing, expected, code) in [
        (ok("not JSON"), InvalidJson, DOWN),
        (ok("{}"), InvalidTags, DOWN),
        (
            ok(r#"{"models":[]}"#),
            ModelMissing,
            "OAH_WIKI_INDEX_MODEL_MISSING",
        ),
        (
            ok(r#"{"models":[{"name":"demo/embed_v1:latest","remote_host":"other"}]}"#),
            ModelNotLocal,
            NOT_LOCAL,
        ),
        (
            ok(&json!({"models":[{"name":"demo/embed_v1:latest","size":1,
                "digest":DIGEST,"capabilities":["chat"]}]})
            .to_string()),
            NotEmbeddingModel,
            UNUSABLE,
        ),
    ] {
        let error = probe(NAME, &[ok(VERSION), listing]).unwrap_err();
        assert_eq!(error, ProbeError::Metadata(expected));
        assert_eq!(error.code(), code);
    }
}

fn embed(reply: Reply) -> Result<CheckedModel<'static>, ProbeError> {
    probe(NAME, &[ok(VERSION), tags("demo/embed_v1:latest"), reply])
}

#[test]
fn redirects_and_bad_statuses_stop_at_the_answering_step() {
    let redirect = || {
        Reply::HoldOpen(
            b"HTTP/1.1 307 Redirect\r\nLocation: /unexpected\r\nConnection: close\r\nContent-Length: 1\r\n\r\n"
                .to_vec(),
        )
    };
    let missing =
        || Reply::HoldOpen(b"HTTP/1.1 404 Not Found\r\nContent-Length: 1\r\n\r\n".to_vec());
    for (result, expected, code) in [
        (
            probe(NAME, &[redirect()]),
            ProbeError::HttpStatus(307),
            DOWN,
        ),
        (
            probe(NAME, &[ok(VERSION), missing()]),
            ProbeError::HttpStatus(404),
            DOWN,
        ),
        (embed(redirect()), ProbeError::EmbedStatus(307), UNUSABLE),
        (embed(missing()), ProbeError::EmbedStatus(404), UNUSABLE),
    ] {
        let error = result.unwrap_err();
        assert_eq!(error, expected);
        assert_eq!(error.code(), code);
    }
}

#[test]
fn embed_distinguishes_transport_and_bad_json_from_unusable_vectors() {
    use MetadataError::*;

    for raw in [
        b"".as_slice(),
        b"not an HTTP response\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\n{}",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nX\r\n",
    ] {
        let error = embed(Reply::Send(raw.to_vec())).unwrap_err();
        assert_eq!(error, ProbeError::Transport);
        assert_eq!(error.code(), DOWN);
    }
    for (body, expected, code) in [
        ("{", InvalidJson, DOWN),
        (r#"{"embeddings":[[NaN]]}"#, InvalidJson, DOWN),
        (r#"{"embeddings":[[]]}"#, InvalidEmbedding, UNUSABLE),
        (
            r#"{"embeddings":[[1]]}"#,
            DimensionMismatch {
                measured: 1,
                configured: 2,
            },
            UNUSABLE,
        ),
    ] {
        let error = embed(ok(body)).unwrap_err();
        assert_eq!(error, ProbeError::Metadata(expected));
        assert_eq!(error.code(), code);
    }
}

#[test]
fn both_budgets_expire_even_with_a_stalled_response_body() {
    let short = Duration::from_millis(250);
    let partial = b"HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\n{";
    for (timeouts, replies) in [
        (
            Timeouts {
                http: short,
                ..TIMEOUTS
            },
            vec![Reply::HoldOpen(Vec::new())],
        ),
        (
            Timeouts {
                http: short,
                ..TIMEOUTS
            },
            vec![ok(VERSION), Reply::HoldOpen(partial.to_vec())],
        ),
        (
            Timeouts {
                probe_embed: short,
                ..TIMEOUTS
            },
            vec![
                ok(VERSION),
                tags("demo/embed_v1:latest"),
                Reply::HoldOpen(partial.to_vec()),
            ],
        ),
    ] {
        let start = Instant::now();
        let error = exchange("127.0.0.1:0", NAME, timeouts, &replies).unwrap_err();
        assert_eq!(error, ProbeError::Timeout);
        assert_eq!(error.code(), DOWN);
        assert!(start.elapsed() < WAIT);
    }
}

#[test]
fn embed_completes_after_the_get_budget_would_expire() {
    let timeouts = Timeouts {
        http: Duration::from_millis(250),
        ..TIMEOUTS
    };
    let delayed_embed = Reply::SendAfter {
        delay: Duration::from_millis(600),
        bytes: ok_bytes(EMBED),
    };
    let checked = exchange(
        "127.0.0.1:0",
        NAME,
        timeouts,
        &[ok(VERSION), tags("demo/embed_v1:latest"), delayed_embed],
    )
    .expect("the embed reply fits its own budget");
    assert_eq!(checked.dimensions, 2);
}

#[test]
fn exactly_eight_mib_is_allowed_with_and_without_content_length() {
    const LIMIT: usize = 8_388_608;
    for declared in [true, false] {
        for size in [LIMIT, LIMIT + 1] {
            let mut bytes = b"HTTP/1.1 200 OK\r\nConnection: close\r\n".to_vec();
            if declared {
                write!(bytes, "Content-Length: {size}\r\n").unwrap();
            }
            bytes.extend_from_slice(b"\r\n");
            let end = bytes.len() + size;
            bytes.extend_from_slice(EMBED.as_bytes());
            bytes.resize(end, b' ');
            if size == LIMIT {
                assert_eq!(embed(Reply::Send(bytes)).unwrap().dimensions, 2);
            } else {
                let error = embed(Reply::HoldOpen(bytes)).unwrap_err();
                assert_eq!(error, ProbeError::TooLarge);
                assert_eq!(error.code(), DOWN);
            }
        }
    }
}
