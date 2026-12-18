use super::{Ctx, lock, review::license_allow};
use crate::config::{AgentId, ProjectConfig};
use crate::dto::{
    ApplyProjectSkillDto, ApplyProjectSkillReq, ApplyProjectSkillStatus, ApplyUserSkillReq,
    SkillDestinationDto, SkillDestinationState, SkillDestinationsReq, SkillScopeDto, display_path,
};
use crate::error::{Error, ProjectSkillError, UserSkillError};
use crate::fsx::skill_publish::{
    Acquisition, Engine, ProjectRoot, PublishError, PublishStatus, ReviewBinding, SkillLeaf,
    UpdatePreview, UserRoot,
};
use crate::paths;
use crate::review::delivery::{
    DeliveryError, GitHubSkillSource, ReviewApproval, ReviewedSkillPayload, authorize,
};
use crate::review::{
    Store,
    gate::{GateDecision, ReasonKind},
    record::{ReviewStatus, policy_digest},
};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// The engines a reviewed skill can be installed for, in the order destinations are listed.
const ENGINES: [Engine; 2] = [Engine::Claude, Engine::Codex];

pub(super) fn agent_id(engine: Engine) -> AgentId {
    match engine {
        Engine::Claude => AgentId::Claude,
        Engine::Codex => AgentId::Codex,
    }
}

pub(super) fn refuse_home(root: &Path, home: &Path) -> Result<(), ProjectSkillError> {
    if same_directory(root, home).map_err(|_| ProjectSkillError::HomeUnverified)? {
        return Err(ProjectSkillError::HomeScope);
    }
    Ok(())
}

#[cfg(unix)]
fn same_directory(root: &Path, home: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    let (root, home) = (std::fs::metadata(root)?, std::fs::metadata(home)?);
    Ok(root.dev() == home.dev() && root.ino() == home.ino())
}

#[cfg(windows)]
fn same_directory(root: &Path, home: &Path) -> io::Result<bool> {
    use winapi_util::{Handle, file::information};

    let (root, home) = (Handle::from_path_any(root)?, Handle::from_path_any(home)?);
    let (root, home) = (information(root.as_file())?, information(home.as_file())?);
    Ok(root.volume_serial_number() == home.volume_serial_number()
        && root.file_index() == home.file_index())
}

#[cfg(not(any(unix, windows)))]
fn same_directory(root: &Path, home: &Path) -> io::Result<bool> {
    Ok(std::fs::canonicalize(root)? == std::fs::canonicalize(home)?)
}

pub(super) fn stored_binding(
    store: &Store,
    review_id: &str,
    name: &str,
) -> Result<ReviewBinding, Error> {
    let review = store
        .review(review_id)?
        .ok_or(PublishError::InvalidReceipt)?;
    if review.status != ReviewStatus::Reviewed || review.frontmatter.name.as_deref() != Some(name) {
        return Err(PublishError::InvalidReceipt.into());
    }
    let source = GitHubSkillSource::from_record(&review)?;
    Ok(ReviewBinding {
        repo: source.repo().to_owned(),
        path: source.path().to_owned(),
        review_id: review.id,
        snapshot_id: review.source.snapshot,
    })
}

