use std::io::{ErrorKind, Read};
use std::path::Path;

use serde_json::{Value, json};

use super::{Admission, AdmittedSkill, SkippedSkill, body};
use crate::capabilities::{Engine, assess::Stage};
use crate::config::{SourceConfig, SourceValue};
use crate::intent;
use crate::lease_document::{dispatch_design, with_lease_status_entries};
use crate::paths::{Env, Project, ProjectKind, user_home};
use crate::review::Store;
use crate::skills::roots::{DefaultRootOptions, KitCache, default_roots, kit_roots};
use crate::skills::task_needs::{self, DesignBasis, TaskBasis};
use crate::skills::task_selection::{SelectionError, context};
use context::packet::{DispatchPacket, Packet};

pub struct DispatchRequest<'a> {
    pub env: &'a Env,
    pub project: &'a Project,
    pub state: &'a Path,
    pub task: &'a str,
    pub engine: Engine,
    pub stage: Stage,
    pub needs_file: Option<&'a Path>,
    pub now: &'a str,
}

pub struct AdmittedDispatch {
    pub task: Value,
    pub design: Option<Value>,
    pub items: Vec<AdmittedSkill>,
    pub skipped: Vec<SkippedSkill>,
    pub(crate) answerable: bool,
}

pub fn admit_dispatch(request: &DispatchRequest<'_>) -> Result<AdmittedDispatch, SelectionError> {
    admit_with_budget(request, "OAH_CAPABILITIES_USAGE", |items| {
        body::check_budget(items, request.engine)
    })
    .map(|(admitted, ())| admitted)
}

