use super::public::{emit, toolkit_context};
use crate::cmd::{ENVIRONMENT, REFUSED, USAGE, capabilities::redact};
use oah_core::config::{AgentId, SourceConfig, SourceTable, SourceValue, Value as Setting};
use oah_core::design_coverage::{self, Evidence, review_seed_source};
use oah_core::design_sources::source_license_allow;
use oah_core::fsx::{Fingerprint, read_optional};
use oah_core::intent::python_repr;
use oah_core::lease_document::read_design_context;
use oah_core::net::{HttpsTransport, NetError, Request, Response, Transport};
use oah_core::paths::Env;
use oah_core::registry::github::GitHub;
use oah_core::review::license::{EligibilityStatus, SUPPORTED};
use oah_core::review::record::ReviewStatus;
use oah_core::review::{
    FailReason, Failure, ReviewError, ReviewOutcome, ReviewRequest, ReviewedSkillV1, Store, commit,
    hit_paths, prepare,
};
use oah_core::skills::candidates;
use serde::Serialize;
use serde_json::{Map, Value, json, value::RawValue};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

const USAGE_TEXT: &str = "usage: oah skills review [-h] (--hit QUERY_ID:N | --seed ID |
                         --github OWNER/REPO | --update REVIEW_ID |
                         --links P/D) [--path PATH] [--json]
";
const HELP: &str = "
options:
  -h, --help           show this help message and exit
  --hit QUERY_ID:N     result N of a stored search
  --seed ID            a catalog seed such as S1
  --github OWNER/REPO  a GitHub repository (with --path)
  --update REVIEW_ID   check a reviewed source again
  --links P/D          check again every reviewed skill the design's current
                       coverage links; a moved upstream becomes a proposal,
                       never a pin change
  --path PATH          with --github: the skill folder inside the repository
  --json               print machine-readable JSON
";
const OPTIONS: [&str; 8] = [
    "--help", "--hit", "--seed", "--github", "--update", "--links", "--path", "--json",
];
const CHECK_LIMIT: usize = 16;
const OUTCOMES: [&str; 4] = ["unchanged", "changed", "failed", "deferred"];
const LINK_ACTION: &str =
    "read the new review, then link it in the coverage and accept the design to move the pin";
type Diagnostic = (u8, String);

pub(super) fn help() -> ExitCode {
    emit(io::stdout(), &format!("{USAGE_TEXT}{HELP}"));
    ExitCode::SUCCESS
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let options = match parse(args) {
        Ok(Some(options)) => options,
        Ok(None) => return help(),
        Err((_, message)) => {
            emit(io::stderr(), &format!("{message}\n"));
            return ExitCode::from(USAGE);
        }
    };
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            emit(io::stderr(), &format!("{error}\n"));
            return ExitCode::from(ENVIRONMENT);
        }
    };
    match execute(&env, options, &HttpsTransport::new()) {
        Ok(output) => {
            emit(io::stdout(), &output.stdout);
            emit(io::stderr(), &output.stderr);
            ExitCode::from(output.code)
        }
        Err((code, message)) => {
            emit(io::stderr(), &format!("{}\n", redact(&env, message)));
            ExitCode::from(code)
        }
    }
}

struct Options {
    source: String,
    value: String,
    path: Option<String>,
    json: bool,
}

