use super::{Env, Temp, canonical_folder, fs, git, json, probe::private_base};
use oah_core::fsx::Fingerprint;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) const WIKI: &str = "docs/wiki";
pub(super) const NOTES: usize = 21;
pub(super) const QUERY: &str = "  launch  budget  ";
const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(super) const MODEL: &str = "bge-m3:latest";
const SALT: &str = "0123456789abcdef";

pub(super) struct Fixture {
    pub(super) area: Temp,
    pub(super) env: Env,
    pub(super) root: PathBuf,
    pub(super) oah: PathBuf,
    pub(super) program: PathBuf,
    pub(super) commit: String,
    pub(super) port: u16,
}

impl Fixture {
    pub(super) fn new(label: &str, port: u16) -> Self {
        let tmp = canonical_folder(&std::env::temp_dir()).unwrap();
        let area = Temp(tmp.join(format!("oah-search-{}-{label}", std::process::id())));
        fs::create_dir(&area.0).unwrap();
        let home = area.0.join("home");
        let oah = home.join(".oah");
        let root = area.0.join("tree");
        let local = area.0.join("local");
        let scratch = if cfg!(windows) {
            local.join("oah/scratch")
        } else {
            home.join("Library/Caches/oah/scratch")
        };
        for dir in [&oah, &root, &scratch] {
            fs::create_dir_all(dir).unwrap();
        }
        private_base(&scratch);
        #[cfg(windows)]
        private_base(&oah);
        let mut env = Env::new(&area.0).unwrap();
        for key in [
            "PATH",
            "SYSTEMROOT",
            "SYSTEMDRIVE",
            "WINDIR",
            "PATHEXT",
            "OS",
        ] {
            if let Some(value) = std::env::var_os(key) {
                env.set(key, value);
            }
        }
        let env = env
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("LOCALAPPDATA", &local)
            .with("OAH_HOME", &oah)
            .with("OAH_SCRATCH_DIR", &scratch)
            .with("OAH_STATE_DIR", area.0.join("unused-machine-state"))
            .with("GIT_CEILING_DIRECTORIES", &area.0)
            .with("GBRAIN_QUERY_FORBIDDEN", "ambient marker")
            .with("HTTP_PROXY", "http://127.0.0.1:1");
        git(&root, &["init", "-q", "--object-format=sha1"]);
        git(&root, &["config", "core.autocrlf", "false"]);
        fs::create_dir_all(root.join(WIKI)).unwrap();
        fs::create_dir(root.join(".oah")).unwrap();
        for i in 0..NOTES {
            fs::write(root.join(note(i)), indexed(i)).unwrap();
        }
        git(&root, &["add", "--", WIKI]);
        git(&root, &["commit", "-qm", "indexed notes"]);
        let commit = git(&root, &["rev-parse", "HEAD"]);
        fs::write(
            root.join(format!("{WIKI}/working.md")),
            "# Working note\n\n## Current\nLaunch budget is in the draft.\n",
        )
        .unwrap();
        let program = area
            .0
            .join(format!("gbrain{}", std::env::consts::EXE_SUFFIX));
        let source = area.0.join("query-tool.rs");
        fs::write(&source, FAKE).unwrap();
        let output = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .arg(source)
            .arg("-o")
            .arg(&program)
            .output()
            .unwrap();
        assert!(output.status.success(), "query tool compile: {output:?}");
        let fixture = Self {
            area,
            env,
            root,
            oah,
            program,
            commit,
            port,
        };
        fixture.configure("");
        fixture
    }

    pub(super) fn configure(&self, model: &str) {
        fs::write(
            self.root.join(".oah/config.toml"),
            format!(
                "[wiki]\ndir = '{WIKI}'\n[project_tools.wiki_index]\nembedding_model = {}\n",
                json!(model)
            ),
        )
        .unwrap();
        fs::write(
            self.oah.join("settings.toml"),
            format!(
                "[wiki_index]\ngbrain = {}\nollama_port = {}\n",
                json!(self.program),
                self.port
            ),
        )
        .unwrap();
    }

    pub(super) fn request(&self, model: &str) -> Value {
        json!({"wiki_dir": WIKI, "exclude": [], "model": model, "query": QUERY,
            "device": {"gbrain": self.program, "bun_entry": "", "ollama_port": self.port}})
    }

    pub(super) fn index(&self, id: &str) -> PathBuf {
        self.oah.join("state/wiki-index").join(id)
    }