/// Applies one confirmed, locally stored review to the currently selected project.
pub fn apply_project_skill(
    ctx: &Ctx<'_>,
    req: &ApplyProjectSkillReq,
) -> Result<ApplyProjectSkillDto, Error> {
    ctx.cancel.check()?;
    let (selection, project, root) = {
        let slot = lock(&ctx.session.project);
        let held = slot.held.as_ref().ok_or(ProjectSkillError::NoProject)?;
        if held.opened.id != req.project {
            return Err(ProjectSkillError::ProjectChanged.into());
        }
        (
            held.stamp.selection,
            held.opened.project.clone(),
            held.skill_root.clone()?,
        )
    };

    let (payload, previous) = project_review(ctx, &project, req)?;
    let leaf = SkillLeaf::new(payload.name())?;
    let binding = binding_of(&payload);
    let files = files_of(&payload);

    let slot = lock(&ctx.session.project);
    if !slot.held.as_ref().is_some_and(|held| {
        held.stamp.selection == selection
            && held.opened.id == req.project
            && held.skill_root.is_ok()
    }) {
        return Err(ProjectSkillError::ProjectChanged.into());
    }
    ctx.cancel.check()?;
    let home = paths::user_home(ctx.env).map_err(|_| ProjectSkillError::HomeUnverified)?;
    refuse_home(&project.root, &home)?;
    if let Some(previous) = previous {
        match root.installed(req.engine, &leaf) {
            Ok(Some(installed))
                if installed.binding.review_id == previous.review_id
                    && installed.binding != previous =>
            {
                return Err(PublishError::InvalidReceipt.into());
            }
            // On recovery the old tree may already be staged. The writer verifies it and the original intent.
            Ok(_) | Err(PublishError::Recovery { .. }) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let status = root.apply(
        req.engine,
        &leaf,
        &binding,
        &files,
        req.expected_review_id.as_deref(),
    )?;
    let (status, review_id) = match status {
        PublishStatus::Installed => (ApplyProjectSkillStatus::Installed, binding.review_id),
        PublishStatus::Updated => (ApplyProjectSkillStatus::Updated, binding.review_id),
        PublishStatus::Unchanged => {
            let installed = root
                .installed(req.engine, &leaf)?
                .ok_or(PublishError::Changed)?;
            (
                ApplyProjectSkillStatus::Unchanged,
                installed.binding.review_id,
            )
        }
    };
    drop(slot);
    if matches!(
        status,
        ApplyProjectSkillStatus::Installed | ApplyProjectSkillStatus::Updated
    ) {
        super::skill_plugin_meta::record_skill_invocation(
            ctx.env,
            SkillScopeDto::Project,
            agent_id(req.engine),
            payload.name(),
        );
    }
    Ok(ApplyProjectSkillDto { status, review_id })
}

fn project_review(
    ctx: &Ctx<'_>,
    project: &paths::Project,
    req: &ApplyProjectSkillReq,
) -> Result<(ReviewedSkillPayload, Option<ReviewBinding>), Error> {
    let config = ProjectConfig::read(&project.config_file())?;
    let allow = license_allow(&config.effective().skills.license_allow);
    let store = Store::new(&paths::user_state_dir(ctx.env)?);
    let payload = authorize(
        &store,
        &allow,
        agent_id(req.engine),
        ReviewApproval {
            review_id: &req.review_id,
            acknowledge_warnings: req.acknowledge_warnings,
        },
    )
    .map_err(|error| {
        delivery_refusal(
            error,
            &store,
            &req.review_id,
            &allow,
            ProjectSkillError::LicensePolicy,
        )
    })?;
    let previous = req
        .expected_review_id
        .as_deref()
        .map(|id| stored_binding(&store, id, payload.name()))
        .transpose()?;
    if previous.as_ref().is_some_and(|previous| {
        previous.repo != payload.source().repo() || previous.path != payload.source().path()
    }) {
        return Err(PublishError::SourceMismatch.into());
    }
    Ok((payload, previous))
}

#[derive(Debug, PartialEq, Eq)]
pub struct ProjectSkillUpdateTarget {
    pub path: String,
    selection: u64,
    preview: UpdatePreview,
}

pub fn project_skill_update_target(
    ctx: &Ctx<'_>,
    req: &ApplyProjectSkillReq,
) -> Result<ProjectSkillUpdateTarget, Error> {
    ctx.cancel.check()?;
    let slot = lock(&ctx.session.project);
    let held = slot.held.as_ref().ok_or(ProjectSkillError::NoProject)?;
    if held.opened.id != req.project {
        return Err(ProjectSkillError::ProjectChanged.into());
    }
    let root = held.skill_root.as_ref().map_err(Clone::clone)?;
    let project = &held.opened.project;
    let (payload, previous) = project_review(ctx, project, req)?;
    let previous = previous.ok_or(PublishError::StaleRevision)?;
    let leaf = SkillLeaf::new(payload.name())?;
    let files = files_of(&payload);
    let preview =
        root.preview_update(req.engine, &leaf, &previous, &binding_of(&payload), &files)?;
    let folder = project
        .root
        .join(engine_folder(req.engine))
        .join("skills")
        .join(payload.name());
    Ok(ProjectSkillUpdateTarget {
        path: display_path(ctx.env, &folder),
        selection: held.stamp.selection,
        preview,
    })
}

/// The folder under a root that holds an engine's native `skills` folder: Claude Code reads `.claude/skills` and
/// Codex reads `.agents/skills`, in the home folder and in a project.
fn engine_folder(engine: Engine) -> &'static str {
    match engine {
        Engine::Claude => ".claude",
        Engine::Codex => ".agents",
    }
}

fn binding_of(payload: &ReviewedSkillPayload) -> ReviewBinding {
    ReviewBinding {
        repo: payload.source().repo().to_owned(),
        path: payload.source().path().to_owned(),
        review_id: payload.review().id.clone(),
        snapshot_id: payload.snapshot().id.clone(),
    }
}

fn files_of(payload: &ReviewedSkillPayload) -> BTreeMap<String, Vec<u8>> {
    payload
        .files()
        .map(|(path, bytes)| (path.to_owned(), bytes.to_vec()))
        .collect()
}

/// Keeps the original home selection, request and receipt across the confirmation prompt.
pub struct UserSkillUpdateTarget<'a> {
    pub path: String,
    ctx: Ctx<'a>,
    req: &'a ApplyUserSkillReq,
    root: UserRoot,
    preview: UpdatePreview,
}

