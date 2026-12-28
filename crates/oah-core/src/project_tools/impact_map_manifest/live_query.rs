use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use regex::RegexSet;
use serde_json::{Map, Value, json};

use crate::fsx::skill_publish::Folder;
use crate::paths::Env;

use super::build_data::{is_text, scan::LexicalScan};
use super::default_branch::{DefaultBranch, State};
use super::desktop::query::rows::{Rows, db_glob, needles};
use super::query_rows::{
    self, Ambiguity, FoundIn, QueryError, QueryOptions, QuerySettings, Row, normalize_entity,
};
use super::{
    Budget, CONTENT_LIMIT, Ctx, DEADLINE, Error, Gate, Located, MAX_PATH_BYTES, MAX_RECORDS, git,
    index_inputs, input_error, is_binary_asset_path, locate, lower_hex, revision, selected,
    status_paths,
};

pub struct Request<'a> {
    pub data: &'a Value,
    /// Full commit ID for a revision map, or None for a live worktree map.
    pub commit: Option<&'a str>,
    pub targets: &'a [String],
    pub options: QueryOptions<'a>,
    pub git_timeout: Duration,
}

pub struct Report<'a> {
    pub rows: Vec<(Row, FoundIn)>,
    pub ambiguous: Vec<Ambiguity<'a>>,
    pub live_warnings: Vec<String>,
}

/// Query the maps inside the callback passed to [super::default_branch::with_query].
pub fn query<'a>(
    ctx: &Ctx<'_>,
    project_id: &str,
    branch: &DefaultBranch,
    request: Request<'a>,
) -> Result<Report<'a>, QueryError> {
    let Request {
        data,
        commit,
        targets,
        options,
        git_timeout,
    } = request;
    let worktree = selected(ctx, project_id)?;
    let deadline = Instant::now() + DEADLINE;
    let gate = Gate {
        worktree: &worktree,
        cancel: ctx.cancel,
        deadline,
    };
    let reader = Reader {
        gate: &gate,
        env: ctx.session.env(),
        timeout: git_timeout,
    };
    let settings = options.settings;
    if let Some(commit) = commit {
        check_commit(commit)?;
    }
    let source = commit.map_or(Source::Worktree, |commit| Source::Commit(commit, None));
    let hits = reader.hits(data, targets, settings, source)?;
    let mut warnings = Vec::new();
    let theirs = branch.data().map(|data| {
        let commit = branch.commit.as_deref().ok_or(Error::GitOutput)?;
        match reader.hits(data, targets, settings, Source::Commit(commit, Some(branch))) {
            Ok(hits) => Ok((data, hits)),
            Err(_) if branch.state == State::Stale => {
                gate.check()?;
                warnings.push(format!(
                    "OAH_IMPACT_INCOMPLETE: additional path searches at default-branch commit={commit} \
                     could not run; impact used its recorded rows. Restore the remote and retry without \
                     --offline or --no-refresh to fetch a complete map"
                ));
                Ok((data, Map::new()))
            }
            Err(error) => Err(error),
        }
    }).transpose()?;
    let branch_options = || QueryOptions {
        settings,
        gates: &[],
        graph: None,
    };
    let rows = if let Some((their_data, their_hits)) = &theirs {
        let mut mine = Vec::new();
        let mut theirs = Vec::new();
        for target in targets {
            gate.remaining()?;
            let Some(entity) = normalize_entity(target) else {
                mine.push(target.as_str());
                theirs.push(target.as_str());
                continue;
            };
            let in_mine = data["db"]["entities"].get(&entity).is_some();
            let in_theirs = their_data["db"]["entities"].get(&entity).is_some();
            if !in_mine && !in_theirs {
                query_rows::query(data, &[target], branch_options(), ctx.cancel, deadline)?;
            }
            if in_mine {
                mine.push(target.as_str());
            }
            if in_theirs {
                theirs.push(target.as_str());
            }
        }
        let mine = query_rows::query_with_hits(data, &mine, options, ctx.cancel, deadline, &hits)?;
        let theirs = query_rows::query_with_hits(
            their_data,
            &theirs,
            branch_options(),
            ctx.cancel,
            deadline,
            their_hits,
        )?;
        let merged = query_rows::merge_maps(&mine, &theirs);
        let origins: BTreeMap<_, _> = merged.found.into_iter().collect();
        merged
            .ranked
            .into_iter()
            .map(|row| (row.clone(), origins[row]))
            .collect()
    } else {
        query_rows::query_with_hits(data, targets, options, ctx.cancel, deadline, &hits)?
            .into_iter()
            .map(|row| (row, FoundIn::Worktree))
            .collect()
    };
    let mut ambiguous = query_rows::ambiguous(data, targets, settings, ctx.cancel, deadline)?;
    if let Some((data, _)) = theirs {
        ambiguous.extend(query_rows::ambiguous(
            data, targets, settings, ctx.cancel, deadline,
        )?);
    }
    let mut seen = BTreeSet::new();
    ambiguous.retain(|item| seen.insert((item.target, item.name)));
    gate.check()?;
    Ok(Report {
        rows,
        ambiguous,
        live_warnings: warnings,
    })
}

