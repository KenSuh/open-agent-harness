use std::fmt::Write as _;

use num_bigint::BigInt;
use oah_core::app::Ctx;
use oah_core::impact_order;
use oah_core::impact_scope::{self as scope, AmbiguousName, FallbackCheck, Gap};
use oah_core::impact_targets::{self as targets, Selection};
use oah_core::project_tools::impact_map_manifest::{
    RevisionMapInfo,
    cli_query::{Config, ReadError},
    default_branch::{self, DefaultBranch, State},
    live_query,
    query_rows::{self as rows, FoundIn, Row},
};
use serde_json::{Value, json};

use super::*;

pub(super) struct Args<'a> {
    pub targets: &'a [&'a OsStr],
    pub revision: Option<&'a str>,
    pub changed_since: Option<&'a str>,
    pub strong_only: bool,
    pub no_refresh: bool,
    pub offline: bool,
    pub no_rerank: bool,
    pub task: Option<&'a str>,
    pub kinds: &'a [&'a str],
    pub json: bool,
}

const REFUSED: u8 = super::super::REFUSED;
const ENVIRONMENT: u8 = super::super::ENVIRONMENT;

struct Failure(u8, Diagnostic);

struct Output {
    stdout: String,
    warnings: Vec<String>,
}

impl From<Diagnostic> for Failure {
    fn from(error: Diagnostic) -> Self {
        Self(ENVIRONMENT, error)
    }
}

impl From<targets::Error> for Failure {
    fn from(error: targets::Error) -> Self {
        Self(error.exit_code, (error.code, error.message))
    }
}

impl From<manifest::Error> for Failure {
    fn from(error: manifest::Error) -> Self {
        match error {
            manifest::Error::BadRef(rev) => Self(
                REFUSED,
                (
                    "OAH_IMPACT_BAD_REF",
                    format!(
                        "{} is not a commit in this repository; check the name with git log",
                        python_repr(&rev)
                    ),
                ),
            ),
            _ => Self(ENVIRONMENT, capture_diagnostic(&error)),
        }
    }
}

pub(super) fn run(args: Args<'_>) -> ExitCode {
    match query(&args) {
        Ok(output) => {
            for warning in output.warnings {
                emit(io::stderr(), format_args!("{warning}\n"));
            }
            emit(io::stdout(), format_args!("{}", output.stdout));
            ExitCode::SUCCESS
        }
        Err(Failure(exit_code, (code, message))) => {
            emit(io::stderr(), format_args!("{code}: {message}\n"));
            ExitCode::from(exit_code)
        }
    }
}

fn query(args: &Args<'_>) -> Result<Output, Failure> {
    let (env, state_override) = environment()?;
    let session = Session::new(env);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let project = open_project(&ctx)?;
    let config = Config::read(&ctx, &project.id, GENERATOR)?;
    let root = Path::new(&project.root);
    let context = QueryContext {
        args,
        ctx: &ctx,
        root,
        id: &project.id,
        config: &config,
    };
    let raw: Vec<_> = args
        .targets
        .iter()
        .map(|path| path.to_string_lossy())
        .collect();
    let raw: Vec<_> = raw.iter().map(|path| path.as_ref()).collect();
    let mut request = targets::Request {
        targets: &raw,
        task: args.task,
        kinds: args.kinds,
        changed_since: args.changed_since,
        ref_commit: None,
    };
    request.validate()?;
    let since = args
        .changed_since
        .filter(|rev| !rev.is_empty())
        .map(|rev| targets::resolve_revision(ctx.env, root, rev))
        .transpose()?;
    let snapshot;
    let (stored, reason);
    let primary = match args.revision.filter(|rev| !rev.is_empty()) {
        Some(rev) => {
            snapshot = manifest::snapshot(&ctx, &project.id, rev, GENERATOR)?;
            request.ref_commit = Some(&snapshot.info.commit);
            Primary {
                info: revision_info(&snapshot.info),
                data: &snapshot.data,
                ledgers: &Value::Null,
            }
        }
        None => {
            let (action, changed);
            if args.no_refresh {
                let (decision, saved) = manifest::read_status(&ctx, &project.id, GENERATOR)?;
                if decision != Decision::Fresh {
                    let hint = if saved.is_some() { "refresh" } else { "build" };
                    return Err(Failure(
                        ENVIRONMENT,
                        (
                            "OAH_IMPACT_STALE",
                            format!(
                                "the impact map is {}; run oah impact {hint} (or drop --no-refresh) and retry. oah never answers from a stale map.",
                                decision.reason()
                            ),
                        ),
                    ));
                }
                stored = saved.ok_or(manifest::Error::Io)?;
                (action, changed, reason) = ("fresh", 0, String::new());
            } else {
                let refreshed = store::refresh_map(&ctx, &project.id, GENERATOR, false)
                    .map_err(|error| refresh_diagnostic(&error, state_override.as_deref()))?;
                action = match refreshed.action {
                    RefreshAction::Built => "built",
                    RefreshAction::Refreshed => "refreshed",
                    RefreshAction::Fresh => "fresh",
                };
                (stored, changed, reason) = (refreshed.stored, refreshed.changed, refreshed.reason);
            }
            Primary {
                info: map_info(&stored, action, changed, &reason)?,
                data: &stored["data"],
                ledgers: &stored["manifest"]["ledgers"],
            }
        }
    };
    show_warnings(&primary.info, args.json);
    query_selected(&context, &request, since, primary)
}

