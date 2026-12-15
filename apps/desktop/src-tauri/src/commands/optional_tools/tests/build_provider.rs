use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write as _};
use std::net::{Ipv4Addr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, thread};

const SOURCE: &str = "oah-wiki";

fn json_string(value: &str) -> String {
    let mut json = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' | '\\' => {
                json.push('\\');
                json.push(ch);
            }
            '\0'..='\u{1f}' => write!(json, "\\u{:04x}", u32::from(ch)).unwrap(),
            _ => json.push(ch),
        }
    }
    json.push('"');
    json
}

fn embed(chunk: &str) {
    let url = env::var("OLLAMA_BASE_URL").unwrap();
    let port = url
        .strip_prefix("http://127.0.0.1:")
        .unwrap()
        .strip_suffix("/v1")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let timeout = Duration::from_secs(2);
    let mut stream =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), timeout).unwrap();
    stream.set_read_timeout(Some(timeout)).unwrap();
    stream.set_write_timeout(Some(timeout)).unwrap();
    let body = format!(r#"{{"model":"bge-m3","input":[{}]}}"#, json_string(chunk));
    write!(
        stream,
        "POST /v1/embeddings HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert_eq!(body, r#"{"data":[{"embedding":[0.125,0.25,0.5]}]}"#);
}

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let home = PathBuf::from(env::var_os("GBRAIN_HOME").unwrap());
    assert_eq!(env::var_os("HOME").unwrap(), home.as_os_str());
    for key in ["OPENAI_API_KEY", "HTTP_PROXY", "GIT_DIR"] {
        assert!(env::var_os(key).is_none(), "unexpected ambient {key}");
    }
    let generation = home.parent().unwrap();
    let brain = home.join(".gbrain");
    let database = brain.join("brain.pglite");
    let slug = database.join("slug");
    let chunk = database.join("chunk");
    let embedded = database.join("embedded");
    if args[0] == "query" {
        assert_eq!(args[1], "signed release checklist");
        assert!(embedded.is_file());
        println!(
            r#"{{"results":[{{"slug":{},"text":{}}}],"degraded":[]}}"#,
            json_string(&fs::read_to_string(&slug).unwrap()),
            json_string(fs::read_to_string(&chunk).unwrap().trim())
        );
        return;
    }

    assert_eq!(env::current_dir().unwrap(), generation.join("work"));
    let tmp = PathBuf::from(env::var_os("TMPDIR").unwrap());
    assert_eq!(tmp.parent().unwrap(), generation.join("tmp"));
    assert_eq!(
        PathBuf::from(env::var_os("GIT_CONFIG_GLOBAL").unwrap()),
        generation.join("gitconfig")
    );

    if args[0] == "--version" {
        let gate = env::current_exe().unwrap().with_file_name("version-gate");
        if gate.exists() {
            fs::write(gate.with_extension("ready"), b"").unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            while gate.exists() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    writeln!(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open("calls.log")
            .unwrap(),
        "{args:?}"
    )
    .unwrap();

    let mirror = generation.join("mirror");
    match args.as_slice() {
        [
            "init",
            "--pglite",
            "--non-interactive",
            "--no-git",
            "--skip-embed-check",
            "--embedding-model",
            model,
            "--embedding-dimensions",
            dimensions,
            "--search-mode",
            "conservative",
        ] => {
            fs::create_dir(&brain).unwrap();
            fs::create_dir(&database).unwrap();
            fs::write(
                brain.join("config.json"),
                format!(
                    r#"{{"engine":"pglite","database_path":{},"embedding_model":{},"embedding_dimensions":{}}}"#,
                    json_string(database.to_str().unwrap()),
                    json_string(model),
                    json_string(dimensions)
                ),
            )
            .unwrap();
        }
        [
            "sources",
            "add",
            SOURCE,
            "--path",
            path,
            "--name",
            SOURCE,
            "--json",
        ] => {
            assert_eq!(Path::new(path), mirror);
            fs::write(brain.join("source-added"), b"").unwrap();
        }
        ["sources", action @ ("mirror-readonly" | "default"), SOURCE] => {
            assert!(brain.join("source-added").is_file());
            fs::write(brain.join(action), b"").unwrap();
        }
        [
            "sync",
            "--source",
            SOURCE,
            "--no-pull",
            "--json",
            "--no-hard-deadline",
        ] => {
            assert!(brain.join("mirror-readonly").is_file());
            assert!(brain.join("default").is_file());
            let mut notes = fs::read_dir(&mirror)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "md"));
            let note = notes.next().unwrap();
            assert!(notes.next().is_none());
            fs::write(
                &slug,
                format!("wiki/{}", note.file_stem().unwrap().to_str().unwrap()),
            )
            .unwrap();
            fs::copy(note, &chunk).unwrap();
            let commit = Command::new("git")
                .arg("-C")
                .arg(&mirror)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            assert!(commit.status.success(), "{commit:?}");
            let commit = String::from_utf8(commit.stdout).unwrap();
            println!("gbrain fixture: sync complete");
            println!(
                r#"{{"sources":[{{"watermark":{{"indexed_through":{{"commit":{}}}}}}}]}}"#,
                json_string(commit.trim())
            );
        }
        ["embed", "--stale", "--source", SOURCE, "--json"] => {
            let stale = !embedded.is_file();
            if stale {
                embed(fs::read_to_string(&chunk).unwrap().trim());
                fs::write(&embedded, b"").unwrap();
            }
            println!(r#"{{"embedded":{},"failures":0}}"#, u8::from(stale));
        }
        ["stats", "--json"] => {
            let pages = u8::from(slug.is_file());
            let chunks = u8::from(chunk.is_file());
            let embedded = u8::from(embedded.is_file());
            println!(
                r#"{{"page_count":{pages},"chunk_count":{chunks},"embedded_count":{embedded}}}"#
            );
        }
        ["list", "--json", "--limit", limit] => {
            assert!(limit.parse::<usize>().unwrap() > 0);
            println!(
                r#"[{{"slug":{}}}]"#,
                json_string(&fs::read_to_string(&slug).unwrap())
            );
        }
        ["--version"] => println!("  gbrain   0.0.0-fixture  \nsecond line of output"),
        _ => panic!("unknown gbrain invocation: {args:?}"),
    }
}