pub fn user_skill_update_target<'a>(
    ctx: &Ctx<'a>,
    req: &'a ApplyUserSkillReq,
) -> Result<UserSkillUpdateTarget<'a>, Error> {
    ctx.cancel.check()?;
    let home = paths::user_home(ctx.env).map_err(|_| UserSkillError::HomeUnverified)?;
    let root = UserRoot::open(&home).map_err(UserSkillError::from)?;
    let (payload, previous) = user_review(ctx, req)?;
    let previous = previous.ok_or_else(|| UserSkillError::from(PublishError::StaleRevision))?;
    let leaf = SkillLeaf::new(payload.name()).map_err(UserSkillError::from)?;
    let preview = root
        .preview_update(
            req.engine,
            &leaf,
            &previous,
            &binding_of(&payload),
            &files_of(&payload),
        )
        .map_err(UserSkillError::from)?;
    let folder = home
        .join(engine_folder(req.engine))
        .join("skills")
        .join(payload.name());
    Ok(UserSkillUpdateTarget {
        path: display_path(ctx.env, &folder),
        ctx: *ctx,
        req,
        root,
        preview,
    })
}

impl UserSkillUpdateTarget<'_> {
    /// Reauthorize the review and recheck the preview through the same home after consent.
    pub fn apply(self) -> Result<ApplyProjectSkillDto, Error> {
        self.ctx.cancel.check()?;
        self.root.verify_selection().map_err(UserSkillError::from)?;
        apply_user_skill_at(&self.ctx, self.req, &self.root, Some(&self.preview))
    }
}

/// Applies one confirmed, locally stored review to the chosen engine's user-level skill folder in the session
/// home, with no project: `~/.claude/skills` for Claude Code, `~/.agents/skills` for Codex. The review is judged
/// again under the default license policy, its verified bytes are published with the project install's
/// transaction, and a folder OAH did not install is never replaced.
pub fn apply_user_skill(
    ctx: &Ctx<'_>,
    req: &ApplyUserSkillReq,
) -> Result<ApplyProjectSkillDto, Error> {
    ctx.cancel.check()?;
    let home = paths::user_home(ctx.env).map_err(|_| UserSkillError::HomeUnverified)?;
    let root = UserRoot::open(&home).map_err(UserSkillError::from)?;
    apply_user_skill_at(ctx, req, &root, None)
}