fn revision_info(info: &RevisionMapInfo) -> MapInfo<'_> {
    MapInfo {
        commit: &info.commit,
        manifest: Cow::Borrowed(&info.manifest),
        tool: &info.tool,
        result: &info.result,
        action: info.action,
        changed: info.changed,
        reason: info.reason,
        excluded_paths: info.excluded_paths.iter().map(String::as_str).collect(),
        sql_unparsed: &info.sql_unparsed,
        warnings: info.warnings.clone(),
    }
}

struct Primary<'a> {
    info: MapInfo<'a>,
    data: &'a Value,
    ledgers: &'a Value,
}

struct QueryContext<'a, 'session> {
    args: &'a Args<'a>,
    ctx: &'a Ctx<'session>,
    root: &'a Path,
    id: &'a str,
    config: &'a Config,
}

fn query_selected(
    context: &QueryContext<'_, '_>,
    request: &targets::Request<'_>,
    since: Option<String>,
    primary: Primary<'_>,
) -> Result<Output, Failure> {
    let QueryContext {
        args,
        ctx,
        root,
        id,
        ..
    } = *context;
    let prepared = targets::prepare(ctx.env, root, request)?;
    let options = default_branch::Options {
        offline: args.offline,
        no_refresh: args.no_refresh,
    };
    default_branch::with_query(ctx, id, GENERATOR, options, |branch| {
        let files = primary.data["files"]
            .as_object()
            .ok_or(manifest::Error::Io)?;
        let theirs = branch
            .data()
            .map(|data| data["files"].as_object().ok_or(manifest::Error::Io))
            .transpose()?;
        let selected = prepared.select(ctx.env, root, since, files, theirs)?;
        compose(context, primary, request.ref_commit, branch, selected)
    })
    .map_err(|error| refresh_diagnostic(&error, None))?
}

