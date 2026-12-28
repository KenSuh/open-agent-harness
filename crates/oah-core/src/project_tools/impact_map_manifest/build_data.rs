use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::time::Instant;

use regex::RegexSet;
use serde_json::{Map, Value, json};

use super::super::impact_sql;
use super::super::wiki_mirror_content::git_blob_oid;
use super::desktop::query::rows::db_glob;
use super::settings::Settings;
use super::{
    Budget, CONTENT_LIMIT, Ctx, Current, DEADLINE, Error, Gate, Generator, Located, MAX_RECORDS,
    file_key, git, input_error, is_binary_asset_path, locate, lower_hex, records, sample, selected,
};

pub(super) mod scan;

const SQL_LIMIT: usize = 4 << 20;
const GIT_BINARY_PREFIX: usize = 8000;

pub(super) fn is_text(bytes: &[u8]) -> bool {
    !bytes[..bytes.len().min(GIT_BINARY_PREFIX)].contains(&0)
}

/// Build publication data for the captured worktree without writing state.
/// Prior data and input keys must come from the same worktree and generator
/// with matching tool settings. Prior data is optional even for a refresh.
pub fn build_data(
    ctx: &Ctx<'_>,
    project_id: &str,
    current: &Current,
    generator: Generator,
    prior: Option<(&Value, &Map<String, Value>)>,
) -> Result<Map<String, Value>, Error> {
    let worktree = selected(ctx, project_id)?;
    let gate = Gate {
        worktree: &worktree,
        cancel: ctx.cancel,
        deadline: Instant::now() + DEADLINE,
    };
    let state = worktree.state()?;
    let prefix = state.prefix(&worktree.root)?;
    let git = git::Git::open(&gate, ctx.session.env())?;
    let (before, settings, raw_history) = sample(&gate, &git, prefix.as_deref(), generator, true)?;
    if &before != current {
        return Err(Error::ChangedDuringCapture);
    }
    let history = history(&raw_history, &current.manifest.head, &gate)?;
    let mut data = Data::new(&settings)?;
    let mut budget = Budget {
        gate: &gate,
        remaining_bytes: CONTENT_LIMIT,
        remaining_entries: MAX_RECORDS,
    };
    let format = if current.manifest.head.len() == 40 {
        "sha1"
    } else {
        "sha256"
    };
    for (path, expected) in &current.inputs {
        budget.visit(1)?;
        let Located::File(dir, leaf) = locate(&worktree.folder, path)? else {
            return Err(Error::ChangedDuringCapture);
        };
        let sql_file = data.db_paths.is_match(path);
        if !sql_file && is_binary_asset_path(path) {
            if expected.starts_with("sha256:") {
                if budget.hash_binary(&dir, leaf)? != *expected {
                    return Err(Error::ChangedDuringCapture);
                }
            } else {
                dir.check_working_file(leaf).map_err(input_error)?;
            }
            data.add_binary(path);
            continue;
        }
        let bytes = budget.read(
            &dir,
            leaf,
            if sql_file {
                data.sql_left
            } else {
                CONTENT_LIMIT
            },
        )?;
        if !matches_input(&bytes, expected, format) {
            return Err(Error::ChangedDuringCapture);
        }
        data.add(path, &bytes, sql_file)?;
    }

    // A clean index blob can correspond to different live bytes after Git conversions.
    let mut reusable = BTreeSet::new();
    if let Some((_, inputs)) = prior {
        for (path, key) in &current.inputs {
            gate.remaining()?;
            if key.starts_with("sha256:") && inputs.get(path).and_then(Value::as_str) == Some(key) {
                reusable.insert(path.as_str());
            }
        }
    }
    let data = data.finish(
        &gate,
        &current.manifest.excluded_paths,
        history,
        prior,
        &reusable,
    )?;
    let (after, after_settings, _) = sample(&gate, &git, prefix.as_deref(), generator, false)?;
    state.check(&worktree.state()?)?;
    gate.check()?;
    if after != before || after_settings != settings {
        return Err(Error::ChangedDuringCapture);
    }
    Ok(data)
}

pub(super) struct Data<'a> {
    settings: &'a Settings,
    kind_names: Vec<&'a str>,
    kinds: RegexSet,
    pub(super) db_paths: RegexSet,
    files: BTreeMap<&'a str, &'a str>,
    contents: BTreeMap<&'a str, String>,
    sql: BTreeMap<String, String>,
    sql_left: usize,
}

impl<'a> Data<'a> {
    pub(super) fn new(settings: &'a Settings) -> Result<Self, Error> {
        let (kind_names, patterns): (Vec<_>, Vec<_>) = settings
            .kinds
            .iter()
            .flat_map(|(kind, globs)| globs.iter().map(|glob| (kind.as_str(), db_glob(glob))))
            .unzip();
        Ok(Self {
            settings,
            kind_names,
            kinds: RegexSet::new(patterns).map_err(|_| Error::Limit)?,
            db_paths: RegexSet::new(settings.db_globs.iter().map(|glob| db_glob(glob)))
                .map_err(|_| Error::Limit)?,
            files: BTreeMap::new(),
            contents: BTreeMap::new(),
            sql: BTreeMap::new(),
            sql_left: SQL_LIMIT,
        })
    }