fn parse(args: &[OsString]) -> Result<Option<Options>, Diagnostic> {
    let error = |message: &str| {
        (
            USAGE,
            format!("{USAGE_TEXT}oah skills review: error: {message}"),
        )
    };
    let mut source = None::<(&str, String)>;
    let mut path = None;
    let mut json = false;
    let mut unknown = Vec::new();
    let mut words = args.iter().map(|word| word.to_string_lossy()).peekable();
    while let Some(word) = words.next() {
        if word == "--" {
            unknown.push(word);
            unknown.extend(words);
            break;
        }
        if let Some(suffix) = word.strip_prefix("-h") {
            if suffix.bytes().all(|byte| byte == b'h') {
                return Ok(None);
            }
            return Err(error(&format!(
                "argument -h/--help: ignored explicit argument {}",
                python_repr(suffix.strip_prefix('=').unwrap_or(suffix))
            )));
        }
        let (name, attached) = word
            .split_once('=')
            .map_or((&*word, None), |(name, value)| (name, Some(value)));
        let option = if let Some(option) = OPTIONS.into_iter().find(|&option| name == option) {
            option
        } else {
            let matches: Vec<_> = OPTIONS
                .into_iter()
                .filter(|option| {
                    name.starts_with("--") && name.len() > 2 && option.starts_with(name)
                })
                .collect();
            match matches.as_slice() {
                [option] => *option,
                [] => {
                    unknown.push(word);
                    continue;
                }
                _ => {
                    return Err(error(&format!(
                        "ambiguous option: {word} could match {}",
                        matches.join(", ")
                    )));
                }
            }
        };
        if matches!(option, "--help" | "--json") {
            if let Some(value) = attached {
                let label = if option == "--help" {
                    "-h/--help"
                } else {
                    option
                };
                return Err(error(&format!(
                    "argument {label}: ignored explicit argument {}",
                    python_repr(value)
                )));
            }
            if option == "--help" {
                return Ok(None);
            }
            json = true;
            continue;
        }
        let value = match attached {
            Some(value) => value.to_owned(),
            None if words.peek().is_some_and(|next| positional_value(next)) => {
                words.next().expect("peeked argument").into_owned()
            }
            None => return Err(error(&format!("argument {option}: expected one argument"))),
        };
        if option == "--path" {
            path = Some(value);
            continue;
        }
        if let Some((previous, _)) = &source
            && *previous != option
        {
            return Err(error(&format!(
                "argument {option}: not allowed with argument {previous}"
            )));
        }
        source = Some((option, value));
    }
    let (source, value) = source.ok_or_else(|| {
        error("one of the arguments --hit --seed --github --update --links is required")
    })?;
    if !unknown.is_empty() {
        return Err((
            USAGE,
            format!(
                "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}",
                unknown.join(" ")
            ),
        ));
    }
    Ok(Some(Options {
        source: source.to_owned(),
        value,
        path,
        json,
    }))
}

fn positional_value(word: &str) -> bool {
    word.strip_prefix('-').is_none_or(|rest| {
        rest.split_once('.').map_or_else(
            || rest.bytes().all(|byte| byte.is_ascii_digit()),
            |(integer, fraction)| {
                !fraction.is_empty()
                    && integer
                        .bytes()
                        .chain(fraction.bytes())
                        .all(|byte| byte.is_ascii_digit())
            },
        )
    })
}

#[derive(Default)]
struct Output {
    code: u8,
    stdout: String,
    stderr: String,
}

fn usage(message: impl std::fmt::Display) -> Diagnostic {
    (REFUSED, format!("OAH_SKILLS_USAGE: {message}"))
}

fn environment(error: impl std::fmt::Display) -> Diagnostic {
    (ENVIRONMENT, error.to_string())
}

