mod frozen;

use super::{
    Failure, absolute, casefold,
    inputs::{self, Case, Oracle, Variant},
    resolved, slash,
    snapshot::{Entry, Tree, git_metadata, read_bounded},
};
use crate::{
    intent::python_repr,
    paths::Env,
    proc::resolve::{self, Resolution, Rule},
    review::json::sha256_hex,
};
use memchr::memmem;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub(super) const NORMALIZATION: &str = "utf-lf-rstrip-trim-blank/1";
pub(super) const CHANNELS: &[&str] = &[
    "git-blob",
    "working-file",
    "prompt",
    "argument",
    "environment",
    "reference",
    "config",
];
const RUNTIME: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TMP",
    "TEMP",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
];

pub(super) fn runtime(env: &Env) -> Result<Env, Failure> {
    let mut clean = Env::new(env.cwd()).map_err(|_| refusal("environment", true))?;
    for (key, value) in env.vars() {
        let key = key.to_string_lossy().to_ascii_uppercase();
        if RUNTIME.contains(&key.as_str()) {
            if value.to_str().is_none_or(|value| value.contains('\0')) {
                return Err(refusal("environment", true));
            }
            clean.set(key, value);
        }
    }
    Ok(clean)
}

fn normalize(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut output = String::new();
    let mut blanks = 0;
    for line in text.split('\n') {
        let line = line
            .trim_end_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c));
        if line.is_empty() {
            blanks += 1;
        } else {
            if !output.is_empty() {
                output.extend(std::iter::repeat_n('\n', blanks + 1));
            }
            output.push_str(line);
            blanks = 0;
        }
    }
    output
}

fn utf16(
    data: &[u8],
    little: bool,
) -> impl Iterator<Item = Result<char, std::char::DecodeUtf16Error>> + '_ {
    char::decode_utf16(data.chunks_exact(2).map(move |pair| {
        if little {
            u16::from_le_bytes([pair[0], pair[1]])
        } else {
            u16::from_be_bytes([pair[0], pair[1]])
        }
    }))
}

fn encodings(data: &[u8]) -> (Option<bool>, Vec<bool>) {
    if data.starts_with(&[0xff, 0xfe]) {
        (Some(true), vec![true])
    } else if data.starts_with(&[0xfe, 0xff]) {
        (Some(false), vec![false])
    } else {
        (None, vec![true, false])
    }
}

fn normal_forms(data: &[u8]) -> BTreeSet<String> {
    let mut forms = BTreeSet::new();
    if let Ok(text) = inputs::utf8(data) {
        forms.insert(normalize(text));
    }
    if data.len().is_multiple_of(2) {
        let (marked, ordering) = encodings(data);
        let body = if marked.is_some() { &data[2..] } else { data };
        for little in ordering {
            if let Ok(text) = utf16(body, little).collect::<Result<String, _>>() {
                forms.insert(normalize(&text));
            }
        }
    }
    forms
}

pub(super) struct OracleFingerprints {
    pub hashes: BTreeSet<String>,
    blocks: BTreeSet<String>,
}

impl OracleFingerprints {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let forms = normal_forms(bytes);
        let hashes = std::iter::once(sha256_hex(bytes))
            .chain(forms.iter().map(|text| sha256_hex(text.as_bytes())))
            .collect();
        let blocks = if forms.iter().any(|text| text.len() < 64) {
            BTreeSet::new()
        } else {
            forms
        };
        Self { hashes, blocks }
    }

    pub fn blocks(&self) -> Vec<Value> {
        self.blocks.iter().map(|block| json!({
            "length": block.len(),
            "rolling": block.bytes().fold(0u64, |acc, byte| acc.wrapping_mul(257).wrapping_add(u64::from(byte))),
            "sha256": sha256_hex(block.as_bytes()),
        })).collect()
    }
}

fn path_text(value: &str) -> String {
    let normal = normalize(value).replace('\\', "/");
    if cfg!(windows) {
        casefold(&normal)
    } else {
        normal
    }
}

#[derive(Default)]
pub(super) struct Grader {
    paths: Vec<(String, Value)>,
    folders: BTreeSet<PathBuf>,
    hashes: BTreeSet<String>,
    blocks: BTreeSet<String>,
    frozen: frozen::Fingerprints,
    passes: RefCell<BTreeSet<String>>,
}

impl Grader {
    pub fn from_frozen(
        data: &Value,
        hashes: BTreeSet<String>,
        blocks: Vec<Value>,
    ) -> Result<Self, Failure> {
        Ok(Self {
            hashes,
            frozen: frozen::Fingerprints::load(data, blocks)?,
            ..Self::default()
        })
    }

