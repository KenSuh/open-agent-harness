use caseless::default_case_fold_str;
use oah_core::config::{Portable, portable_problem};
use oah_core::fsx::Fingerprint;
use sha2::{Digest, Sha256};

pub(super) const RULE: u64 = 1;
pub(super) const MAX_EXCLUDES: usize = 100;

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) max_files: usize,
    pub(crate) max_path_bytes: usize,
    pub(crate) max_file_bytes: u64,
    pub(crate) max_total_bytes: u64,
}

pub(super) fn lower_hex(value: &str, width: usize) -> bool {
    value.len() == width
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn git_format(oid: &str) -> Option<&'static str> {
    match oid.len() {
        40 if lower_hex(oid, 40) => Some("sha1"),
        64 if lower_hex(oid, 64) => Some("sha256"),
        _ => None,
    }
}

pub(super) fn mirror_id(salt: &str, path: &str) -> String {
    let digest = Fingerprint::of(format!("{salt}\0{path}").as_bytes()).to_hex();
    format!("w{}", &digest[..24])
}

pub(super) fn valid_glob(glob: &str) -> bool {
    glob.len() <= 512 && portable_problem(glob, Portable::Glob).is_none()
}

fn folder_reason(part: &str) -> Option<&'static str> {
    match default_case_fold_str(part).as_str() {
        "raw" => Some("raw"),
        "templates" => Some("template"),
        "archive" | "archives" => Some("archive"),
        _ => None,
    }
}

pub(super) fn valid_wiki_dir(dir: &str) -> bool {
    !dir.starts_with(['-', ':'])
        && !matches!(dir.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', ..])
        && dir.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !unsafe_name(part)
                && folder_reason(part).is_none()
        })
}

pub(super) fn unsafe_name(part: &str) -> bool {
    part.bytes().any(|b| b.is_ascii_control() || b == b'\\')
}

pub(super) fn note_skip(parts: &[&str]) -> Option<&'static str> {
    let (name, folders) = parts.split_last()?;
    if parts
        .iter()
        .any(|part| part.is_empty() || unsafe_name(part))
    {
        return Some("unsafe_name");
    }
    if parts.iter().any(|part| part.starts_with('.')) {
        return Some("hidden");
    }
    if let Some(reason) = folders.iter().find_map(|part| folder_reason(part)) {
        return Some(reason);
    }
    let name = default_case_fold_str(name);
    if !name.ends_with(".md") {
        return Some("attachment");
    }
    if name.starts_with("log_archive_") || name.starts_with("index_archive_") {
        return Some("archive");
    }
    if folders.is_empty() && matches!(name.as_str(), "index.md" | "log.md") {
        return Some("navigation");
    }
    None
}

pub(super) struct SourceDigest(Sha256);

impl SourceDigest {
    pub(super) fn new(wiki_dir: &str) -> Self {
        let mut hash = Sha256::new();
        hash.update(format!("oah-wiki-index {RULE}\n{wiki_dir}\n"));
        Self(hash)
    }

    pub(super) fn push(&mut self, oid: &str, path: &str) {
        self.0.update(oid);
        self.0.update(b" ");
        self.0.update(path);
        self.0.update(b"\n");
    }

    pub(super) fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}
