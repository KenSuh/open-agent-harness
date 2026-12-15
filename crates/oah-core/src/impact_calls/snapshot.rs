use super::{
    Diagnostic, Error,
    tools::{Git, git_failed},
};
use crate::intent::python_printable;
use serde::{Serialize, Serializer};
use std::ffi::OsStr;
use std::fmt::Write;
use std::path::{Component, Path, PathBuf};

const TYPESCRIPT: [&str; 4] = [".ts", ".tsx", ".mts", ".cts"];
const DECLARATIONS: [&str; 3] = [".d.ts", ".d.mts", ".d.cts"];
const OTHER_INPUTS: [&str; 5] = [".js", ".jsx", ".mjs", ".cjs", ".json"];
const MAX_INPUT_BYTES: usize = 64 << 20;
const MAX_INPUT_FILE_BYTES: usize = 4 << 20;
const MAX_INPUT_FILES: usize = 20_000;
const MAX_TREE_BYTES: usize = 64 << 20;

pub(super) struct Snapshot {
    pub commit: String,
    files: Files,
    diagnostics: Vec<Diagnostic>,
}

struct Files(Vec<(String, String)>);

impl Serialize for Files {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(path, text)| (path, text)))
    }
}

impl Snapshot {
    pub fn request(&self, definition: &str, name: &str, top: u64) -> Vec<u8> {
        #[derive(Serialize)]
        struct Payload<'a> {
            files: &'a Files,
            diagnostics: &'a [Diagnostic],
            definition: &'a str,
            name: &'a str,
            top: u64,
        }
        serde_json::to_vec(&Payload {
            files: &self.files,
            diagnostics: &self.diagnostics,
            definition,
            name,
            top,
        })
        .expect("snapshot payload is serializable")
    }
}

pub(super) fn definition_path(raw: &OsStr, root: &Path, cwd: &Path) -> Result<String, Error> {
    let error = || {
        Error::new(
            "OAH_IMPACT_CALL_PATH",
            "pass a TypeScript implementation path inside this repository, such as src/format.ts",
            1,
        )
    };
    let joined = cwd.join(raw);
    if !joined.is_absolute() {
        return Err(error());
    }
    let mut lexical = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                lexical.pop();
            }
            _ => lexical.push(part),
        }
    }
    let relative = relative_components(&lexical, root).ok_or_else(error)?;
    let names: Option<Vec<&str>> = relative.map(|part| part.as_os_str().to_str()).collect();
    let path = names.ok_or_else(error)?.join("/");
    if !valid_path(&path)
        || !TYPESCRIPT.iter().any(|ext| path.ends_with(ext))
        || DECLARATIONS.iter().any(|ext| path.ends_with(ext))
    {
        return Err(error());
    }
    Ok(path)
}

fn relative_components<'a>(
    path: &'a Path,
    root: &Path,
) -> Option<impl Iterator<Item = Component<'a>>> {
    let mut parts = path.components();
    for expected in root.components() {
        let part = parts.next()?;
        if part != expected
            && !(cfg!(windows)
                && part.as_os_str().to_string_lossy().to_lowercase()
                    == expected.as_os_str().to_string_lossy().to_lowercase())
        {
            return None;
        }
    }
    Some(parts)
}

fn valid_path(path: &str) -> bool {
    path.chars().all(python_printable)
        && !path.contains(['\\', ':'])
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && !part.eq_ignore_ascii_case(".git")
                && !part.eq_ignore_ascii_case("node_modules")
        })
}

struct Entry<'a> {
    path: &'a str,
    oid: &'a str,
    size: usize,
}

pub(super) fn read(git: &Git, revision: &str, definition: &str) -> Result<Snapshot, Error> {
    let out = git.read(
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
        &[],
        64 << 10,
    )?;
    let commit = std::str::from_utf8(&out)
        .map_err(|_| git_failed("rev-parse"))?
        .trim();
    if !matches!(commit.len(), 40 | 64) || !is_oid(commit, commit.len()) {
        return Err(git_failed("rev-parse"));
    }
    let tree = git.read(
        &["ls-tree", "-rlz", "--full-tree", commit],
        &[],
        MAX_TREE_BYTES,
    )?;
    let mut diagnostics = Vec::new();
    let mut entries = entries(&tree, commit.len(), &mut diagnostics)?;
    entries.sort_by_key(|entry| entry.path != definition);
    let mut total = 0;
    let mut count = 0;
    entries.retain(|entry| {
        if entry.size > MAX_INPUT_FILE_BYTES
            || total + entry.size > MAX_INPUT_BYTES
            || count == MAX_INPUT_FILES
        {
            diagnostics.push(diagnostic("snapshot-limit", Some(entry.path)));
            return false;
        }
        total += entry.size;
        count += 1;
        true
    });
    let mut files = Vec::new();
    if !entries.is_empty() {
        let mut input = String::new();
        for entry in &entries {
            let _ = writeln!(input, "{}", entry.oid);
        }
        let blob_data = git.read(
            &["cat-file", "--batch"],
            input.as_bytes(),
            total + count * 96,
        )?;
        files = read_blobs(entries, &blob_data, &mut diagnostics)?;
    }
    Ok(Snapshot {
        commit: commit.to_owned(),
        files: Files(files),
        diagnostics,
    })
}