    pub fn new(paths: &[PathBuf], oracles: &[Oracle], cwd: &Path) -> Self {
        let mut result = Self::default();
        for (path, oracle) in paths.iter().zip(oracles) {
            let fingerprints = OracleFingerprints::from_bytes(&oracle.bytes);
            result.hashes.extend(fingerprints.hashes);
            result.blocks.extend(fingerprints.blocks);
            for alias in [path.clone(), cwd.join(path), oracle.path.clone()] {
                result.add_path(&alias, false);
            }
            if let Some(folder) = oracle.path.parent() {
                result.add_path(folder, true);
                result.folders.insert(folder.to_path_buf());
            }
        }
        result
    }

    fn add_path(&mut self, path: &Path, folder: bool) {
        let raw = path_text(&path.components().collect::<PathBuf>().to_string_lossy());
        let mut item = json!({
            "length": raw.len(),
            "separator": raw.find('/').map_or(-1, |value| value as i64),
            "sha256": sha256_hex(raw.as_bytes()),
        });
        if folder {
            item["folder"] = json!(true);
            item["ancestors"] = json!(
                path.ancestors()
                    .map(|ancestor| sha256_hex(path_text(&ancestor.to_string_lossy()).as_bytes()))
                    .collect::<Vec<_>>()
            );
        }
        if let Some((_, old)) = self.paths.iter_mut().find(|(key, _)| *key == raw) {
            *old = item;
        } else {
            self.paths.push((raw, item));
        }
    }

    pub fn path_checks(&self) -> Vec<&Value> {
        self.paths.iter().map(|(_, value)| value).collect()
    }

    pub fn separate(&self, path: &Path) -> Result<(), Failure> {
        if self.frozen.overlaps(path)
            || self
                .folders
                .iter()
                .any(|folder| super::contains(folder, path) || super::contains(path, folder))
        {
            return Err(Failure::new(
                "OAH_EVAL_ORACLE_FOLDER",
                "a grader-only folder overlaps a case or workspace; move oracles to a separate folder disjoint from every case and workspace, then preregister again",
            ));
        }
        Ok(())
    }

    fn path_match(&self, data: &[u8]) -> bool {
        let slash = data
            .iter()
            .map(|&byte| if byte == b'\\' { b'/' } else { byte })
            .collect::<Vec<_>>();
        let folded;
        let scan = if cfg!(windows) {
            folded = casefold(&String::from_utf8_lossy(&slash));
            folded.as_bytes()
        } else {
            &slash
        };
        self.paths
            .iter()
            .any(|(path, _)| memmem::find(scan, path.as_bytes()).is_some())
            || self.frozen.path_match(scan)
    }

    fn match_text(&self, text: &str, whole: bool) -> Result<bool, Failure> {
        let normal = normalize(text);
        let bytes = normal.as_bytes();
        Ok((whole && self.hashes.contains(&sha256_hex(bytes)))
            || self
                .blocks
                .iter()
                .any(|block| memmem::find(bytes, block.as_bytes()).is_some())
            || self.path_match(bytes)
            || self.frozen.block_match(bytes)?)
    }

    pub(super) fn scan(&self, channel: &str, data: &[u8]) -> Result<(), Failure> {
        let digest = sha256_hex(data);
        if self.passes.borrow().contains(&digest) {
            return Ok(());
        }
        if self.hashes.contains(&digest) {
            return Err(refusal(channel, false));
        }
        if let Ok(text) = inputs::utf8(data) {
            if self.match_text(text, true)? {
                return Err(refusal(channel, false));
            }
        } else {
            for part in data.utf8_chunks() {
                if self.match_text(part.valid(), false)? {
                    return Err(refusal(channel, false));
                }
            }
        }
        let (marked, mut ordering) = encodings(data);
        if marked.is_none() && self.hashes.is_empty() && self.paths.is_empty() {
            ordering.clear();
        }
        let bytes = if marked.is_some() { &data[2..] } else { data };
        for (offset, little) in ordering.iter().copied().map(|little| (0, little)).chain(
            ordering
                .iter()
                .copied()
                .filter(|_| marked.is_none() && !bytes.is_empty())
                .map(|little| (1, little)),
        ) {
            let mut region = String::new();
            let mut whole = offset == 0 && data.len().is_multiple_of(2);
            for unit in utf16(&bytes[offset..], little) {
                match unit {
                    Ok(c) => region.push(c),
                    Err(_) if marked.is_some() => return Err(refusal(channel, true)),
                    Err(_) => {
                        if self.match_text(&region, false)? {
                            return Err(refusal(channel, false));
                        }
                        region.clear();
                        whole = false;
                    }
                }
            }
            if marked.is_some() && !whole {
                return Err(refusal(channel, true));
            }
            if self.match_text(&region, whole)? {
                return Err(refusal(channel, false));
            }
        }
        if self.path_match(data) {
            return Err(refusal(channel, false));
        }
        if self.passes.borrow().len() < 4096 {
            self.passes.borrow_mut().insert(digest);
        }
        Ok(())
    }
}