fn user_review(
    ctx: &Ctx<'_>,
    req: &ApplyUserSkillReq,
) -> Result<(ReviewedSkillPayload, Option<ReviewBinding>), Error> {
    let allow = license_allow(&[]);
    let store = Store::new(&paths::user_state_dir(ctx.env)?);
    let payload = authorize(
        &store,
        &allow,
        agent_id(req.engine),
        ReviewApproval {
            review_id: &req.review_id,
            acknowledge_warnings: req.acknowledge_warnings,
        },
    )
    .map_err(|error| {
        delivery_refusal(
            error,
            &store,
            &req.review_id,
            &allow,
            UserSkillError::LicensePolicy,
        )
    })?;
    let previous = req
        .expected_review_id
        .as_deref()
        .map(|id| stored_binding(&store, id, payload.name()))
        .transpose()?;
    if previous.as_ref().is_some_and(|previous| {
        previous.repo != payload.source().repo() || previous.path != payload.source().path()
    }) {
        return Err(UserSkillError::from(PublishError::SourceMismatch).into());
    }
    Ok((payload, previous))
}

fn apply_user_skill_at(
    ctx: &Ctx<'_>,
    req: &ApplyUserSkillReq,
    root: &UserRoot,
    confirmed: Option<&UpdatePreview>,
) -> Result<ApplyProjectSkillDto, Error> {
    let (payload, previous) = user_review(ctx, req)?;
    let leaf = SkillLeaf::new(payload.name()).map_err(UserSkillError::from)?;
    let binding = binding_of(&payload);
    let files = files_of(&payload);

    ctx.cancel.check()?;
    match &previous {
        // A folder OAH did not install: refuse before any receipt is made. The writer checks again under its lock.
        None => {
            if matches!(root.installed(req.engine, &leaf), Ok(None))
                && root
                    .occupied(req.engine, &leaf)
                    .map_err(UserSkillError::from)?
            {
                return Err(UserSkillError::from(PublishError::Occupied).into());
            }
        }
        Some(previous) => match root.installed(req.engine, &leaf) {
            Ok(Some(installed))
                if installed.binding.review_id == previous.review_id
                    && installed.binding != *previous =>
            {
                return Err(UserSkillError::from(PublishError::InvalidReceipt).into());
            }
            // On recovery the old tree may already be staged. The writer verifies it and the original intent.
            Ok(_) | Err(PublishError::Recovery { .. }) => {}
            Err(error) => return Err(UserSkillError::from(error).into()),
        },
    }
    let status = root
        .apply_with_preview(
            req.engine,
            &leaf,
            &binding,
            &files,
            req.expected_review_id.as_deref(),
            confirmed,
        )
        .map_err(UserSkillError::from)?;
    let (status, review_id) = match status {
        PublishStatus::Installed => (ApplyProjectSkillStatus::Installed, binding.review_id),
        PublishStatus::Updated => (ApplyProjectSkillStatus::Updated, binding.review_id),
        PublishStatus::Unchanged => {
            let installed = root
                .installed(req.engine, &leaf)
                .map_err(UserSkillError::from)?
                .ok_or_else(|| UserSkillError::from(PublishError::Changed))?;
            (
                ApplyProjectSkillStatus::Unchanged,
                installed.binding.review_id,
            )
        }
    };
    if matches!(
        status,
        ApplyProjectSkillStatus::Installed | ApplyProjectSkillStatus::Updated
    ) {
        super::skill_plugin_meta::record_skill_invocation(
            ctx.env,
            SkillScopeDto::User,
            agent_id(req.engine),
            payload.name(),
        );
    }
    Ok(ApplyProjectSkillDto { status, review_id })
}

