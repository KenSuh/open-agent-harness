use oah_core::design_records::{GitRefReader, MAX_RECORD_BYTES};
use oah_core::paths::Env;
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub const AUTHORITY: &str = "refs/heads/authority";
pub const R1: &str = ".oah/designs/acme/booking/revisions/r1/revision.json";
pub const R3: &str = ".oah/designs/acme/booking/revisions/r3/revision.json";
pub const A2: &str = ".oah/designs/acme/booking/acceptances/a2.json";
pub const A7: &str = ".oah/designs/acme/booking/acceptances/a7.json";

pub struct Repo(tempfile::TempDir);

impl Repo {
    pub fn new() -> Self {
        let repo = Self(tempfile::tempdir().unwrap());
        repo.git(&["init", "-q", "--template=", "--object-format=sha1"], &[]);
        repo
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    pub fn git(&self, args: &[&str], input: &[u8]) -> String {
        let mut cmd = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                cmd.env_remove(name);
            }
        }
        let mut child = cmd
            .current_dir(self.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args([
                "-c",
                "user.name=Design Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }

    pub fn blob(&self, bytes: &[u8]) -> String {
        self.git(&["hash-object", "-w", "--stdin"], bytes)
    }

    pub fn stage(&self, path: impl AsRef<[u8]>, mode: &str, oid: &str) {
        let mut line = format!("{mode} {oid}\t").into_bytes();
        line.extend_from_slice(path.as_ref());
        line.push(0);
        self.git(&["update-index", "-z", "--index-info"], &line);
    }

    pub fn file(&self, path: &str, bytes: &[u8]) {
        self.stage(path, "100644", &self.blob(bytes));
    }

    pub fn commit(&self) -> String {
        let tree = self.git(&["write-tree"], &[]);
        self.git(&["commit-tree", &tree, "-m", "Design records"], &[])
    }

    pub fn point(&self, reference: &str, oid: &str) {
        self.git(&["update-ref", reference, oid], &[]);
    }

    pub fn reader(&self, reference: &str) -> GitRefReader {
        GitRefReader::open(&Env::from_process().unwrap(), self.path(), reference).unwrap()
    }

    pub fn write_worktree_file(&self, path: &str, bytes: &[u8]) {
        let file = self.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    }
}

pub fn add_booking(repo: &Repo) {
    let records: serde_json::Map<String, Value> =
        serde_json::from_str(include_str!("booking.json")).unwrap();
    for (path, record) in records {
        repo.file(&path, &serde_json::to_vec(&record).unwrap());
    }
}

pub fn bad_histories(repo: &Repo, gitlink: &str, oversized: &str) -> [String; 2] {
    let link = repo.blob(b"elsewhere");
    repo.stage(R1, "100644", oversized);
    repo.stage(R3, "120000", &link);
    let revisions = repo.commit();
    add_booking(repo);
    repo.stage(A2, "100644", oversized);
    repo.stage(A7, "160000", gitlink);
    [revisions, repo.commit()]
}

pub fn large_blobs(repo: &Repo) -> [String; 2] {
    let mut bytes = vec![b'x'; MAX_RECORD_BYTES];
    let exact = repo.blob(&bytes);
    bytes.push(b'y');
    [exact, repo.blob(&bytes)]
}