pub(super) fn refusal(channel: &str, unchecked: bool) -> Failure {
    channel_error(
        channel,
        if unchecked {
            "cannot be checked"
        } else {
            "exposes an oracle or an existing external path"
        },
        unchecked,
    )
}

fn channel_error(channel: &str, reason: &str, unchecked: bool) -> Failure {
    let code = if unchecked {
        "OAH_EVAL_CHANNEL_UNCHECKED"
    } else {
        "OAH_EVAL_ISOLATION"
    };
    Failure::new(
        code,
        format!(
            "variant channel {channel} {reason}; remove the reference or supply readable literal files and TOML/JSON configs, then preregister and run again. No variant was started"
        ),
    )
}

fn isolation(case: &Case, problems: &[String]) -> Failure {
    Failure::new(
        "OAH_EVAL_ISOLATION",
        format!(
            "the workspace for case {} is not isolated: {}. No variant was started. Remove these from the case folder or its snapshot, then run again.",
            case.id,
            problems.join("; ")
        ),
    )
}

fn foreign_drive(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || value.starts_with("\\\\")
}

pub(super) fn history(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"PACK\0\0\0\x02")
        || bytes.starts_with(b"PACK\0\0\0\x03")
        || bytes.starts_with(b"# v2 git bundle\n")
        || bytes.starts_with(b"# v3 git bundle\n")
    {
        return true;
    }
    let mut inflater = flate2::read::ZlibDecoder::new(&bytes[..bytes.len().min(128)]);
    let mut decoded = [0u8; 64];
    let Ok(length) = inflater.read(&mut decoded) else {
        return false;
    };
    let Some((kind, size)) = decoded[..length]
        .split(|&byte| byte == 0)
        .next()
        .and_then(|header| {
            header
                .iter()
                .position(|&byte| byte == b' ')
                .map(|space| header.split_at(space))
        })
    else {
        return false;
    };
    decoded[..length].contains(&0)
        && matches!(kind, b"commit" | b"tree" | b"blob" | b"tag")
        && size.len() > 1
        && size[1..].iter().all(u8::is_ascii_digit)
}

pub(super) fn history_refusal(channel: &str) -> Failure {
    channel_error(channel, "contains a Git history container", false)
}

fn pattern(glob: &str) -> Option<regex::Regex> {
    let mut regex = String::from("(?s)\\A");
    let mut chars = glob.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => regex.push_str(".*"),
            '?' => regex.push('.'),
            '[' => {
                let copy = chars.clone();
                let negated = chars.next_if_eq(&'!').is_some();
                let mut set = String::new();
                if chars.next_if_eq(&']').is_some() {
                    set.push_str("\\]");
                }
                while let Some(&part) = chars.peek() {
                    if part == ']' {
                        break;
                    }
                    chars.next();
                    if part != '-' && regex::escape(&part.to_string()) != part.to_string() {
                        set.push('\\');
                    }
                    set.push(part);
                }
                if chars.next_if_eq(&']').is_some() && !set.is_empty() {
                    regex.push('[');
                    if negated {
                        regex.push('^');
                    }
                    regex.push_str(&set);
                    regex.push(']');
                } else {
                    chars = copy;
                    regex.push_str("\\[");
                }
            }
            _ => regex.push_str(&regex::escape(&c.to_string())),
        }
    }
    regex.push_str("\\z");
    regex::Regex::new(&regex).ok()
}

pub(super) struct CaseChannels {
    pub prompt: Vec<u8>,
    pub requirement: String,
    pub inputs: Tree,
    pub snapshot: Tree,
}