pub(in crate::skills) fn admit_with_budget<T>(
    request: &DispatchRequest<'_>,
    usage_code: &str,
    check_budget: impl FnOnce(&[AdmittedSkill]) -> Result<T, SelectionError>,
) -> Result<(AdmittedDispatch, T), SelectionError> {
    let DispatchRequest {
        env,
        project,
        state,
        task,
        engine,
        stage,
        needs_file,
        now,
    } = *request;
    let ProjectKind::Git { common_dir } = &project.kind else {
        return Err(SelectionError::environment(
            "OAH_NOT_A_REPO: dispatch needs a Git worktree",
        ));
    };
    let root = &project.root;
    with_lease_status_entries(state, || now, |document, entries| {
        let no_lease = || SelectionError::refused(format!("{usage_code}: task {task} has no active lease; start it before planning"));
        let holder = entries.iter().find(|entry| entry.record.task.as_ref() == task.as_bytes() && !entry.stale && entry.core_field("intent").is_some_and(|intent| intent != "null")).ok_or_else(no_lease)?;
        let binding = holder.intent_binding()
            .map_err(|()| SelectionError::environment("OAH_STATE_UNSUPPORTED: invalid lease intent binding"))?
            .ok_or_else(no_lease)?;
        let agent: String = serde_json::from_str(holder.core_field("agent").unwrap_or("null")).map_err(SelectionError::environment)?;
        let id: String = serde_json::from_str(holder.core_field("id").unwrap_or("null")).map_err(SelectionError::environment)?;
        let generation = serde_json::from_str(holder.core_field("generation").unwrap_or("0")).map_err(SelectionError::environment)?;
        let settings = SourceConfig::load(root).and_then(|config| crate::skills::selection::settings_for(&config)).map_err(SelectionError::environment)?;
        let policy = context::discovery_policy(&settings)?;
        let DispatchPacket { packet, saved_source } =
            DispatchPacket::load(root, state, task, &binding.source)?;
        let bound = saved_source.as_deref()
            .filter(|source| *source != binding.source)
            .map(|_| Packet::read(root, &binding.source))
            .transpose();
        let lease_scope = holder.scope().map_err(SelectionError::environment)?;
        let normalized = intent::normalize_newlines(&packet.text);
        let paths = packet_scope(&normalized, &lease_scope);
        let axes = context::axes(&normalized, &paths)?;
        let axes = axes.iter().map(|(stage, axes)| (*stage, (axes.kind.as_str(), axes.risk.as_str()))).collect();
        let packet_design = bound.as_ref().ok()
            .and_then(|bound| bound.as_ref().unwrap_or(&packet).design.as_ref());
        let design = dispatch_design(request, common_dir, document, holder, packet_design, &agent);
        let accepted = design.coverage.as_ref().map_err(SelectionError::refused)?;
        let intent = packet.intent_value();
        let basis = TaskBasis {
            task, text: &packet.text, intent: &intent, scope: &paths, axes: &axes,
            lease: (&id, generation),
            design: accepted.as_ref().map(|(reference, content)| DesignBasis::from_accepted(reference, content)).transpose().map_err(|error| SelectionError::refused(error.to_string()))?,
            platform: task_needs::PLATFORM, bound: design.bound,
        };
        let needs: Vec<_> = match needs_file.filter(|path| !path.as_os_str().is_empty()) {
            Some(path) => {
                let raw = read_needs(&env.cwd().join(path))?;
                task_needs::parse_needs(&raw, &basis, &policy)?
                    .into_iter().filter(|need| need.as_value()["dispatch_stage"] == stage.as_str()).collect()
            }
            None => task_needs::derive(&basis, stage.as_str(), &policy)?,
        };
        let list = |key| match settings.get(key) {
            Some(SourceValue::Value(leaf)) => leaf.value().as_array().into_iter().flatten().filter_map(|value| value.as_str()).collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let kit = kit_roots(state, &list("pins"), None);
        let home = user_home(env).map_err(SelectionError::environment)?;
        let roots = default_roots(root, &home, env, DefaultRootOptions {
            kit_cache: Some(KitCache::Roots(&kit)), engine: Some(engine.as_str()), ..DefaultRootOptions::default()
        });
        let admission = Admission {
            engine, scope: &paths, exclude: &list("exclude"), roots: &roots, installed: Default::default(), store: Store::project_discovery(state)
        };
        let items = match &basis.design {
            Some(design) => admission.coverage(design.coverage(), &needs, stage)?,
            None => admission.selected(&basis, &needs, state)?,
        };
        let budget = check_budget(&items.delivered)?;
        let bound_packet = bound?;
        let worktree = holder.worktree();
        let worktree = std::str::from_utf8(&worktree).map(Path::new)
            .map_err(|_| SelectionError::invalid("stale", "the recorded worktree cannot be verified"))?;
        let is_active_root = |path: &Path| crate::paths::canonical_folder(path).is_ok_and(|path| path == *root);
        if stage != Stage::Review && !is_active_root(worktree) {
            return Err(SelectionError::refused(format!("OAH_WORKTREE_LEASE_MISMATCH: a mutating worker must run in the dispatcher's leased worktree ({}). Nothing was launched. Run oah call again with --worktree set to that exact path", worktree.display())));
        }
        for path in [worktree, root] {
            let checked = intent::Binding {
                source: &binding.source, id: &binding.id, revision_decimal: binding.revision_decimal,
                digest: &binding.digest, acs: &binding.acs,
            };
            let (status, reason) = intent::explain_binding_with(Some(checked), path, |source| {
                if stage == Stage::Review && path != root
                    && (!path.is_absolute()
                        || (!is_active_root(path) && crate::paths::verify_lease_worktree(env, path, common_dir).is_err()))
                {
                    return Err(intent::Problem::new(task_needs::INVALID_CODE, "the recorded worktree cannot be verified"));
                }
                context::packet::read_contained(path, source, source).map(|(_, text)| text)
            }).ok_or_else(|| SelectionError::invalid("stale", "the bound intent cannot be checked"))?;
            if status != "current" {
                return Err(SelectionError::refused(format!("OAH_INTENT_NOT_CURRENT: task {task} is bound to INTENT {}@r{} {} and that intent is {status}: {reason}. Nothing was launched. Restore {} as it was bound, or raise its Revision, accept it and rebind with oah start --task {task} --agent {agent} --packet {}; then call again", binding.id, binding.revision_decimal, binding.digest, binding.source, binding.source)));
            }
        }
        design.check.map_err(SelectionError::refused)?;
        if let Some(bound_packet) = bound_packet {
            let normalized = intent::normalize_newlines(&bound_packet.text);
            let paths = packet_scope(&normalized, &lease_scope);
            let axes = context::axes(&normalized, &paths)?;
            let axes = axes.iter().map(|(stage, axes)| (*stage, (axes.kind.as_str(), axes.risk.as_str()))).collect();
            let verification = TaskBasis {
                text: &bound_packet.text, intent: &bound_packet.intent_value(), scope: &paths, axes: &axes,
                ..basis
            };
            for need in &needs {
                task_needs::verify(need.as_value(), &verification, &policy)?;
            }
        }
        Ok((AdmittedDispatch {
            task: json!({"task": task, "lease": {"id": id, "generation": generation}, "intent": intent}),
            design: design.coverage.ok().flatten().map(|(reference, _)| reference),
            items: items.delivered, skipped: items.skipped,
            answerable: needs.iter().any(task_needs::answerable),
        }, budget))
    }).map_err(SelectionError::environment)?
}

fn packet_scope<'a>(normalized: &'a str, lease_scope: &'a [String]) -> Vec<&'a str> {
    let mut paths = context::packet_scope(normalized);
    if paths.is_empty() {
        paths.extend(lease_scope.iter().map(String::as_str));
    }
    paths
}

fn read_needs(path: &Path) -> Result<Vec<u8>, SelectionError> {
    let opened = std::fs::File::open(path);
    let result = opened.and_then(|file| {
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::new(
                ErrorKind::InvalidInput,
                "Is a directory",
            ));
        }
        let mut raw = Vec::new();
        file.take(task_needs::NEEDS_BYTES as u64 + 1)
            .read_to_end(&mut raw)?;
        Ok(raw)
    });
    result.map_err(|error| {
        let detail = if error.kind() == ErrorKind::NotFound {
            "No such file or directory".to_owned()
        } else {
            error
                .to_string()
                .split(" (os error ")
                .next()
                .unwrap_or_default()
                .to_owned()
        };
        SelectionError::invalid("malformed", format!("cannot read the needs file: {detail}"))
    })
}