/// A delivery refusal as this place reports it. A block that is only the license row's policy mismatch becomes
/// `policy`, which says how to get a review checked under this place's license list.
fn delivery_refusal(
    error: DeliveryError,
    store: &Store,
    review_id: &str,
    allow: &[String],
    policy: impl Into<Error>,
) -> Error {
    match error {
        DeliveryError::Blocked(decision) if policy_only(store, review_id, allow, &decision) => {
            policy.into()
        }
        error => error.into(),
    }
}

/// Whether a block is only the license row's policy mismatch: the stored review names another license list than
/// `allow` and nothing else blocks it, so a review checked under `allow` would clear it.
fn policy_only(store: &Store, review_id: &str, allow: &[String], decision: &GateDecision) -> bool {
    decision
        .reasons
        .iter()
        .filter(|reason| reason.kind.blocks())
        .all(|reason| reason.kind == ReasonKind::License)
        && matches!(
            store.review(review_id),
            Ok(Some(review)) if review.policy_digest != policy_digest(allow)
        )
}

/// The pinned root a destination is read through.
#[derive(Clone, Copy)]
pub(super) enum Root<'a> {
    User(&'a UserRoot),
    Project(&'a ProjectRoot),
}

impl Root<'_> {
    pub(super) fn installed(
        self,
        engine: Engine,
        leaf: &SkillLeaf,
    ) -> Result<Option<Acquisition>, PublishError> {
        match self {
            Root::User(root) => root.installed(engine, leaf),
            Root::Project(root) => root.installed(engine, leaf),
        }
    }

    fn occupied(self, engine: Engine, leaf: &SkillLeaf) -> Result<bool, PublishError> {
        match self {
            Root::User(root) => root.occupied(engine, leaf),
            Root::Project(root) => root.occupied(engine, leaf),
        }
    }

    /// The refusal a write here would report, with the text of its scope.
    fn refusal(self, error: PublishError) -> Error {
        match self {
            Root::User(_) => UserSkillError::from(error).into(),
            Root::Project(_) => ProjectSkillError::from(error).into(),
        }
    }

    /// The refusal of a review checked under another license list than this place uses.
    fn policy_refusal(self) -> Error {
        match self {
            Root::User(_) => UserSkillError::LicensePolicy.into(),
            Root::Project(_) => ProjectSkillError::LicensePolicy.into(),
        }
    }
}

/// Where a stored review can be installed now, in this order: the user-level folders of Claude Code and Codex,
/// then the selected project's. Each row names the skill folder and what it holds, or why it cannot be used, so
/// the person chooses explicitly. Advisory: every write checks everything again.
pub fn skill_destinations(
    ctx: &Ctx<'_>,
    req: &SkillDestinationsReq,
) -> Result<Vec<SkillDestinationDto>, Error> {
    let store = Store::new(&paths::user_state_dir(ctx.env)?);
    if store.review(&req.review_id)?.is_none() {
        return Err(DeliveryError::ReviewMissing.into());
    }
    let mut rows = Vec::with_capacity(ENGINES.len() * 2);

    let home = paths::user_home(ctx.env).map_err(|_| UserSkillError::HomeUnverified);
    let user = home.and_then(|home| {
        let root = UserRoot::open(&home).map_err(UserSkillError::from)?;
        Ok((home, root))
    });
    let allow = license_allow(&[]);
    for engine in ENGINES {
        let root = match &user {
            Ok((home, root)) => Ok((home.as_path(), Root::User(root))),
            Err(error) => Err(Error::from(error.clone())),
        };
        let row = row(SkillScopeDto::User, engine, None);
        rows.push(destination(ctx, &store, &allow, &req.review_id, row, root)?);
    }

    let pinned = ctx.session.project_pin();
    let opened = ctx.session.project();
    for engine in ENGINES {
        let Some(pin) = &pinned else {
            let mut row = row(SkillScopeDto::Project, engine, None);
            row.reason = Some(Error::from(ProjectSkillError::NoProject).to_dto(ctx.env));
            rows.push(row);
            continue;
        };
        let row = row(SkillScopeDto::Project, engine, Some(pin.project_id.clone()));
        let config = match &opened {
            Some(open) if open.id == pin.project_id => {
                ProjectConfig::read(&open.project.config_file()).map_err(Error::from)
            }
            _ => Err(ProjectSkillError::ProjectChanged.into()),
        };
        let (allow, root) = match (config, &pin.pin) {
            (Ok(config), Ok(root)) => (
                license_allow(&config.effective().skills.license_allow).into_owned(),
                Ok((pin.root.as_path(), Root::Project(root))),
            ),
            (Err(error), _) => (Vec::new(), Err(error)),
            (_, Err(error)) => (Vec::new(), Err(Error::from(error.clone()))),
        };
        rows.push(destination(ctx, &store, &allow, &req.review_id, row, root)?);
    }
    Ok(rows)
}

