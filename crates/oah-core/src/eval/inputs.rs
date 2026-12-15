use super::{Failure, absolute, resolved};
use crate::{intent::python_repr, review::json::sha256_hex};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};
use toml_edit::{ImDocument, Item, TableLike};

pub(super) struct Plan {
    pub path: PathBuf,
    pub cases: Vec<(PathBuf, bool)>,
    pub variants: Vec<Variant>,
}

pub(super) struct Variant {
    pub name: String,
    pub command: Vec<String>,
    pub fake: bool,
    pub timeout: Option<f64>,
    pub config: Option<String>,
}

pub(super) struct Case {
    pub folder: PathBuf,
    pub id: String,
    pub split: String,
    pub requirement: PathBuf,
    pub prompt: PathBuf,
    pub inputs: PathBuf,
    pub forbidden: Vec<String>,
    pub snapshot: PathBuf,
    pub format: String,
    pub commit: String,
}

pub(super) struct Oracle {
    pub path: PathBuf,
    pub case: String,
    pub bytes: Vec<u8>,
    pub defects: Vec<Defect>,
    pub tests: Vec<TestRule>,
}

pub(super) struct Defect {
    pub id: String,
    pub files: Vec<String>,
    pub keywords: Vec<String>,
}

pub(super) struct TestRule {
    pub id: String,
    pub command: Vec<String>,
    pub timeout: Option<f64>,
}

const PLAN: &str = "OAH_EVAL_PLAN_INVALID";
const CASE: &str = "OAH_EVAL_CASE_INVALID";
const ORACLE: &str = "OAH_EVAL_ORACLE_INVALID";
const CASE_PATH: &str = "a case input is missing, special, outside the case folder or has a linked ancestor; use regular files and directories inside the case folder";

fn at(code: &'static str, path: &Path, message: impl std::fmt::Display) -> Failure {
    Failure::new(code, format!("{}: {message}", path.display()))
}

pub(super) fn utf8(bytes: &[u8]) -> Result<&str, std::str::Utf8Error> {
    std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
}

pub(super) fn document(
    path: &Path,
    code: &'static str,
    what: &str,
) -> Result<(ImDocument<String>, Vec<u8>), Failure> {
    let bytes = fs::read(path).map_err(|error| {
        let detail = if error.kind() == io::ErrorKind::NotFound {
            format!("does not exist; check the path to the {what}")
        } else {
            format!(
                "cannot be read ({}); make it a readable file",
                super::os_error(&error)
            )
        };
        Failure::new(code, format!("{} {detail}", path.display()))
    })?;
    let text = utf8(&bytes).map_err(|error| {
        Failure::new(
            code,
            format!(
                "{} is not UTF-8 (byte {}); save it as UTF-8",
                path.display(),
                error.valid_up_to()
            ),
        )
    })?;
    let parsed = ImDocument::parse(text.to_owned()).map_err(|error| {
        let position = error
            .span()
            .map_or(text.len(), |span| span.start.min(text.len()));
        let row = text.as_bytes()[..position]
            .iter()
            .filter(|&&byte| byte == b'\n')
            .count()
            + 1;
        let column = text
            .get(..position)
            .and_then(|prefix| prefix.rsplit('\n').next())
            .map_or(1, |line| line.chars().count() + 1);
        let detail = if text.trim_start().starts_with('{') {
            "Invalid statement"
        } else if error.message().contains("invalid table header") {
            "Expected ']]' at the end of an array declaration"
        } else if error.message().contains("duplicate") {
            "Cannot overwrite a value"
        } else if text
            .get(position..)
            .is_some_and(|tail| tail.starts_with('['))
        {
            "Invalid statement"
        } else {
            "Invalid value"
        };
        let location = if position == text.len() {
            "end of document".to_owned()
        } else {
            format!("at line {row}, column {column}")
        };
        Failure::new(
            code,
            format!(
                "{} is not valid TOML ({detail} ({location})); fix the syntax",
                path.display()
            ),
        )
    })?;
    Ok((parsed, bytes))
}

fn unknown<'a>(table: &'a dyn TableLike, allowed: &[&str]) -> Option<&'a str> {
    table
        .iter()
        .map(|(key, _)| key)
        .filter(|key| !allowed.contains(key))
        .min()
}