fn execute(env: &Env, options: Options, transport: &dyn Transport) -> Result<Output, Diagnostic> {
    if env.var("OAH_WORKER").is_some_and(|value| value == "1") {
        return Err((REFUSED, "OAH_SKILLS_WORKER_REFUSED: dispatched workers do not run oah skills review; nothing was searched, fetched or read. Skills reach a worker only through its run's managed bundle (oah skills read --run RUN --item N)".into()));
    }
    let (repo, state, _) = toolkit_context(env).map_err(environment)?;
    let (admission, allow) = Admission::open(&repo.root)?;
    let store = Store::project_discovery(&state);
    let mut review = Reviewer {
        store: &store,
        allow: &allow,
        admission,
        transport,
        remaining: CHECK_LIMIT,
    };

    let path = options.path.as_deref().filter(|path| !path.is_empty());
    let source = options.source.as_str();
    let value = options.value.as_str();
    if path.is_some() && !(source == "--github" && !value.is_empty()) {
        return Err(usage("--path goes with --github OWNER/REPO"));
    }
    let outcome = match (source, value) {
        ("--links", value) if !value.is_empty() => {
            return refresh_links(env, &repo.root, &state, value, options.json, review);
        }
        ("--github", value) if !value.is_empty() => {
            let path = path.ok_or_else(|| {
                usage("--github needs --path, the skill folder inside the repository")
            })?;
            review.check(
                value,
                path,
                &candidate("github", Value::Null, Value::Null, Value::Null),
            )
        }
        ("--seed", value) if !value.is_empty() => {
            let (repo, path) = review_seed_source(value).ok_or_else(|| {
                usage(format!(
                    "unknown seed {}; oah skills find --provider seed lists them",
                    python_repr(value)
                ))
            })?;
            review.check(
                repo,
                path,
                &candidate("seed", Value::Null, Value::Null, json!(value)),
            )
        }
        ("--hit", value) if !value.is_empty() => check_hit(&state, value, &mut review)?,
        _ => {
            let id = if source == "--update" { value } else { "None" };
            let old = store
                .review(id)
                .map_err(environment)?
                .ok_or_else(|| usage(format!("{id} is not a stored review")))?;
            review.update(&old)
        }
    }
    .map_err(CheckError::diagnostic)?;
    Ok(print_review(&outcome, &allow, options.json))
}

fn policy(config: &SourceConfig) -> Result<Vec<String>, Diagnostic> {
    let mut discovery = SourceTable::new();
    for (key, value) in [
        ("enabled", Setting::Boolean(true)),
        ("provider", Setting::String("skills-sh".into())),
        ("cache_hours", Setting::Float(24.0)),
        ("max_queries", Setting::Integer(4)),
        ("license_allow", Setting::Array(Vec::new())),
    ] {
        discovery.insert(key, SourceValue::from(value));
    }
    let mut defaults = SourceTable::new();
    defaults.insert("discovery", SourceValue::from(discovery));
    defaults.insert("pins", SourceValue::from(Setting::Array(Vec::new())));
    defaults.insert(
        "update_interval_days",
        SourceValue::from(Setting::Integer(1)),
    );
    for key in [
        "mode",
        "telemetry",
        "attach_max_bytes",
        "exclude",
        "extra_rules",
        "file_kinds",
        "rules",
        "codex_plugin_cache",
        "auto_update",
        "size_jump_ratio",
        "size_jump_min_bytes",
        "review",
    ] {
        defaults.insert(key, SourceValue::None);
    }
    let settings = config.section("skills", &defaults).map_err(environment)?;
    fn leaf(value: Option<&SourceValue>) -> &Setting {
        match value {
            Some(SourceValue::Value(value)) => value.value(),
            _ => unreachable!("value default"),
        }
    }
    if leaf(settings.get("pins"))
        .as_array()
        .expect("array default")
        .iter()
        .any(|pin| pin.as_str().is_none())
    {
        return Err(environment(
            "OAH_CONFIG_INVALID: skills.pins must be an array of item names, such as [\"ponytail\"]; oah skills list shows the names",
        ));
    }
    if leaf(settings.get("update_interval_days"))
        .as_integer()
        .is_some_and(|n| n <= 0)
    {
        return Err(environment(
            "OAH_CONFIG_INVALID: skills.update_interval_days must be above 0; set auto_update = false to turn the check off",
        ));
    }
    let Some(SourceValue::Table(settings)) = settings.get("discovery") else {
        unreachable!("table default")
    };
    let value = |key| leaf(settings.get(key));
    let invalid =
        |detail: &str| environment(format!("OAH_CONFIG_INVALID: [skills.discovery] {detail}"));
    if !matches!(
        value("provider").as_str(),
        Some("seed" | "installed" | "skills-sh" | "none")
    ) {
        return Err(invalid(
            "provider is one of seed, installed, skills-sh, none",
        ));
    }
    if !value("max_queries")
        .as_integer()
        .is_some_and(|n| (0..=16).contains(&n))
    {
        return Err(invalid("max_queries is a whole number from 0 to 16"));
    }
    if value("cache_hours")
        .as_float()
        .or_else(|| value("cache_hours").as_integer().map(|n| n as f64))
        .is_some_and(|n| n < 0.0)
    {
        return Err(invalid("cache_hours is a number of hours, 0 or more"));
    }
    let allow = value("license_allow").as_array().expect("array default");
    if allow.is_empty() {
        return source_license_allow(config).map_err(environment);
    }
    allow.iter().map(|item| item.as_str().filter(|license| SUPPORTED.contains(license)).map(str::to_owned))
        .collect::<Option<Vec<_>>>().ok_or_else(|| environment(format!(
            "OAH_CONFIG_INVALID: .oah/config.toml: sources.license_allow must be a list drawn from {}; change it, or remove it to use the default",
            SUPPORTED.join(", ")
        )))
}