fn compose(
    context: &QueryContext<'_, '_>,
    primary: Primary<'_>,
    commit: Option<&str>,
    branch: &DefaultBranch,
    selected: Selection,
) -> Result<Output, Failure> {
    let QueryContext {
        args,
        ctx,
        root,
        id,
        config,
    } = *context;
    let Primary {
        info,
        data,
        ledgers,
    } = primary;
    let Selection {
        targets,
        since,
        changed,
        mut warnings,
    } = selected;
    let (gates, gate_status) =
        config
            .gates(ctx, id, ledgers, commit)
            .map_err(|error| match error {
                ReadError::Core(error) => Failure::from(error),
                ReadError::Ledger(message) => Failure(ENVIRONMENT, ("OAH_GATES_INVALID", message)),
            })?;
    let branch_map = branch
        .map_record()
        .map(|(stored, change)| {
            let mut map = map_info(stored, change.action, change.changed, &change.reason)?;
            if let Some(digest) = branch.report_manifest_digest() {
                map.manifest = Cow::Owned(digest);
            }
            Ok::<_, Diagnostic>(map)
        })
        .transpose()?;
    warnings.extend(branch_warning(branch));
    if let Some(map) = &branch_map {
        warnings.extend(
            map.coverage_warnings(!args.json)
                .into_iter()
                .map(|warning| format!("{warning} [default-branch map commit={}]", map.commit)),
        );
    }
    let (graph, graph_layer) = config.graph(ctx, id, info.commit)?;
    let options = rows::QueryOptions {
        settings: config.settings(),
        gates: &gates,
        graph: graph.as_ref(),
    };
    let report = live_query::query(
        ctx,
        id,
        branch,
        live_query::Request {
            data,
            commit,
            targets: &targets,
            options,
            git_timeout: config.timeout(),
        },
    )
    .map_err(|error| match error {
        rows::QueryError::Core(error) => Failure::from(error),
        error @ rows::QueryError::Database { .. } => Failure(REFUSED, diagnostic(&error)),
    })?;
    warnings.extend(report.live_warnings);
    let renames = since
        .as_deref()
        .map(|rev| scope::likely_renames(ctx.env, root, rev, commit, config.timeout()))
        .transpose()
        .map_err(|error| (error.code, error.detail))?
        .unwrap_or_default();
    let ranked: Vec<_> = report.rows.iter().map(|(row, _)| row).collect();
    let (shown, total, overflow) = rows::cap(
        ranked.iter().copied(),
        &BigInt::from(config.limit()),
        args.strong_only,
    );
    let found: Vec<_> = report
        .rows
        .iter()
        .map(|(row, origin)| (row, *origin))
        .collect();
    let origins: BTreeMap<_, _> = found.iter().copied().collect();
    let identity = rows::db_identity(
        data,
        info.commit,
        &shown,
        Some(&found),
        branch.data().zip(branch.commit.as_deref()),
    )?;
    let rerank = rerank_status(args, config, &shown, |path| {
        data["files"].get(path).is_some()
            || branch
                .data()
                .is_some_and(|map| map["files"].get(path).is_some())
    });
    let plan = rows::rerun_plan(
        ranked
            .iter()
            .copied()
            .filter(|row| changed.contains(&row.target)),
    );
    let target_refs: Vec<_> = targets.iter().map(String::as_str).collect();
    let layers = scope::layers(
        &target_refs,
        &gate_status,
        identity["status"] == "available",
        graph_layer,
        branch_state(branch),
        &branch.reason,
    );
    let ambiguous: Vec<_> = report
        .ambiguous
        .iter()
        .map(|name| AmbiguousName {
            target: name.target.to_owned(),
            name: name.name.to_owned(),
            via: name.via.into(),
            files: name.files,
            limit: name.limit,
        })
        .collect();
    let gaps = coverage("worktree", &info)
        .chain(
            branch_map
                .iter()
                .flat_map(|map| coverage("default-branch", map)),
        )
        .collect::<Vec<_>>();
    let report_scope = scope::report(layers, &ambiguous, &renames, total, &gaps);
    let gate_refs: Vec<_> = gates
        .iter()
        .map(|gate| scope::GateRef {
            ledger: &gate.ledger,
            id: &gate.gate_id,
            check: &gate.check,
            expect: &gate.expect,
        })
        .collect();
    let checks: Vec<_> = config
        .fallback_checks()
        .iter()
        .map(String::as_str)
        .collect();
    let (fallback, changed_fallback) = if report_scope.complete {
        (Vec::new(), Vec::new())
    } else {
        let all = rows::rerun_plan(ranked.iter().copied());
        let strong: Vec<_> = all.iter().map(|item| item.source).collect();
        let changed_strong: Vec<_> = plan.iter().map(|item| item.source).collect();
        let changed: Vec<_> = changed.iter().map(String::as_str).collect();
        (
            scope::fallback(&gate_refs, &target_refs, &strong, &checks),
            scope::fallback(&gate_refs, &changed, &changed_strong, &checks),
        )
    };
    let first = format!(
        "{}={}",
        if commit.is_some() { "ref" } else { "worktree" },
        info.commit
    );
    let label = branch_label(branch);
    if args.json {
        let printed = shown
            .iter()
            .map(|row| rows::row_json(row, origins.get(row).copied()))
            .collect::<Result<Vec<_>, _>>()?;
        let changed_since = since.as_ref().map(|rev| {
            let entries: Vec<_> = plan.iter().map(|item| json!({
                "source": item.source, "line": item.line.map(|line| line.to_string().parse::<Value>().expect("integer")),
                "binding": item.binding, "targets": item.targets,
            })).collect();
            json!({"rev": rev, "files": changed, "rerun": entries, "fallback": changed_fallback})
        });
        let mut coverage_warnings = info.warnings.clone();
        coverage_warnings.extend(warnings.iter().cloned());
        let output = json!({
            "targets": targets, "map": info, "label": format!("{first} {label}"),
            "maps": {"worktree": {"commit": info.commit, "ref": args.revision},
                "default_branch": {"state": branch.state, "reason": branch.reason, "remote": branch.remote,
                    "branch": branch.branch, "ref": branch.reference(), "commit": branch.commit,
                    "label": label, "map": branch_map}},
            "rerank": rerank, "gates": gate_status, "db_impact": identity, "warnings": coverage_warnings,
            "scope": report_scope, "fallback": fallback, "rows": printed,
            "total": total, "shown": shown.len(), "overflow": overflow, "changed_since": changed_since,
        });
        return Ok(Output {
            stdout: format!(
                "{}\n",
                serde_json::to_string_pretty(&output).expect("JSON report")
            ),
            warnings,
        });
    }
    let count = targets.len();
    let mut listed = targets
        .iter()
        .take(5)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if count > 5 {
        write!(listed, " and {} more", count - 5).unwrap();
    }
    if listed.is_empty() {
        listed = "(nothing selected)".into();
    }
    let branch_details = branch_details(branch, label);
    let mut out = format!(
        "impact: {listed}\nmap: {} ({})\nmaps: {first} {branch_details}\nrerank={rerank}\ngates: {gate_status}\n{}\n",
        info.identity(),
        info.action,
        db_line(&identity)
    );
    if let Some(since) = &since {
        let count = changed.len();
        writeln!(
            out,
            "changed since {}: {count} file{}",
            &since[..12],
            if count == 1 { "" } else { "s" }
        )
        .unwrap();
        for item in &plan {
            let where_ = location(item.source, item.line);
            writeln!(
                out,
                "re-run: {where_} ({} {})",
                word(item.binding),
                item.targets.join(", ")
            )
            .unwrap();
        }
        if plan.is_empty() {
            out.push_str("re-run: nothing is bound to these files by pin or exec\n");
        }
    }
    for row in &shown {
        let only = if origins.get(row) == Some(&FoundIn::DefaultBranch) {
            "  [default-branch only]"
        } else {
            ""
        };
        writeln!(
            out,
            "{:<8}{:<10}{:<10}{}  {}  {}{only}",
            word(row.binding),
            word(row.layer),
            row.kind,
            location(&row.source, row.line.as_ref()),
            row.target,
            row.detail
        )
        .unwrap();
    }
    writeln!(out, "{}", report_scope.summary).unwrap();
    for line in scope::lines(&report_scope) {
        writeln!(out, "{line}").unwrap();
    }
    for FallbackCheck {
        source, check, why, ..
    } in fallback
    {
        let label = if source == scope::CONFIGURED {
            String::new()
        } else {
            format!("{source} ")
        };
        writeln!(out, "re-run (fallback): {label}{check} ({why})").unwrap();
    }
    writeln!(
        out,
        "total={total} shown={} overflow={overflow}",
        shown.len()
    )
    .unwrap();
    Ok(Output {
        stdout: out,
        warnings,
    })
}