    pub(super) fn add_binary(&mut self, path: &'a str) {
        let kind = self
            .kinds
            .matches(path)
            .iter()
            .next()
            .map_or("code", |i| self.kind_names[i]);
        self.files.insert(path, kind);
    }

    pub(super) fn add(&mut self, path: &'a str, bytes: &[u8], sql: bool) -> Result<(), Error> {
        let kind = self
            .kinds
            .matches(path)
            .iter()
            .next()
            .map_or("code", |i| self.kind_names[i]);
        self.files.insert(path, kind);
        if sql {
            self.sql_left = self.sql_left.checked_sub(bytes.len()).ok_or(Error::Limit)?;
            self.sql
                .insert(path.to_owned(), String::from_utf8_lossy(bytes).into_owned());
        }
        if is_text(bytes) {
            self.contents
                .insert(path, String::from_utf8_lossy(bytes).into_owned());
        }
        Ok(())
    }

    pub(super) fn finish(
        self,
        gate: &Gate<'_>,
        excluded_paths: &BTreeSet<String>,
        history: Vec<(&str, BTreeSet<&str>)>,
        prior: Option<(&Value, &Map<String, Value>)>,
        reusable: &BTreeSet<&str>,
    ) -> Result<Map<String, Value>, Error> {
        let graph = if self.sql.is_empty() {
            Value::Null
        } else if let Some((data, inputs)) = prior
            && data["db"].is_object()
            && self.sql.keys().all(|path| reusable.contains(path.as_str()))
            && inputs
                .keys()
                .filter(|path| self.db_paths.is_match(path))
                .count()
                == self.sql.len()
        {
            data["db"].clone()
        } else {
            gate.remaining()?;
            serde_json::to_value(impact_sql::extract(&self.sql, &self.settings.sql_dialect))
                .map_err(|_| Error::Limit)?
        };
        drop(self.sql);
        let (hits, db_hits) = scan::scan(
            gate,
            &self.files,
            &self.contents,
            &graph,
            prior.map(|(data, _)| data),
            reusable,
            self.settings.min_needle,
        )?;
        let data = json!({
            "files": self.files,
            "excluded_paths": excluded_paths,
            "hits": hits,
            "db": graph,
            "db_hits": db_hits,
            "history": history,
        });
        serde_json::to_writer(SizeLimit(CONTENT_LIMIT, gate), &data).map_err(|err| {
            gate.remaining()
                .err()
                .unwrap_or(if err.is_io() { Error::Limit } else { Error::Io })
        })?;
        let Value::Object(data) = data else {
            unreachable!()
        };
        Ok(data)
    }
}

fn matches_input(bytes: &[u8], key: &str, format: &str) -> bool {
    let Some(oid) = key.strip_prefix("blob:") else {
        return file_key(bytes) == key;
    };
    if git_blob_oid(bytes, format).as_deref() == Some(oid) {
        return true;
    }
    if !bytes.windows(2).any(|pair| pair == b"\r\n") {
        return false;
    }
    let normalized: Vec<_> = bytes
        .iter()
        .copied()
        .enumerate()
        .filter_map(|(i, byte)| (byte != b'\r' || bytes.get(i + 1) != Some(&b'\n')).then_some(byte))
        .collect();
    git_blob_oid(&normalized, format).as_deref() == Some(oid)
}

pub(super) fn history<'a>(
    raw: &'a [u8],
    head: &str,
    gate: &Gate<'_>,
) -> Result<Vec<(&'a str, BTreeSet<&'a str>)>, Error> {
    let mut words = records(raw)?.peekable();
    if words.next() != Some("") || words.peek() != Some(&head) {
        return Err(Error::GitOutput);
    }
    let mut result = Vec::new();
    while let Some(sha) = words.next() {
        gate.remaining()?;
        if !lower_hex(sha, head.len()) {
            return Err(Error::GitOutput);
        }
        let mut paths = BTreeSet::new();
        if let Some(path) = words.next_if(|path| !path.is_empty()) {
            paths.insert(path.strip_prefix('\n').ok_or(Error::GitOutput)?);
            while let Some(path) = words.next_if(|path| !path.is_empty()) {
                gate.remaining()?;
                paths.insert(path);
            }
            result.push((sha, paths));
        }
        words.next_if_eq(&"");
    }
    Ok(result)
}

struct SizeLimit<'a>(usize, &'a Gate<'a>);

impl Write for SizeLimit<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.1
            .remaining()
            .map_err(|_| io::Error::other("interrupted"))?;
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("size limit"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