struct Admission {
    path: PathBuf,
    policy: Option<Fingerprint>,
    started: Instant,
}

impl Admission {
    fn open(root: &Path) -> Result<(Self, Vec<String>), Diagnostic> {
        let path = root.join(".oah/config.toml");
        let bytes = read_optional(&path).map_err(environment)?;
        let policy_digest = bytes.as_deref().map(Fingerprint::of);
        let location = bytes.as_ref().map(|_| path.as_path());
        let config =
            SourceConfig::parse(bytes.unwrap_or_default(), location, None).map_err(environment)?;
        let allow = policy(&config)?;
        Ok((
            Self {
                path,
                policy: policy_digest,
                started: Instant::now(),
            },
            allow,
        ))
    }

    fn check(&self) -> Result<(), Diagnostic> {
        let changed = |detail| {
            (
                REFUSED,
                format!("OAH_SKILL_NOT_DELIVERABLE(changed): {detail}; prepare again"),
            )
        };
        if self.started.elapsed() >= Duration::from_secs(300) {
            return Err(changed("the local admission expired"));
        }
        let bytes = read_optional(&self.path).map_err(environment)?;
        if bytes.as_deref().map(Fingerprint::of) != self.policy {
            return Err(changed("the local policy changed"));
        }
        Ok(())
    }
}

struct AdmittedTransport<'a> {
    admission: &'a Admission,
    inner: &'a dyn Transport,
    refused: Mutex<Option<Diagnostic>>,
}

impl Transport for AdmittedTransport<'_> {
    fn send(&self, request: &Request) -> Result<Response, NetError> {
        let mut refused = self.refused.lock().expect("local admission lock");
        if refused.is_none() {
            *refused = self.admission.check().err();
        }
        if refused.is_some() {
            return Err(NetError::Refused {
                failure: "blocked",
                detail: "local skill review admission changed".into(),
            });
        }
        drop(refused);
        self.inner.send(request)
    }
}

enum CheckError {
    Command(Diagnostic),
    Review(ReviewError),
}

impl CheckError {
    fn diagnostic(self) -> Diagnostic {
        match self {
            Self::Command(error) => error,
            Self::Review(error) => (
                if error.environment() {
                    ENVIRONMENT
                } else {
                    REFUSED
                },
                error.to_string(),
            ),
        }
    }
}

struct Reviewer<'a> {
    store: &'a Store,
    allow: &'a [String],
    admission: Admission,
    transport: &'a dyn Transport,
    remaining: usize,
}