    pub(super) fn seed(&self, id: &str) -> PathBuf {
        let index = self.index(id);
        let generation = index.join("generations/g-fixture");
        let mirror = generation.join("mirror");
        let config_dir = generation.join("home/.gbrain");
        let database = config_dir.join("brain.pglite");
        for dir in [
            &mirror,
            &database,
            &generation.join("work"),
            &generation.join("tmp"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        #[cfg(target_os = "macos")]
        for dir in [
            index.parent().unwrap(),
            &index,
            generation.parent().unwrap(),
            &generation,
            &mirror,
            &generation.join("home"),
            &generation.join("work"),
            &generation.join("tmp"),
        ] {
            private_base(dir);
        }
        #[cfg(windows)]
        for dir in [generation.parent().unwrap(), &generation.join("tmp")] {
            private_base(dir);
        }
        fs::write(generation.join("gitconfig"), b"[gc]\n  auto = 0\n").unwrap();
        fs::write(index.join("query.lock"), b"").unwrap();
        let mut entries = Vec::new();
        let mut bytes = 0;
        let mut source_digest = format!("oah-wiki-index 1\n{WIKI}\n");
        let mut rows = vec![json!({"slug": "not-in-this-index", "text": "Discard this row"})];
        for i in 0..NOTES {
            let path = note(i);
            let text = indexed(i);
            let oid = git(&self.root, &["rev-parse", &format!("HEAD:{path}")]);
            let name = mirror_name(&path);
            source_digest.push_str(&format!("{oid} {path}\n"));
            fs::write(mirror.join(format!("{name}.md")), &text).unwrap();
            bytes += text.len();
            entries.push(json!({"id": name, "path": path, "oid": oid, "size": text.len()}));
            rows.push(json!({"slug": format!("oah-wiki/{name}"), "chunk_text": passage(i), "evidence": "high_vector_match", "score": 0.92}));
        }
        let digest = Fingerprint::of(source_digest.as_bytes()).to_hex();
        write_record(
            &generation.join("manifest.json"),
            json!({
                "schema": 1, "rule": 1, "digest": digest, "salt": SALT, "mirror_commit": "1".repeat(40),
                "source": {"worktree": self.root, "commit": self.commit, "wiki_dir": WIKI, "exclude": [], "object_format": "sha1"},
                "entries": entries,
            }),
        );
        write_record(
            &index.join("current.json"),
            json!({
                "schema": 1, "rule": 1, "generation": "g-fixture", "fingerprint": "fixture", "worktree": self.root,
                "commit": self.commit, "wiki_dir": WIKI, "exclude": [], "manifest_digest": digest, "files": NOTES, "bytes": bytes,
                "model": {"name": MODEL, "resolved": MODEL, "digest": DIGEST, "dimensions": 3},
            }),
        );
        write_record(
            &index.join("pending.json"),
            json!({"schema": 1, "generation": "g-next", "fingerprint": "pending"}),
        );
        fs::write(
            config_dir.join("config.json"),
            json!({"engine": "pglite", "database_path": database,
            "embedding_model": format!("ollama:{MODEL}"), "embedding_dimensions": 3})
            .to_string(),
        )
        .unwrap();
        fs::write(
            config_dir.join("reply.json"),
            json!({"results": rows, "degraded": []}).to_string(),
        )
        .unwrap();
        generation
    }
}

fn write_record(path: &Path, content: Value) {
    fs::write(path, content.to_string()).unwrap();
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o400)).unwrap();
    }
}

pub(super) fn note(i: usize) -> String {
    format!("{WIKI}/note-{i:02}.md")
}
pub(super) fn passage(i: usize) -> String {
    format!("Archived direction {i:02}.")
}
fn indexed(i: usize) -> String {
    format!("# Indexed note {i:02}\n\n## Context\n{}\n", passage(i))
}
pub(super) fn mirror_name(path: &str) -> String {
    format!(
        "w{}",
        &Fingerprint::of(format!("{SALT}\0{path}").as_bytes()).to_hex()[..24]
    )
}

const FAKE: &str = r#"
use std::{env, fs, io::Read, net::TcpStream, path::PathBuf, time::Duration};

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    assert_eq!(args, ["query", "launch budget", "--json", "--source-id", "oah-wiki", "--no-expand",
        "--limit", "50", "--autocut", "false", "--token-budget", "100000", "--snippet-chars", "400"]);
    let home = PathBuf::from(env::var_os("GBRAIN_HOME").unwrap());
    assert_eq!(env::var_os("HOME").unwrap(), home.as_os_str());
    assert!(env::var_os("GBRAIN_QUERY_FORBIDDEN").is_none());
    assert!(env::var_os("HTTP_PROXY").is_none());
    assert_eq!(env::var("GBRAIN_SKIP_STARTUP_HOOKS").unwrap(), "1");
    assert!(env::var("OLLAMA_BASE_URL").unwrap().starts_with("http://127.0.0.1:"));
    let config = home.join(".gbrain");
    if let Ok(address) = fs::read_to_string(config.join("rendezvous")) {
        let mut stream = TcpStream::connect(address.trim()).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        stream.read_exact(&mut [0]).unwrap();
    }
    print!("{}", fs::read_to_string(config.join("reply.json")).unwrap());
}
"#;