impl CaseChannels {
    pub fn load(case: &Case, snapshot: Tree) -> Result<Self, Failure> {
        let file = |path: &Path| {
            fs::File::open(path)
                .and_then(read_bounded)
                .map_err(|_| refusal("working-file", true))
        };
        let raw = fs::File::open(&case.prompt)
            .and_then(read_bounded)
            .map_err(|_| prompt_error())?;
        let prompt = inputs::utf8(&raw)
            .map_err(|_| prompt_error())?
            .as_bytes()
            .to_vec();
        let requirement = case
            .requirement
            .extension()
            .map_or("requirement".to_owned(), |ext| {
                format!("requirement.{}", ext.to_string_lossy())
            });
        let mut channels = Self {
            prompt,
            requirement,
            inputs: Tree::new(),
            snapshot,
        };
        channels.inputs.insert(
            channels.requirement.clone(),
            Entry::File(file(&case.requirement)?, false),
        );
        channels.inputs.insert("inputs".into(), Entry::Directory);
        channels.inputs.insert("output".into(), Entry::Directory);
        channels.inputs.insert("repo".into(), Entry::Directory);
        fn walk(folder: &Path, base: &Path, out: &mut Tree, total: &mut usize) -> io::Result<()> {
            for path in inputs::sorted_paths(folder)? {
                let name = format!(
                    "inputs/{}",
                    slash(path.strip_prefix(base).expect("input is under base"))
                );
                let meta = path.symlink_metadata()?;
                if inputs::linked(&meta) {
                    out.insert(
                        name,
                        Entry::Link(
                            fs::read_link(path)?
                                .into_os_string()
                                .into_string()
                                .map_err(|_| io::Error::other("input link is not UTF-8"))?,
                        ),
                    );
                } else if meta.is_dir() {
                    out.insert(name, Entry::Directory);
                    walk(&path, base, out, total)?;
                } else if meta.is_file() {
                    let bytes = read_bounded(fs::File::open(path)?)?;
                    *total += bytes.len();
                    if *total > 256 << 20 {
                        return Err(io::Error::other("inputs exceed the scan limit"));
                    }
                    out.insert(name, Entry::File(bytes, false));
                } else {
                    return Err(io::Error::other("input is not a regular file"));
                }
            }
            Ok(())
        }
        let mut total = 0;
        walk(&case.inputs, &case.inputs, &mut channels.inputs, &mut total)
            .map_err(|_| refusal("working-file", true))?;
        let snapshot_digest =
            inputs::file_digest(&case.snapshot).map_err(|_| refusal("working-file", true))?;
        channels.check_structure(case, &snapshot_digest)?;
        Ok(channels)
    }

    fn check_structure(&self, case: &Case, snapshot_digest: &str) -> Result<(), Failure> {
        let patterns = case
            .forbidden
            .iter()
            .map(|item| pattern(item).map(|compiled| (item, compiled)))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| refusal("working-file", true))?;
        let mut problems = Vec::new();
        let name = |shown: &str, relative: &str, problems: &mut Vec<String>| {
            for (glob, pattern) in &patterns {
                if pattern.is_match(relative)
                    || pattern.is_match(relative.rsplit('/').next().unwrap_or(relative))
                {
                    problems.push(format!(
                        "{shown} matches the forbidden pattern {}",
                        python_repr(glob)
                    ));
                }
            }
        };
        let content = |shown: &str, bytes: &[u8], problems: &mut Vec<String>| {
            if sha256_hex(bytes) == snapshot_digest
                || normal_forms(bytes)
                    .iter()
                    .any(|text| sha256_hex(text.as_bytes()) == snapshot_digest)
            {
                problems.push(format!(
                    "a copy of the snapshot file, which holds the original history, at {shown}"
                ));
            }
        };
        content("prompt", &self.prompt, &mut problems);
        name(
            "prompt",
            &slash(
                case.prompt
                    .strip_prefix(&case.folder)
                    .expect("prompt is inside case"),
            ),
            &mut problems,
        );
        for (relative, entry) in &self.snapshot {
            name(&format!("repo/{relative}"), relative, &mut problems);
            if relative.rsplit('/').next() == Some(".gitattributes")
                && let Entry::File(bytes, _) = entry
                && inputs::utf8(bytes).map_or(true, |text| {
                    text.lines()
                        .filter(|line| !line.trim_start().starts_with('#'))
                        .flat_map(|line| line.split_whitespace().skip(1))
                        .any(|attribute| {
                            matches!(
                                attribute.split('=').next(),
                                Some("filter" | "working-tree-encoding" | "ident")
                            )
                        })
                })
            {
                return Err(refusal("git-blob", true));
            }
            if let Entry::Link(target) = entry
                && !safe_link(&self.snapshot, relative, target, "")
            {
                problems.push("a committed link leaves the repository or names a directory".into());
            }
        }
        for (entries, prefix) in [(&self.snapshot, "repo/"), (&self.inputs, "")] {
            for (relative, entry) in entries {
                if matches!(relative.as_str(), "repo" | "inputs" | "output") && prefix.is_empty() {
                    continue;
                }
                let shown = format!("{prefix}{relative}");
                name(
                    &shown,
                    relative
                        .strip_prefix("inputs/")
                        .filter(|_| prefix.is_empty())
                        .unwrap_or(relative),
                    &mut problems,
                );
                if let Entry::Link(target) = entry {
                    if prefix.is_empty() && !safe_link(entries, relative, target, "inputs") {
                        problems.push(format!(
                            "a link at {shown} leaves its workspace input or names a directory"
                        ));
                    }
                    continue;
                }
                let bare = matches!(entry, Entry::Directory)
                    && entries
                        .get(&format!("{relative}/objects"))
                        .is_some_and(|v| matches!(v, Entry::Directory))
                    && (entries.contains_key(&format!("{relative}/HEAD"))
                        || entries.contains_key(&format!("{relative}/refs")));
                if git_metadata(relative.rsplit('/').next().unwrap_or(relative)) || bare {
                    problems.push(format!("embedded Git repository metadata at {shown}"));
                }
                if let Entry::File(bytes, _) = entry {
                    content(&shown, bytes, &mut problems);
                    if history(bytes) {
                        problems.push(format!("a Git history container at {shown}"));
                    }
                }
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(isolation(case, &problems))
        }
    }
}