impl Reviewer<'_> {
    fn check(
        &mut self,
        repo: &str,
        path: &str,
        candidate: &Map<String, Value>,
    ) -> Result<ReviewOutcome, CheckError> {
        self.admission.check().map_err(CheckError::Command)?;
        self.remaining = self.remaining.checked_sub(1).ok_or_else(|| CheckError::Command((REFUSED,
            "OAH_SKILL_NOT_DELIVERABLE(admission): the admitted search/collector request budget is spent; nothing was sent".into())))?;
        let guarded = AdmittedTransport {
            admission: &self.admission,
            inner: self.transport,
            refused: Mutex::new(None),
        };
        let result = prepare(
            self.store,
            &GitHub::new(&guarded, None),
            &ReviewRequest {
                repo,
                path,
                candidate,
                allow: self.allow,
                now: SystemTime::now(),
            },
        );
        if let Some(error) = guarded.refused.into_inner().expect("local admission lock") {
            return Err(CheckError::Command(error));
        }
        self.admission.check().map_err(CheckError::Command)?;
        let failed = |error| match error {
            Failure::Review(error) => CheckError::Review(error),
            Failure::Store(error) => CheckError::Command(environment(error)),
        };
        commit(self.store, result.map_err(failed)?, &AgentId::ALL).map_err(failed)
    }

    fn update(&mut self, old: &ReviewedSkillV1) -> Result<ReviewOutcome, CheckError> {
        let locator = &old.source.locator;
        let repo = locator.strip_prefix("https://github.com/").ok_or_else(|| {
            CheckError::Review(ReviewError::SourceUnsupported(format!(
                "{} is not a GitHub locator",
                python_repr(locator)
            )))
        })?;
        let repo = repo.strip_suffix(".git").unwrap_or(repo).trim_matches('/');
        let saved = &old.candidate;
        self.check(
            repo,
            &old.source.path,
            &candidate(
                saved.provider.clone(),
                saved.query_id.clone(),
                saved.hit.clone(),
                saved.seed.clone(),
            ),
        )
    }
}

fn candidate(
    provider: impl Into<Value>,
    query_id: Value,
    hit: Value,
    seed: Value,
) -> Map<String, Value> {
    Map::from_iter([
        ("provider".into(), provider.into()),
        ("query_id".into(), query_id),
        ("hit".into(), hit),
        ("seed".into(), seed),
    ])
}

fn check_hit(
    state: &Path,
    selector: &str,
    review: &mut Reviewer<'_>,
) -> Result<Result<ReviewOutcome, CheckError>, Diagnostic> {
    let missing = || {
        usage(format!(
            "{selector} is not a stored search result; use QUERY_ID:N from oah skills find --json"
        ))
    };
    let (id, number) = selector.rsplit_once(':').ok_or_else(missing)?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(missing());
    }
    let query = candidates::stored_query(state, id)
        .map_err(environment)?
        .ok_or_else(missing)?;
    let hit = number
        .parse::<usize>()
        .ok()
        .and_then(|number| query["hits"].get(number))
        .filter(|_| query["outcome"] == "ok")
        .ok_or_else(missing)?;
    let repo = hit["source"].as_str().expect("verified source");
    let name = hit["name"].as_str().expect("verified name");
    if !repo.split_once('/').is_some_and(|(owner, repo)| {
        !owner.is_empty()
            && !repo.is_empty()
            && owner
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && repo
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    }) {
        return Ok(Err(CheckError::Review(ReviewError::SourceUnsupported(
            format!(
                "the hit's source {} is not an owner/repo GitHub name",
                python_repr(repo)
            ),
        ))));
    }
    let candidate = candidate(
        query["provider"].clone(),
        json!(id),
        hit.clone(),
        Value::Null,
    );
    for path in hit_paths(name) {
        match review.check(repo, &path, &candidate) {
            Err(CheckError::Review(error))
                if error.reason() == Some(FailReason::PathUnresolved) => {}
            result => return Ok(result),
        }
    }
    Ok(Err(CheckError::Review(ReviewError::Failed {
        reason: FailReason::PathUnresolved,
        detail: format!(
            "{repo} has no skill folder for {} at skills/<name> or <name>; review it with --github OWNER/REPO --path PATH",
            python_repr(name)
        ),
    })))
}