fn row(scope: SkillScopeDto, engine: Engine, project: Option<String>) -> SkillDestinationDto {
    SkillDestinationDto {
        scope,
        engine,
        project,
        path: None,
        state: SkillDestinationState::Unavailable,
        installed_review_id: None,
        reason: None,
    }
}

/// One destination for one engine: the review admitted under `allow` for that engine, then what the folder holds.
fn destination(
    ctx: &Ctx<'_>,
    store: &Store,
    allow: &[String],
    review_id: &str,
    mut row: SkillDestinationDto,
    root: Result<(&Path, Root<'_>), Error>,
) -> Result<SkillDestinationDto, Error> {
    let (base, root) = match root {
        Ok(found) => found,
        Err(error) => {
            row.reason = Some(error.to_dto(ctx.env));
            return Ok(row);
        }
    };
    let approval = ReviewApproval {
        review_id,
        acknowledge_warnings: true,
    };
    let payload = match authorize(store, allow, agent_id(row.engine), approval) {
        Ok(payload) => payload,
        Err(
            refusal @ (DeliveryError::Blocked(_)
            | DeliveryError::IncompatibleTarget(_)
            | DeliveryError::UnsupportedTarget(_)),
        ) => {
            let refusal = delivery_refusal(refusal, store, review_id, allow, root.policy_refusal());
            row.reason = Some(refusal.to_dto(ctx.env));
            return Ok(row);
        }
        Err(error) => return Err(error.into()),
    };
    let leaf = match SkillLeaf::new(payload.name()) {
        Ok(leaf) => leaf,
        Err(error) => {
            row.reason = Some(root.refusal(error).to_dto(ctx.env));
            return Ok(row);
        }
    };
    let folder = base
        .join(engine_folder(row.engine))
        .join("skills")
        .join(payload.name());
    row.path = Some(display_path(ctx.env, &folder));
    match root.installed(row.engine, &leaf) {
        Ok(Some(installed)) => {
            let same_source = installed.binding.repo == payload.source().repo()
                && installed.binding.path == payload.source().path();
            if installed.binding.review_id == payload.review().id {
                row.state = SkillDestinationState::Installed;
            } else if same_source {
                row.state = SkillDestinationState::Update;
            } else {
                row.state = SkillDestinationState::Occupied;
                row.reason = Some(root.refusal(PublishError::SourceMismatch).to_dto(ctx.env));
            }
            row.installed_review_id = Some(installed.binding.review_id);
        }
        Ok(None) => match root.occupied(row.engine, &leaf) {
            Ok(false) => row.state = SkillDestinationState::Vacant,
            Ok(true) => {
                row.state = SkillDestinationState::Occupied;
                row.reason = Some(root.refusal(PublishError::Occupied).to_dto(ctx.env));
            }
            Err(error) => row.reason = Some(root.refusal(error).to_dto(ctx.env)),
        },
        Err(error) => row.reason = Some(root.refusal(error).to_dto(ctx.env)),
    }
    Ok(row)
}