fn location(source: &str, line: Option<&BigInt>) -> String {
    line.map_or_else(|| source.to_owned(), |line| format!("{source}:{line}"))
}

fn word(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .expect("serialized row label")
        .as_str()
        .expect("row label")
        .to_owned()
}

fn rerank_status(
    args: &Args<'_>,
    config: &Config,
    shown: &[&Row],
    is_known_file: impl Fn(&str) -> bool,
) -> &'static str {
    if args.no_rerank {
        return "unused(disabled-by-brief)";
    }
    if !config.rerank() {
        return "unused(not-enabled)";
    }
    let Some(limit) = config.score_limit() else {
        return "unused(not-configured)";
    };
    if args.offline {
        "unused(offline)"
    } else if impact_order::candidate_labels(shown, is_known_file, limit).is_empty() {
        "unused(no-candidates)"
    } else {
        "unused(native-impact-score-unavailable)"
    }
}

fn coverage<'a>(name: &'static str, info: &'a MapInfo<'_>) -> impl Iterator<Item = Gap> + 'a {
    let gap = |kind: &str, detail, fields| Gap {
        kind: kind.into(),
        detail,
        fields,
    };
    info.excluded_paths.iter().map(move |path| {
        gap("excluded-path", format!("OAH_IMPACT_INCOMPLETE: {name} map excludes symlink input {path}; replace it with a regular repository file and run oah impact refresh"),
            BTreeMap::from([("map".into(), json!(name)), ("file".into(), json!(path))]))
    }).chain(info.sql_unparsed.iter().map(move |region| {
        let file = region["file"].as_str().unwrap_or_default();
        let reason = region["reason"].as_str().unwrap_or_default();
        let line = &region["line"];
        let mut fields: BTreeMap<_, _> = region.as_object().into_iter().flatten().map(|(key, value)| (key.clone(), value.clone())).collect();
        fields.insert("map".into(), json!(name));
        gap("sql-unparsed", format!("OAH_IMPACT_SQL_UNPARSED: {name} map {file}:{line}: {reason}; review this SQL region manually for dependencies before selecting checks"), fields)
    }))
}