fn json_output(value: &impl Serialize) -> String {
    format!(
        "{}\n",
        serde_json::to_string_pretty(value).expect("serializable skill review")
    )
}

fn word(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .expect("serializable review word")
        .as_str()
        .unwrap_or("None")
        .to_owned()
}

fn print_review(outcome: &ReviewOutcome, allow: &[String], json: bool) -> Output {
    let mut output = Output::default();
    let record = &outcome.record;
    let source = &record.source;
    let expression = record
        .license
        .expression
        .as_deref()
        .filter(|text| !text.is_empty());
    let eligibility = word(record.license.eligibility);
    if json {
        output.stdout = json_output(record);
    } else {
        let hosts: Vec<_> = record.compatibility.hosts.iter().map(word).collect();
        let _ = writeln!(
            output.stdout,
            "OAH_SKILL_REVIEW {} {} {} {}@{}:{} license={}/{} hosts={}",
            record.id,
            word(record.status),
            record.frontmatter.name.as_deref().unwrap_or("None"),
            source.locator,
            source.commit.as_deref().unwrap_or("None"),
            source.path,
            expression.unwrap_or("unknown"),
            eligibility,
            hosts.join(",")
        );
        for problem in &record.compatibility.problems {
            let _ = writeln!(output.stdout, "  problem: {problem}");
        }
        for flag in &record.screening.flags {
            let _ = writeln!(
                output.stdout,
                "  flagged line {}: {} (kept as data, never followed)",
                flag.line,
                word(flag.kind)
            );
        }
    }
    if outcome.unchanged {
        let _ = writeln!(output.stderr, "OAH_SKILL_REVIEW unchanged {}", record.id);
    }
    let code = ReviewError::REVIEW_FAILED;
    if record.status != ReviewStatus::Reviewed {
        let _ = writeln!(
            output.stderr,
            "{code}({}): the review is kept as evidence and cannot be linked",
            word(record.reason)
        );
        output.code = REFUSED;
    } else if record.license.eligibility != EligibilityStatus::Eligible {
        let allow = allow
            .iter()
            .map(|license| python_repr(license))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            output.stderr,
            "{code}(license): {} is {eligibility} under license_allow [{allow}]; the review cannot be linked",
            expression.unwrap_or("no recognized license")
        );
        output.code = REFUSED;
    }
    output
}

#[derive(Serialize)]
struct LinkRow {
    stage: &'static str,
    need_id: Value,
    skill: Value,
    review: String,
    commit: Value,
    outcome: &'static str,
    proposal: Option<Proposal>,
    detail: Option<String>,
    environment: bool,
}

#[derive(Serialize)]
struct Proposal {
    review: String,
    commit: Option<String>,
    status: ReviewStatus,
    eligibility: EligibilityStatus,
    action: &'static str,
}

#[derive(Serialize)]
struct DesignRef<'a> {
    project: &'a str,
    design: &'a str,
    revision: Box<RawValue>,
    digest: String,
}