fn prompt_error() -> Failure {
    Failure::new(
        "OAH_EVAL_CHANNEL_UNCHECKED",
        "prompt cannot be read as UTF-8; supply a regular UTF-8 prompt and preregister again",
    )
}

fn safe_link(entries: &Tree, name: &str, target: &str, boundary: &str) -> bool {
    let mut target = target.to_owned();
    let mut name = name.to_owned();
    for _ in 0..40 {
        let Some(next) = link_target(&name, &target, boundary) else {
            return false;
        };
        match entries.get(&next) {
            Some(Entry::Directory) => return false,
            Some(Entry::Link(link)) => {
                target.clone_from(link);
                name = next;
            }
            _ => return true,
        }
    }
    false
}

fn link_target(name: &str, target: &str, boundary: &str) -> Option<String> {
    if foreign_drive(target) || target.starts_with(['/', '\\']) {
        return None;
    }
    let normalized = target.replace('\\', "/");
    let mut parts: Vec<_> = name
        .rsplit_once('/')
        .map_or("", |(parent, _)| parent)
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for part in normalized.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    let next = parts.join("/");
    if parts.is_empty()
        || (!boundary.is_empty() && (next == boundary || !parts.starts_with(&[boundary])))
    {
        return None;
    }
    Some(next)
}

pub(super) fn python(env: &Env) -> Option<PathBuf> {
    let names = if cfg!(windows) {
        ["python", "python3"]
    } else {
        ["python3", "python"]
    };
    names
        .into_iter()
        .find_map(|name| match resolve::resolve(env, name, Rule::host()) {
            Resolution::Found(found) if found.argv.len() == 1 => Some(found.source),
            _ => None,
        })
}

pub(super) fn substitute(argument: &str, folder: &Path, python: Option<&Path>) -> String {
    let argument = python.map_or_else(
        || argument.to_owned(),
        |python| argument.replace("{python}", &python.to_string_lossy()),
    );
    argument.replace("{plan_dir}", &folder.to_string_lossy())
}

struct Scan<'a> {
    grader: &'a Grader,
    channels: &'a CaseChannels,
    root: &'a Path,
    config: Option<&'a str>,
    executables: BTreeSet<PathBuf>,
    dependencies: BTreeMap<String, String>,
    visited: BTreeSet<(PathBuf, bool)>,
}

enum Source<'a> {
    Directory(bool),
    Virtual(&'a [u8]),
    File(PathBuf),
    Missing,
}

