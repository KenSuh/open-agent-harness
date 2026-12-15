use std::ffi::OsStr;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value};

use crate::fsx::{scratch, skill_publish::Folder};
use crate::proc::Output;
use crate::proc::tree::{TreeError, TreeRun, run_tree};

use super::super::wiki_manifest::validate_manifest;
use super::super::wiki_mirror_reader::verify_mirror;
use super::super::wiki_ollama_http::Ollama;
use super::super::wiki_ollama_metadata::model_names;
use super::super::wiki_result_projection::project;
use super::super::wiki_state_acquisition::{
    MANIFEST_LIMIT, check_generation_child,
    query::{LockError, QueryLock},
    read_generation_manifest,
};
use super::super::wiki_state_decode::decode_state_record;
use super::reply::desktop_hit;
use super::{
    Ctx, Error, Records, Request, STATE, Stop, USAGE, WikiIndexDevice, WikiIndexHit,
    WikiIndexResult, cancelled, describe, source, text, tool, wiki_state,
};

#[path = "brain.rs"]
mod brain;

const BUSY: super::Problem = (
    "OAH_WIKI_INDEX_BUSY",
    "Wait for the other local index action to finish.",
);
const MODEL_CHANGED: super::Problem = (
    "OAH_WIKI_INDEX_MODEL_CHANGED",
    "Refresh the index for the current embedding model.",
);

pub(super) struct Search<'a> {
    pub(super) ctx: &'a Ctx<'a>,
    pub(super) request: &'a Request<'a>,
    pub(super) selection: &'a text::Selection,
    pub(super) query: &'a str,
    pub(super) snapshot: Option<&'a source::Snapshot>,
    pub(super) model: &'a str,
    pub(super) device: &'a WikiIndexDevice,
    pub(super) git: &'a Path,
    pub(super) outside_repo: &'a dyn Fn(&Path) -> bool,
    pub(super) check: &'a dyn Fn() -> Result<(), Error>,
}