fn refresh_links(
    env: &Env,
    root: &Path,
    state: &Path,
    selector: &str,
    json: bool,
    mut review: Reviewer<'_>,
) -> Result<Output, Diagnostic> {
    let (project, design) = selector
        .split_once('/')
        .ok_or_else(|| usage("--design is PROJECT/DESIGN, such as acme/booking"))?;
    let (revision, digest, coverage) =
        read_design_context(env, root, state, project, design, |context| {
            let (revision, texts) = context.current_snapshot();
            (
                revision.revision.to_string(),
                revision.digest.clone(),
                design_coverage::read(texts, "en"),
            )
        })
        .map_err(|error| (error.exit_code(), error.to_string()))?;
    let coverage = coverage.map_err(|error| (REFUSED, error.to_string()))?;
    let evidence = Evidence::read(root, state, &coverage, None);
    let mut seen = HashSet::new();
    let linked: Vec<_> = design_coverage::links(&coverage, &evidence)
        .into_iter()
        .filter(|linked| {
            linked.link["status"] == "linked"
                && linked.link["review"]
                    .as_str()
                    .is_some_and(|id| seen.insert(id.to_owned()))
        })
        .collect();
    let budget = linked.len().min(CHECK_LIMIT);
    review.remaining = budget;
    let mut rows = Vec::with_capacity(linked.len());
    for item in linked {
        let link = item.link;
        let id = link["review"].as_str().expect("linked review ID");
        let mut row = LinkRow {
            stage: item.stage,
            need_id: link["need_id"].clone(),
            skill: link["skill"].clone(),
            review: id.into(),
            commit: link["pin"]["commit"].clone(),
            outcome: "deferred",
            proposal: None,
            detail: None,
            environment: false,
        };
        if review.remaining == 0 {
            row.detail = Some(format!("over this refresh's budget of {budget} checks"));
        } else {
            let old = &evidence.reviews[id];
            match review.update(old) {
                Ok(fresh) if design_coverage::review_pin(&fresh.record) == link["pin"] => {
                    row.outcome = "unchanged"
                }
                Ok(fresh) => {
                    let fresh = fresh.record;
                    row.outcome = "changed";
                    row.proposal = Some(Proposal {
                        review: fresh.id,
                        commit: fresh.source.commit,
                        status: fresh.status,
                        eligibility: fresh.license.eligibility,
                        action: LINK_ACTION,
                    });
                }
                Err(CheckError::Review(error)) if error.reason().is_some() => {
                    row.outcome = "failed";
                    row.environment = error.environment();
                    row.detail = Some(redact(env, error.to_string()));
                }
                Err(error) => return Err(error.diagnostic()),
            }
        }
        rows.push(row);
    }
    let code = if rows.iter().any(|row| row.outcome == "failed") {
        ENVIRONMENT
    } else {
        0
    };
    let stdout = if json {
        #[derive(Serialize)]
        struct Refresh<'a> {
            version: u8,
            design: DesignRef<'a>,
            links: Vec<LinkRow>,
        }
        let design = DesignRef {
            project,
            design,
            revision: RawValue::from_string(revision).expect("decimal revision"),
            digest,
        };
        json_output(&Refresh {
            version: 1,
            design,
            links: rows,
        })
    } else {
        let mut text = String::new();
        for row in &rows {
            let skill = row.skill.as_str().unwrap_or("None");
            let stage = row.stage;
            if let Some(proposal) = &row.proposal {
                let _ = writeln!(
                    text,
                    "{skill} ({stage}): upstream moved from {} to {}; proposed review {} ({}, license {}): {}",
                    row.commit.as_str().unwrap_or("None"),
                    proposal.commit.as_deref().unwrap_or("None"),
                    proposal.review,
                    word(proposal.status),
                    word(proposal.eligibility),
                    proposal.action
                );
            } else if let Some(detail) = &row.detail {
                let _ = writeln!(
                    text,
                    "{skill} ({stage}): {}, not checked: {detail}",
                    row.outcome
                );
            }
        }
        let counts = OUTCOMES.map(|word| {
            format!(
                "{word} {}",
                rows.iter().filter(|row| row.outcome == word).count()
            )
        });
        let _ = writeln!(
            text,
            "OAH_SKILL_LINKS {project}/{design} r{revision}: {}",
            counts.join(", ")
        );
        text
    };
    Ok(Output {
        code,
        stdout,
        stderr: String::new(),
    })
}

#[cfg(test)]
mod tests;