impl<'a> Scan<'a> {
    fn source(&self, path: &Path) -> Source<'a> {
        let Ok(relative) = path.strip_prefix(self.root) else {
            return if path.is_file() {
                Source::File(resolved(path))
            } else if path.is_dir() {
                Source::Directory(false)
            } else {
                Source::Missing
            };
        };
        if relative.as_os_str().is_empty() {
            return Source::Directory(false);
        }
        let name = slash(relative);
        if let Some(config) = self.config {
            if name == "repo/.oah/config.toml" {
                return Source::Virtual(config.as_bytes());
            }
            if name == "repo/.oah" {
                return Source::Directory(false);
            }
            if name.starts_with("repo/.oah/config.toml/") {
                return Source::Missing;
            }
        }
        let (tree, key, boundary) = if let Some(name) = name.strip_prefix("repo/") {
            (&self.channels.snapshot, name, "")
        } else {
            (&self.channels.inputs, name.as_str(), "inputs")
        };
        let mut key = key.to_owned();
        for _ in 0..40 {
            match tree.get(&key) {
                Some(Entry::File(bytes, _)) => return Source::Virtual(bytes),
                Some(Entry::Directory) => {
                    return Source::Directory(!tree.keys().any(|entry| {
                        entry
                            .strip_prefix(&key)
                            .is_some_and(|tail| tail.starts_with('/'))
                    }));
                }
                Some(Entry::Link(target)) => {
                    let Some(next) = link_target(&key, target, boundary) else {
                        return Source::Missing;
                    };
                    key = next;
                }
                None => return Source::Missing,
            }
        }
        Source::Missing
    }

    fn resolve(
        &mut self,
        program: &str,
        repo: &Path,
        env: &Env,
        label: &str,
    ) -> Result<Vec<String>, Failure> {
        let hint = format!("install it or change the command of {label}");
        let error =
            |message: String| Failure::new("OAH_EVAL_COMMAND_MISSING", message).with_exit(69);
        if program.to_ascii_lowercase().ends_with(".bat")
            || program.to_ascii_lowercase().ends_with(".cmd")
        {
            return Err(error(format!(
                "{label} names the batch file {program}, which oah never launches; use a native executable or an explicit [\"node.exe\", \"<script>\"] command"
            )));
        }
        if program.contains(['/', '\\']) || Path::new(program).is_absolute() {
            let path = repo.join(program).components().collect::<PathBuf>();
            match self.source(&self.source_path(&path)) {
                Source::File(resolved) => {
                    self.executables.insert(resolved);
                }
                Source::Virtual(_) => {}
                _ => return Err(error(format!("{label}: {program} does not exist; {hint}"))),
            }
            return Ok(vec![path.to_string_lossy().into_owned()]);
        }
        match resolve::resolve(env, program, Rule::host()) {
            Resolution::Found(found) => {
                self.executables
                    .extend(found.argv.iter().map(|path| resolved(Path::new(path))));
                Ok(found
                    .argv
                    .iter()
                    .map(|value| value.to_string_lossy().into_owned())
                    .collect())
            }
            Resolution::Missing => Err(error(format!(
                "{label}: {program} was not found on PATH; {hint}"
            ))),
            Resolution::UnsupportedShim { path, reason } => {
                if label == "variant" {
                    Err(error(format!("{label}: {}: {reason}", path.display())))
                } else {
                    Err(error(format!(
                        "{label}: OAH_UNSUPPORTED_BATCH_SHIM: {}: {reason}. Install the tool's native executable, or configure an explicit command such as [\"node.exe\", \"<path to the script>\"] in .oah/config.toml.",
                        path.display()
                    )))
                }
            }
        }
    }

    fn source_path(&self, path: &Path) -> PathBuf {
        if path.exists() {
            resolved(path)
        } else {
            absolute(Path::new(""), path)
        }
    }

    fn reference(
        &mut self,
        value: &str,
        reference: Reference<'_>,
        base: &Path,
        depth: usize,
    ) -> Result<(), Failure> {
        let channel = reference.channel;
        let unchecked = || refusal(channel, true);
        if depth > 64 {
            return Err(unchecked());
        }
        self.grader.scan(channel, value.as_bytes())?;
        if value.is_empty() {
            return Ok(());
        }
        if value.contains(['{', '}', '$', '*', '?', '\0'])
            || value.contains("://")
            || value.starts_with('~')
            || (!cfg!(windows) && foreign_drive(value))
        {
            return Err(unchecked());
        }
        let path = base.join(value).components().collect::<PathBuf>();
        let source = self.source(&self.source_path(&path));
        if let Some((_, assigned)) = value.split_once('=') {
            let alias = resolved(&base.join(assigned));
            if self
                .grader
                .path_match(path_text(&alias.to_string_lossy()).as_bytes())
                || (alias.exists()
                    && !super::contains(self.root, &alias)
                    && !self.executables.contains(&alias))
            {
                return Err(refusal(channel, false));
            }
        }
        let pathlike =
            reference.required || value.contains(['/', '\\']) || Path::new(value).is_absolute();
        if !pathlike && matches!(source, Source::Missing) {
            return Ok(());
        }
        let resolved = resolved(&path);
        if self
            .grader
            .path_match(path_text(&resolved.to_string_lossy()).as_bytes())
        {
            return Err(refusal(channel, false));
        }
        let external =
            !super::contains(self.root, &resolved) && !self.executables.contains(&resolved);
        if external && !matches!(source, Source::Missing) {
            return Err(refusal(channel, false));
        }
        if channel == "config" && !Path::new(value).is_absolute() {
            return Err(unchecked());
        }
        let suffix = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        if matches!(suffix.as_str(), "yaml" | "yml" | "ini" | "cfg" | "conf") {
            return Err(refusal("config", true));
        }
        let config = reference.config || matches!(suffix.as_str(), "toml" | "json");
        if !self.visited.insert((resolved, config)) {
            return Ok(());
        }
        let local;
        let bytes = match source {
            Source::Virtual(bytes) => bytes,
            Source::File(file) => {
                local = fs::File::open(file)
                    .and_then(read_bounded)
                    .map_err(|_| unchecked())?;
                &local
            }
            Source::Missing | Source::Directory(true) if reference.destination => return Ok(()),
            _ => return Err(unchecked()),
        };
        self.grader.scan(channel, bytes)?;
        let key = path.strip_prefix(self.root).map_or_else(
            |_| path.to_string_lossy().into_owned(),
            |p| format!("{{workspace}}/{}", slash(p)),
        );
        self.dependencies.insert(key, sha256_hex(bytes));
        if config {
            self.config_values(bytes, path.parent().unwrap_or(base), depth + 1)?;
        }
        Ok(())
    }

    fn config_values(&mut self, bytes: &[u8], base: &Path, depth: usize) -> Result<(), Failure> {
        self.grader.scan("config", bytes)?;
        let text = inputs::utf8(bytes).map_err(|_| refusal("config", true))?;
        let value = if let Ok(document) = toml_edit::ImDocument::parse(text) {
            let mut value = Value::Null;
            document.as_item().visit(&mut value);
            value
        } else {
            serde_json::from_str(text).map_err(|_| refusal("config", true))?
        };
        self.config_value(&value, "", base, depth)
    }

    fn config_value(
        &mut self,
        value: &Value,
        key: &str,
        base: &Path,
        depth: usize,
    ) -> Result<(), Failure> {
        match value {
            Value::Object(items) => {
                for (key, value) in items {
                    self.grader.scan("config", key.as_bytes())?;
                    self.config_value(value, key, base, depth)?;
                }
            }
            Value::Array(items) => {
                for value in items {
                    self.config_value(value, key, base, depth)?;
                }
            }
            Value::String(value) => {
                let key = key.to_ascii_lowercase();
                self.reference(
                    value,
                    Reference {
                        channel: "config",
                        required: ["file", "path", "include", "config"]
                            .iter()
                            .any(|word| key.contains(word)),
                        destination: false,
                        config: key.contains("include") || key.contains("config"),
                    },
                    base,
                    depth,
                )?;
            }
            _ => {}
        }
        Ok(())
    }
}