impl Search<'_> {
    pub(super) fn query(
        &self,
        program: &Path,
        observed: Result<Records, wiki_state::Error>,
        reply: &mut WikiIndexResult,
    ) -> Result<(Vec<WikiIndexHit>, bool), Stop> {
        let entry = (!self.device.bun_entry.is_empty()).then(|| Path::new(&self.device.bun_entry));
        let qualify = || tool::qualify_command(program, entry, &|path| !(self.outside_repo)(path));
        qualify()?;
        let observed = observed?;
        let active = observed.active(&observed.select(), &self.selection.dir)?;
        let (model, resolved) =
            model_names(self.model).map_err(|error| tool::ollama_problem(error.code()))?;
        let _ = stored_model(active, &resolved)?;
        if self.query.starts_with('-') {
            return Err(USAGE.into());
        }
        (self.check)()?;
        let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, self.device.ollama_port));
        let served = Ollama::new(endpoint)
            .and_then(|ollama| ollama.listed_model(model))
            .map_err(|error| tool::ollama_problem(error.code()))?;
        (self.check)()?;

        wiki_state::with_selected_state(
            self.ctx.session,
            self.request.project_id,
            |state_path, state, id| {
                if !(self.outside_repo)(state_path) {
                    return Err(STATE.into());
                }
                let lock =
                    QueryLock::acquire(state, id, self.ctx.cancel).map_err(
                        |error| match error {
                            LockError::Busy => BUSY.into(),
                            LockError::Cancelled => Stop::from(cancelled()),
                            LockError::State => STATE.into(),
                        },
                    )?;
                (self.check)()?;
                let saved = lock.read()?;
                let records = Records::decode(&saved)?;
                let selected = records.select();
                *reply = describe(&selected, self.snapshot, Some(model));
                let active = records.active(&selected, &self.selection.dir)?;
                let stored = stored_model(active, &resolved)?;
                if stored["digest"].as_str() != Some(served.digest.as_str()) {
                    return Err(MODEL_CHANGED.into());
                }
                let generation = saved.generation.ok_or(STATE)?;
                let name = active
                    .get("generation")
                    .and_then(Value::as_str)
                    .ok_or(STATE)?;
                let generation_path = state_path
                    .join("wiki-index")
                    .join(id)
                    .join("generations")
                    .join(name);
                let manifest =
                    decode_state_record(&generation.manifest, MANIFEST_LIMIT).map_err(|_| STATE)?;
                let worktree = self.request.root.to_str().ok_or(STATE)?;
                let checked = validate_manifest(
                    &selected,
                    &manifest,
                    worktree,
                    &self.selection.dir,
                    source::RELEASED_LIMITS,
                )
                .map_err(|_| STATE)?;
                let directory = Folder::open_bound(&generation_path, generation.directory)
                    .map_err(|_| STATE)?;
                let mirror = directory
                    .folder_for_security_check("mirror")
                    .map_err(|_| STATE)?;
                let home = directory
                    .folder_for_security_check("home")
                    .map_err(|_| STATE)?;
                let home_path = generation_path.join("home");
                check_generation_child(mirror.handle())?;
                check_generation_child(home.handle())?;
                brain::check(&home, &home_path, stored)?;

                let (executable, entry) = qualify()?;
                let scratch = scratch::create_scoped(self.ctx.env, |base| {
                    (self.outside_repo)(base) && !tool::inside(base, state_path)
                })
                .ok_or(STATE)?;
                let scratch = scratch.environment_path();
                let vars = tool::tool_env(
                    self.ctx.env,
                    scratch,
                    &home_path,
                    [program, &executable, self.git],
                    &format!("http://{endpoint}/v1"),
                    &|path| !(self.outside_repo)(path),
                )
                .ok_or(STATE)?;
                lock.check()?;
                home.check().map_err(|_| STATE)?;
                mirror.check().map_err(|_| STATE)?;
                (self.check)()?;
                let output = self.run_tool(
                    TreeRun {
                        program: &executable,
                        args: &[],
                        env: &vars,
                        cwd: &scratch.join("work"),
                        deadline: Duration::from_secs(60),
                        stdout_limit: 1 << 20,
                        stderr_limit: 64 << 10,
                        grace: Duration::ZERO,
                    },
                    entry.as_deref(),
                )?;
                (self.check)()?;
                lock.check()?;
                home.check().map_err(|_| STATE)?;
                mirror.check().map_err(|_| STATE)?;
                if read_generation_manifest(directory.handle())? != generation.manifest {
                    return Err(STATE.into());
                }
                let stdout = std::str::from_utf8(&output.stdout).map_err(|_| tool::FAILED)?;
                let resolved = checked
                    .resolve(
                        stdout,
                        &String::from_utf8_lossy(&output.stderr),
                        &self.selection.dir,
                        |relative| {
                            self.selection
                                .exclude
                                .matches(&relative.split('/').collect::<Vec<_>>())
                        },
                    )
                    .map_err(|error| (error.code(), tool::FAILED.1))?;
                #[cfg(target_os = "macos")]
                let mirror_handle = mirror.handle();
                #[cfg(windows)]
                let mirror_handle = &mirror;
                let limits = source::RELEASED_LIMITS;
                let verified = verify_mirror(
                    &resolved,
                    mirror_handle,
                    limits.max_file_bytes,
                    limits.max_total_bytes,
                )
                .map_err(|_| STATE)?;
                let root = self
                    .request
                    .pin
                    .folder()
                    .map_err(|_| Error::from(crate::workflow::WorkflowError::ProjectChanged))?;
                let projected = project(
                    &resolved,
                    &verified,
                    self.query,
                    text::RESULT_LIMIT,
                    240,
                    |path, index, line| text::same_working_line(&root, path, index, line),
                )
                .map_err(|_| tool::FAILED)?;
                let hits = projected
                    .results
                    .iter()
                    .map(|hit| {
                        desktop_hit(hit.path, hit.line, &hit.title, hit.heading, &hit.snippet)
                    })
                    .collect::<Result<_, _>>()
                    .map_err(|_| STATE)?;
                mirror.check().map_err(|_| STATE)?;
                lock.check()?;
                (self.check)()?;
                Ok((hits, projected.truncated))
            },
        )
    }

    fn run_tool(&self, run: TreeRun<'_>, entry: Option<&Path>) -> Result<Output, Stop> {
        let mut args = Vec::with_capacity(17);
        if let Some(entry) = entry {
            args.extend([OsStr::new("run"), entry.as_os_str()]);
        }
        args.extend(
            [
                "query",
                self.query,
                "--json",
                "--source-id",
                "oah-wiki",
                "--no-expand",
                "--limit",
                "50",
                "--autocut",
                "false",
                "--token-budget",
                "100000",
                "--snippet-chars",
                "400",
            ]
            .map(OsStr::new),
        );
        match run_tree(&TreeRun { args: &args, ..run }, self.ctx.cancel) {
            Ok(output) if output.status.success() => Ok(output),
            Err(TreeError::Cancelled) => Err(cancelled().into()),
            Err(TreeError::Spawn(error)) if error.kind() == io::ErrorKind::NotFound => {
                Err(tool::MISSING.into())
            }
            _ => Err(tool::FAILED.into()),
        }
    }
}

fn stored_model<'a>(active: &'a Map<String, Value>, resolved: &str) -> Result<&'a Value, Stop> {
    let model = active.get("model").ok_or(STATE)?;
    if model["resolved"].as_str() != Some(resolved) {
        return Err(MODEL_CHANGED.into());
    }
    Ok(model)
}