fn entries<'a>(
    tree: &'a [u8],
    width: usize,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Vec<Entry<'a>>, Error> {
    let mut entries = Vec::new();
    for row in tree.split(|byte| *byte == 0).filter(|row| !row.is_empty()) {
        let (header, path) = split_at_byte(row, b'\t').ok_or_else(|| git_failed("ls-tree"))?;
        if !TYPESCRIPT
            .iter()
            .chain(&OTHER_INPUTS)
            .any(|ext| path.ends_with(ext.as_bytes()))
        {
            continue;
        }
        let Ok(path) = std::str::from_utf8(path) else {
            diagnostics.push(diagnostic("non-utf8-path", None));
            continue;
        };
        if path
            .split('/')
            .any(|part| part.eq_ignore_ascii_case("node_modules"))
        {
            continue;
        }
        if !valid_path(path) {
            diagnostics.push(diagnostic("unsupported-path", None));
            continue;
        }
        let header = std::str::from_utf8(header).map_err(|_| git_failed("ls-tree"))?;
        let fields: Vec<_> = header.split_ascii_whitespace().collect();
        let [mode, kind, oid, size] = fields.as_slice() else {
            return Err(git_failed("ls-tree"));
        };
        if *kind != "blob" || !matches!(*mode, "100644" | "100755") {
            diagnostics.push(diagnostic("non-regular-source", Some(path)));
        } else {
            let size = size.parse::<usize>().map_err(|_| git_failed("ls-tree"))?;
            if !is_oid(oid, width) {
                return Err(git_failed("ls-tree"));
            }
            entries.push(Entry { path, oid, size });
        }
    }
    Ok(entries)
}

fn read_blobs(
    entries: Vec<Entry<'_>>,
    mut batch: &[u8],
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Vec<(String, String)>, Error> {
    let failed = || git_failed("cat-file");
    let mut files = Vec::new();
    for entry in entries {
        let (header, rest) = split_at_byte(batch, b'\n').ok_or_else(failed)?;
        batch = rest;
        let header = std::str::from_utf8(header).map_err(|_| failed())?;
        let fields: Vec<_> = header.split_ascii_whitespace().collect();
        match fields.as_slice() {
            [oid, "missing" | "excluded"] if *oid == entry.oid => {
                diagnostics.push(diagnostic("missing-blob", Some(entry.path)));
                continue;
            }
            [oid, "blob", size] if *oid == entry.oid && size.parse::<usize>() == Ok(entry.size) => {
            }
            _ => return Err(failed()),
        }
        let (blob, rest) = batch.split_at_checked(entry.size).ok_or_else(failed)?;
        batch = rest.strip_prefix(b"\n").ok_or_else(failed)?;
        match std::str::from_utf8(blob) {
            Ok(text) => files.push((entry.path.to_owned(), text.to_owned())),
            Err(_) => diagnostics.push(diagnostic("non-utf8-source", Some(entry.path))),
        }
    }
    if !batch.is_empty() {
        return Err(failed());
    }
    Ok(files)
}

fn split_at_byte(bytes: &[u8], delimiter: u8) -> Option<(&[u8], &[u8])> {
    let index = bytes.iter().position(|byte| *byte == delimiter)?;
    Some((&bytes[..index], &bytes[index + 1..]))
}

fn is_oid(oid: &str, width: usize) -> bool {
    oid.len() == width
        && oid
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn diagnostic(reason: &str, path: Option<&str>) -> Diagnostic {
    Diagnostic {
        reason: reason.to_owned(),
        path: path.map(str::to_owned),
        line: None,
        column: None,
        code: None,
    }
}