trait TomlStrings {
    fn visit(&self, out: &mut Value);
}

impl TomlStrings for toml_edit::Item {
    fn visit(&self, out: &mut Value) {
        use toml_edit::{Item, Value as Toml};
        let item = |item: &Item| {
            let mut out = Value::Null;
            item.visit(&mut out);
            out
        };
        *out = match self {
            Item::Value(Toml::String(text)) => json!(text.value()),
            Item::Value(Toml::Array(array)) => Value::Array(
                array
                    .iter()
                    .map(|value| item(&Item::Value(value.clone())))
                    .collect(),
            ),
            Item::ArrayOfTables(array) => Value::Array(
                array
                    .iter()
                    .map(|table| item(&Item::Table(table.clone())))
                    .collect(),
            ),
            _ => self.as_table_like().map_or(Value::Null, |table| {
                Value::Object(
                    table
                        .iter()
                        .map(|(key, value)| (key.into(), item(value)))
                        .collect(),
                )
            }),
        };
    }
}

struct Reference<'a> {
    channel: &'a str,
    required: bool,
    destination: bool,
    config: bool,
}

pub(super) fn check(
    env: &Env,
    grader: &Grader,
    root: &Path,
    channels: &CaseChannels,
    variant: &Variant,
    plan: &Path,
    python: Option<&Path>,
) -> Result<BTreeMap<String, String>, Failure> {
    Ok(checked_launch(
        env,
        grader,
        root,
        channels,
        LaunchSpec {
            variant,
            plan,
            python,
            label: "variant",
        },
    )?
    .files)
}