enum Source<'a> {
    Worktree,
    Commit(&'a str, Option<&'a DefaultBranch>),
}

struct Reader<'a> {
    gate: &'a Gate<'a>,
    env: &'a Env,
    timeout: Duration,
}

impl Reader<'_> {
    fn hits(
        &self,
        data: &Value,
        targets: &[String],
        settings: QuerySettings<'_>,
        source: Source<'_>,
    ) -> Result<Map<String, Value>, Error> {
        let gate = self.gate;
        let files = data["files"].as_object().ok_or(Error::Io)?;
        if files.len() > MAX_RECORDS || targets.len() > MAX_RECORDS {
            return Err(Error::Limit);
        }
        let mut candidates = BTreeSet::new();
        for target in targets {
            gate.remaining()?;
            if target.len() > MAX_PATH_BYTES {
                return Err(Error::Limit);
            }
            if !files.contains_key(target) && normalize_entity(target).is_none() {
                candidates.extend(
                    needles(target, settings.min_needle)
                        .into_iter()
                        .map(|(needle, _)| needle),
                );
            }
        }
        let owners = Rows::new("", gate.cancel, gate.deadline).needle_owners(
            files,
            settings.min_needle,
            candidates,
        )?;
        let missing: BTreeSet<_> = owners
            .into_iter()
            .filter_map(|(needle, count)| (count == 0).then_some(needle))
            .collect();
        if missing.is_empty() {
            return Ok(Map::new());
        }

        let git = git::Git::open(gate, self.env)?;
        let mut budget = Budget {
            gate,
            remaining_entries: MAX_RECORDS,
            remaining_bytes: CONTENT_LIMIT,
        };
        let mut scanner = LexicalScan::new(&missing);
        let mut hits = BTreeMap::new();
        let mut room = CONTENT_LIMIT;
        let mut scan = |path: &str, bytes: &[u8]| -> Result<(), Error> {
            if is_text(bytes) {
                let (path, kind) = files.get_key_value(path).ok_or(Error::Io)?;
                let kind = kind.as_str().ok_or(Error::Io)?;
                for (index, line) in String::from_utf8_lossy(bytes)
                    .split_terminator('\n')
                    .enumerate()
                {
                    gate.remaining()?;
                    scanner.line(
                        gate,
                        (path, kind),
                        (index + 1, line.trim_end_matches('\r')),
                        &mut hits,
                        &mut room,
                    )?;
                }
            }
            Ok(())
        };
        let db_paths = RegexSet::new(settings.db_globs.iter().map(|glob| db_glob(glob)))
            .map_err(|_| Error::Limit)?;
        let skip_binary = |path: &str| {
            (path.contains('\n') || !db_paths.is_match(path)) && is_binary_asset_path(path)
        };
        match source {
            Source::Worktree => {
                let observed = git.observe(self.timeout, None)?;
                let tracked = index_inputs(&observed.index, observed.head.len(), |_| true)?;
                let (_, untracked) = status_paths(&observed.status)?;
                for path in files.keys() {
                    budget.visit(1)?;
                    if skip_binary(path) {
                        continue;
                    }
                    if (tracked.contains_key(path) || untracked.contains(path.as_str()))
                        && let Located::File(dir, name) = locate(&gate.worktree.folder, path)?
                    {
                        scan(path, &budget.read(&dir, name, CONTENT_LIMIT)?)?;
                    }
                }
            }
            Source::Commit(commit, branch) => {
                let reader = Self::committed(&git, commit, branch)?;
                let tree = reader.tree(commit, self.timeout)?;
                let (mut paths, _) = revision::tree_files(&tree, commit.len(), gate)?;
                paths.retain(|path, _| files.contains_key(*path) && !skip_binary(path));
                revision::visit_blobs(&reader, commit, &paths, self.timeout, &mut budget, scan)?;
            }
        }
        Ok(hits
            .into_iter()
            .map(|(needle, rows)| (needle.into(), json!(rows)))
            .collect())
    }

    fn committed<'a>(
        git: &'a git::Git<'a>,
        commit: &str,
        branch: Option<&DefaultBranch>,
    ) -> Result<git::Committed<'a>, Error> {
        check_commit(commit)?;
        let resolve = |reader: git::Committed<'a>| {
            if reader.resolve(commit)? == commit {
                Ok(reader)
            } else {
                Err(Error::GitOutput)
            }
        };
        if let Some(branch) = branch {
            let mirror = || {
                let path = branch.source().ok_or(Error::GitFailed)?;
                let folder = Folder::open_checked(path).map_err(input_error)?;
                resolve(git::Committed::from_mirror(git, &folder, path, commit)?)
            };
            match mirror() {
                Ok(reader) => return Ok(reader),
                Err(error) if branch.state != State::Stale => return Err(error),
                Err(_) => {}
            }
        }
        resolve(git::Committed::open(git, commit)?)
    }
}

fn check_commit(commit: &str) -> Result<(), Error> {
    if matches!(commit.len(), 40 | 64) && lower_hex(commit, commit.len()) {
        Ok(())
    } else {
        Err(Error::BadRef(commit.into()))
    }
}