pub(super) fn tables(item: Option<&Item>) -> Option<Vec<&dyn TableLike>> {
    if let Some(array) = item.and_then(Item::as_array_of_tables) {
        return Some(array.iter().map(|table| table as &dyn TableLike).collect());
    }
    item?
        .as_array()?
        .iter()
        .map(|value| value.as_inline_table().map(|table| table as &dyn TableLike))
        .collect()
}

fn strings(item: Option<&Item>) -> Option<Vec<String>> {
    item?
        .as_array()?
        .iter()
        .map(|value| {
            value
                .as_str()
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
        .collect()
}

pub(super) fn name(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn timeout(item: Option<&Item>) -> Result<Option<f64>, ()> {
    let Some(item) = item else { return Ok(None) };
    let value = item
        .as_float()
        .or_else(|| item.as_integer().map(|integer| integer as f64))
        .ok_or(())?;
    if value.is_finite() && value > 0.0 {
        Ok(Some(value))
    } else {
        Err(())
    }
}

pub(super) fn load_plan(path: PathBuf) -> Result<Plan, Failure> {
    let (data, _) = document(&path, PLAN, "evaluation plan")?;
    let err = |message: String| at(PLAN, &path, message);
    let folder = path.parent().expect("plan has an absolute path");
    if let Some(key) = unknown(data.as_table(), &["case", "variant"]) {
        return Err(err(format!(
            "unknown key {key}; use [[case]] and [[variant]] tables"
        )));
    }
    let required = |key| {
        tables(data.get(key))
            .filter(|items| !items.is_empty())
            .ok_or_else(|| err(format!("add at least one [[{key}]] table")))
    };
    let mut cases = Vec::new();
    for item in required("case")? {
        if let Some(key) = unknown(item, &["path", "used_for_development"]) {
            return Err(err(format!(
                "[[case]] has unknown key {key}; use path and used_for_development"
            )));
        }
        let location = item
            .get("path")
            .and_then(Item::as_str)
            .filter(|location| !location.is_empty())
            .ok_or_else(|| {
                err("each [[case]] needs path, the case folder relative to the plan".into())
            })?;
        let used = boolean(item, "used_for_development")
            .ok_or_else(|| err("used_for_development must be true or false".into()))?;
        cases.push((resolved(&folder.join(location)), used));
    }
    let mut variants = Vec::new();
    let mut names = BTreeSet::new();
    for item in required("variant")? {
        if let Some(key) = unknown(
            item,
            &["command", "config", "fake", "name", "timeout_seconds"],
        ) {
            return Err(err(format!(
                "[[variant]] has unknown key {key}; use command, config, fake, name, timeout_seconds"
            )));
        }
        let variant = item
            .get("name")
            .and_then(Item::as_str)
            .filter(|value| name(value))
            .ok_or_else(|| {
                err("each [[variant]] needs a name of letters, digits, '.', '_' or '-'".into())
            })?;
        if !names.insert(variant) {
            return Err(err(format!(
                "variant name {} is used twice; give each variant its own name",
                python_repr(variant)
            )));
        }
        let command = strings(item.get("command"))
            .filter(|values| !values.is_empty())
            .ok_or_else(|| {
                err(format!(
                    "variant {variant}: command must be a non-empty list of strings"
                ))
            })?;
        let fake = boolean(item, "fake")
            .ok_or_else(|| err(format!("variant {variant}: fake must be true or false")))?;
        let timeout = timeout(item.get("timeout_seconds")).map_err(|()| {
            err(format!(
                "variant {variant}: timeout_seconds must be a positive number"
            ))
        })?;
        let config = item
            .get("config")
            .map(|value| {
                let config = value.as_str().ok_or_else(|| {
                    err(format!(
                        "variant {variant}: config must be a path to an oah config file"
                    ))
                })?;
                let config = folder.join(config);
                let bytes = fs::read(&config).map_err(|error| {
                    err(format!(
                        "variant {variant}: cannot read config {} as UTF-8 ({})",
                        config.display(),
                        super::file_error(&config, &error)
                    ))
                })?;
                String::from_utf8(bytes).map_err(|error| {
                    err(format!(
                        "variant {variant}: cannot read config {} as UTF-8 ({})",
                        config.display(),
                        error.utf8_error()
                    ))
                })
            })
            .transpose()?;
        variants.push(Variant {
            name: variant.into(),
            command,
            fake,
            timeout,
            config,
        });
    }
    Ok(Plan {
        path,
        cases,
        variants,
    })
}

fn boolean(table: &dyn TableLike, key: &str) -> Option<bool> {
    table.get(key).map_or(Some(false), Item::as_bool)
}

pub(super) fn linked(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn validate(path: &Path, folder: &Path, file_link: bool) -> Result<fs::Metadata, Failure> {
    let failure = || Failure::new(CASE, CASE_PATH);
    let mut current = folder.to_owned();
    for part in path
        .strip_prefix(folder)
        .map_err(|_| failure())?
        .components()
    {
        current.push(part);
        let metadata = current.symlink_metadata().map_err(|_| failure())?;
        if linked(&metadata) && !(file_link && current == path && path.is_file()) {
            return Err(failure());
        }
    }
    let metadata = path.metadata().map_err(|_| failure())?;
    if !(metadata.is_file() || metadata.is_dir()) || !resolved(path).starts_with(folder) {
        return Err(failure());
    }
    Ok(metadata)
}

fn string<'a>(
    data: &'a dyn TableLike,
    key: &str,
    path: &Path,
    section: &str,
) -> Result<&'a str, Failure> {
    data.get(key)
        .and_then(Item::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            Failure::new(
                CASE,
                format!(
                    "{}{section}: {key} is missing or not a non-empty string; add it",
                    path.display()
                ),
            )
        })
}

fn inside(folder: &Path, relative: &str, key: &str, where_: &Path) -> Result<PathBuf, Failure> {
    let normalized = relative.replace('\\', "/");
    if normalized.starts_with('/')
        || normalized
            .split('/')
            .any(|part| part == ".." || part.contains(':'))
    {
        return Err(at(
            CASE,
            where_,
            format!(
                "{key} = {} must be a relative path inside the case folder",
                python_repr(relative)
            ),
        ));
    }
    let path = absolute(folder, Path::new(&normalized));
    if !validate(&path, folder, false)?.is_file() {
        return Err(at(
            CASE,
            where_,
            format!(
                "{key} names {}, which is not a file; add it",
                path.display()
            ),
        ));
    }
    Ok(path)
}

pub(super) fn commit_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn load_case(folder: PathBuf) -> Result<Case, Failure> {
    let path = folder.join("case.toml");
    validate(&path, &folder, false)?;
    let (data, _) = document(&path, CASE, "case folder")?;
    let table = data.as_table();
    let field = |key| string(table, key, &path, "");
    let id = field("id")?;
    if !name(id) {
        return Err(at(
            CASE,
            &path,
            format!(
                "id {} may use only letters, digits, '.', '_' and '-'",
                python_repr(id)
            ),
        ));
    }
    let split = field("split")?;
    if !matches!(split, "dev" | "control" | "holdout") {
        return Err(at(
            CASE,
            &path,
            format!(
                "split is {}; use dev, control or holdout",
                python_repr(split)
            ),
        ));
    }
    let forbidden = table
        .get("forbidden")
        .map_or(Some(Vec::new()), |item| strings(Some(item)))
        .ok_or_else(|| at(CASE, &path, "forbidden must be a list of file patterns"))?;
    let snapshot = table
        .get("snapshot")
        .and_then(Item::as_table_like)
        .ok_or_else(|| {
            at(
                CASE,
                &path,
                "add a [snapshot] table with file, format and commit",
            )
        })?;
    let format = string(snapshot, "format", &path, " [snapshot]")?;
    if !matches!(format, "bundle" | "tar" | "zip") {
        return Err(at(
            CASE,
            &path,
            format!(
                "snapshot format is {}; use bundle, tar or zip",
                python_repr(format)
            ),
        ));
    }
    let commit = string(snapshot, "commit", &path, " [snapshot]")?.to_ascii_lowercase();
    if !commit_id(&commit) {
        return Err(at(CASE, &path, "snapshot commit must be a full commit id"));
    }
    let inputs = folder.join("inputs");
    if !inputs.is_dir() {
        return Err(at(
            CASE,
            &folder,
            "add an inputs/ folder (it may hold only a note)",
        ));
    }
    validate(&inputs, &folder, false)?;
    field("provenance")?;
    let requirement = inside(&folder, field("requirement")?, "requirement", &path)?;
    let prompt = inside(&folder, field("prompt")?, "prompt", &path)?;
    let snapshot = inside(
        &folder,
        string(snapshot, "file", &path, " [snapshot]")?,
        "snapshot file",
        &path,
    )?;
    Ok(Case {
        folder,
        id: id.into(),
        split: split.into(),
        requirement,
        prompt,
        inputs,
        forbidden,
        snapshot,
        format: format.into(),
        commit,
    })
}

pub(super) fn sorted_paths(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = fs::read_dir(folder)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort_by_cached_key(|path| {
        let value = path.file_name().unwrap_or_default().to_string_lossy();
        if cfg!(windows) {
            super::casefold(&value)
        } else {
            value.into_owned()
        }
    });
    Ok(paths)
}

pub(super) fn file_digest(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let size = file.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        digest.update(&buffer[..size]);
    }
    Ok(hex(digest))
}