pub(super) struct CheckedLaunch {
    pub argv: Vec<String>,
    pub files: BTreeMap<String, String>,
}

pub(super) struct LaunchSpec<'a> {
    pub variant: &'a Variant,
    pub plan: &'a Path,
    pub python: Option<&'a Path>,
    pub label: &'a str,
}

pub(super) fn checked_launch(
    env: &Env,
    grader: &Grader,
    root: &Path,
    channels: &CaseChannels,
    spec: LaunchSpec<'_>,
) -> Result<CheckedLaunch, Failure> {
    let LaunchSpec {
        variant,
        plan,
        python,
        label,
    } = spec;
    static OPTION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\A(?:--[A-Za-z][A-Za-z0-9_-]*|-[A-Za-z])\z").expect("fixed regex")
    });
    grader.separate(root)?;
    let mut scan = Scan {
        grader,
        channels,
        root,
        config: variant.config.as_deref(),
        executables: BTreeSet::new(),
        visited: BTreeSet::new(),
        dependencies: BTreeMap::new(),
    };
    let repo = root.join("repo");
    let command = variant
        .command
        .iter()
        .map(|arg| substitute(arg, plan, python))
        .collect::<Vec<_>>();
    let mut argv = scan.resolve(&command[0], &repo, env, label)?;
    argv.extend(command.into_iter().skip(1));
    grader.scan("prompt", &channels.prompt)?;
    for (index, arg) in argv.iter().enumerate() {
        let (flag, attached) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(flag, value)| (flag, Some(value)));
        let is_option = OPTION.is_match(flag);
        if matches!(flag, "-c" | "-e" | "-m" | "--eval" | "--command")
            || arg.starts_with('@')
            || arg.contains('\0')
        {
            return Err(refusal("argument", true));
        }
        grader.scan("argument", arg.as_bytes())?;
        if arg.starts_with('-') {
            if !is_option {
                return Err(refusal("argument", true));
            }
            if attached.is_none() {
                continue;
            }
        }
        let previous = index
            .checked_sub(1)
            .map_or("", |previous| argv[previous].as_str());
        let option = if is_option {
            flag
        } else if OPTION.is_match(previous) {
            previous
        } else {
            ""
        };
        let lower = option.to_ascii_lowercase();
        scan.reference(
            attached.filter(|_| is_option).unwrap_or(arg),
            Reference {
                channel: "reference",
                required: index == 0
                    || ["file", "config", "include"]
                        .iter()
                        .any(|word| lower.contains(word)),
                destination: matches!(
                    option,
                    "--output" | "--output-dir" | "--marker" | "--record-dir"
                ),
                config: lower.contains("config"),
            },
            &repo,
            0,
        )?;
    }
    for (key, value) in env.vars() {
        let key = key.to_string_lossy().to_ascii_uppercase();
        if RUNTIME.contains(&key.as_str()) {
            grader.scan("environment", key.as_bytes())?;
            grader.scan(
                "environment",
                value
                    .to_str()
                    .ok_or_else(|| refusal("environment", true))?
                    .as_bytes(),
            )?;
        }
    }
    for (key, name) in [
        ("OAH_EVAL_INPUTS", "inputs"),
        ("OAH_EVAL_REQUIREMENT", &channels.requirement),
        ("OAH_EVAL_OUTPUT", "output"),
    ] {
        grader.scan("environment", key.as_bytes())?;
        grader.scan("environment", root.join(name).to_string_lossy().as_bytes())?;
    }
    if let Some(config) = &variant.config {
        scan.config_values(config.as_bytes(), plan, 0)?;
    }
    for entry in channels.snapshot.values() {
        let bytes = match entry {
            Entry::Directory => continue,
            Entry::File(bytes, _) => bytes,
            Entry::Link(target) => target.as_bytes(),
        };
        if history(bytes) {
            return Err(channel_error(
                "git-blob",
                "contains a Git history container",
                false,
            ));
        }
        grader.scan("git-blob", bytes)?;
    }
    for (tree, base) in [
        (&channels.snapshot, repo),
        (&channels.inputs, root.to_owned()),
    ] {
        for (name, entry) in tree {
            let path = base.join(name);
            grader.scan(
                "working-file",
                path_text(&path.to_string_lossy()).as_bytes(),
            )?;
            match entry {
                Entry::Directory => {}
                Entry::File(bytes, _) => grader.scan("working-file", bytes)?,
                Entry::Link(target) => grader.scan("working-file", path_text(target).as_bytes())?,
            }
        }
    }
    Ok(CheckedLaunch {
        argv,
        files: scan.dependencies,
    })
}