fn branch_state(branch: &DefaultBranch) -> &'static str {
    match branch.state {
        State::Fresh => "fresh",
        State::Stale => "stale",
        State::Unavailable => "unavailable",
    }
}

fn branch_label(branch: &DefaultBranch) -> String {
    if branch.state == State::Fresh {
        format!(
            "default-branch={}",
            branch.commit.as_deref().unwrap_or_default()
        )
    } else {
        format!("default-branch={}({})", branch_state(branch), branch.reason)
    }
}

fn branch_details(branch: &DefaultBranch, mut label: String) -> String {
    if let Some(commit) = &branch.commit {
        if branch.state == State::Stale {
            write!(label, " last-fetched={commit}").unwrap();
        }
        if let Some((remote, name)) = branch.remote.as_ref().zip(branch.branch.as_ref()) {
            write!(label, " ref={remote}/{name}").unwrap();
        }
    }
    label
}

fn branch_warning(branch: &DefaultBranch) -> Option<String> {
    if branch.state == State::Fresh {
        return None;
    }
    let remote = branch.remote.as_deref().unwrap_or("origin");
    let hint = match branch.reason.as_str() {
        "offline" => "drop --offline when the network is back".into(),
        "no-refresh" => "drop --no-refresh to fetch it".into(),
        "refresh_default_branch=false" => {
            "set [impact] refresh_default_branch = true in .oah/config.toml".into()
        }
        "no remote" => {
            "add one with git remote add origin <url> if this project has a shared repository"
                .into()
        }
        "cache cleanup pending" => {
            "wait for the earlier query to stop, check impact cache permissions, then retry".into()
        }
        "default branch lookup failed" => format!(
            "check git ls-remote --symref {remote} HEAD, restore the remote's symbolic HEAD, then retry"
        ),
        reason if reason.starts_with("map failed") => {
            "run oah impact refresh, then retry the query".into()
        }
        _ => format!("run git fetch {remote} yourself to see why, then retry"),
    };
    let reason = &branch.reason;
    Some(if branch.state == State::Stale {
        let name = branch.branch.as_deref().unwrap_or_default();
        let commit = branch.commit.as_deref().unwrap_or_default();
        format!(
            "OAH_IMPACT_DEFAULT_BRANCH_STALE: the default branch {remote}/{name} was not fetched ({reason}), so impact used the last fetched commit {}; checks added to the default branch since then are missing. To refresh it, {hint}.",
            &commit[..12]
        )
    } else {
        format!(
            "OAH_IMPACT_DEFAULT_BRANCH_UNAVAILABLE: no fetched default branch to compare with ({reason}), so impact answered from the worktree map only. To add it, {hint}."
        )
    })
}

fn db_line(identity: &Value) -> String {
    let field = |key| identity[key].as_str().unwrap_or_default();
    if field("status") != "available" {
        "db-impact: unavailable (no SQL migrations found)".into()
    } else if let Some(maps) = identity.get("maps") {
        let maps = [
            ("worktree", "worktree"),
            ("default_branch", "default-branch"),
        ]
        .into_iter()
        .filter_map(|(key, label)| {
            maps.get(key).map(|map| {
                format!(
                    "{label}=(commit={} graph={})",
                    map["commit"].as_str().unwrap_or_default(),
                    map["graph"].as_str().unwrap_or_default()
                )
            })
        })
        .collect::<Vec<_>>()
        .join(" ");
        format!("db-impact: {maps} merged-output={}", field("merged_output"))
    } else {
        format!(
            "db-impact: commit={} graph={} output={}",
            field("commit"),
            field("graph"),
            field("output")
        )
    }
}