fn hex(digest: Sha256) -> String {
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) fn case_digest(folder: &Path) -> Result<String, Failure> {
    fn walk(root: &Path, folder: &Path, digest: &mut Sha256) -> Result<(), Failure> {
        let failure = |_| Failure::new(CASE, CASE_PATH);
        for path in sorted_paths(folder).map_err(failure)? {
            if validate(&path, root, true)?.is_file() {
                let relative = super::slash(path.strip_prefix(root).expect("path is inside case"));
                let file = file_digest(&path).map_err(failure)?;
                digest.update(format!("{relative}\0{file}\n"));
            } else {
                walk(root, &path, digest)?;
            }
        }
        Ok(())
    }
    let mut digest = Sha256::new();
    walk(folder, folder, &mut digest)?;
    Ok(hex(digest))
}

pub(super) fn load_oracle(path: PathBuf) -> Result<Oracle, Failure> {
    let (data, bytes) = document(&path, ORACLE, "oracle file")?;
    let err = |msg: String| at(ORACLE, &path, msg);
    let case = data
        .get("case")
        .and_then(Item::as_str)
        .filter(|case| !case.is_empty())
        .ok_or_else(|| err("add case = \"<case id>\" naming the case this oracle grades".into()))?;
    let mut ids = BTreeSet::new();
    let mut defects = Vec::new();
    let mut tests = Vec::new();
    for kind in ["defect", "test"] {
        let Some(array) = data.get(kind) else {
            continue;
        };
        let items =
            tables(Some(array)).ok_or_else(|| err(format!("each [[{kind}]] needs a unique id")))?;
        for item in items {
            let id = item
                .get("id")
                .and_then(Item::as_str)
                .filter(|id| !id.is_empty() && ids.insert(*id))
                .ok_or_else(|| err(format!("each [[{kind}]] needs a unique id")))?;
            if kind == "defect" {
                let values = |key| {
                    item.get(key)
                        .map_or(Some(Vec::new()), |item| strings(Some(item)))
                };
                let (files, keywords) = match (values("files"), values("keywords")) {
                    (Some(files), Some(keywords)) if !files.is_empty() || !keywords.is_empty() => {
                        (files, keywords)
                    }
                    _ => {
                        return Err(err(format!(
                            "defect {id} needs files and/or keywords, each a list of strings, so a finding can be matched by evidence"
                        )));
                    }
                };
                defects.push(Defect {
                    id: id.into(),
                    files,
                    keywords,
                });
            } else {
                let command = strings(item.get("command"))
                    .filter(|values| !values.is_empty())
                    .ok_or_else(|| {
                        err(format!(
                            "test {id}: command must be a non-empty list of strings"
                        ))
                    })?;
                let timeout = timeout(item.get("timeout_seconds")).map_err(|()| {
                    err(format!(
                        "test {id}: timeout_seconds must be a positive number"
                    ))
                })?;
                tests.push(TestRule {
                    id: id.into(),
                    command,
                    timeout,
                });
            }
        }
    }
    if ids.is_empty() {
        return Err(err("add at least one [[defect]] or [[test]] rule".into()));
    }
    Ok(Oracle {
        path,
        case: case.into(),
        bytes,
        defects,
        tests,
    })
}

impl Oracle {
    pub(super) fn digest(&self) -> String {
        sha256_hex(&self.bytes)
    }
}
