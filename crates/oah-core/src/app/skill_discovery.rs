// 저장소 스킬 찾기: 붙여 넣은 GitHub 저장소를 기본 브랜치 커밋에 고정해 SKILL.md 가 든 폴더를 검토 후보로 돌려준다.
//! Repository discovery for Explore: one public GitHub repository, listed at its default branch's current commit
//! through the review's collector and transport, and every folder in it that holds a `SKILL.md`, for the person to
//! choose one to review. It reads the commit, its metadata and the recursive listing only: no file content, and
//! nothing is stored. A folder a review would refuse comes back with the reason, a listing GitHub cut short is
//! `incomplete`, and more than [`CANDIDATE_LIMIT`] folders make the answer `limited`.

use super::Ctx;
use super::review::{ReviewFailed, named_reference, unsupported};
use crate::dto::{AgentIdDto, DiscoverSkillsReq, SkillCandidatesDto, UnavailableSkillDto};
use crate::error::{Coded, Error};
use crate::net::Token;
use crate::registry::github::GitHub;
use crate::review::identity::{GITHUB_LOCATOR_PREFIX, github_locator, source_spec};
use crate::review::{FailReason, ReviewError};
use crate::tasks::{Progress, TaskKey};

/// The task kind of a repository discovery.
pub const DISCOVER_SKILLS: &str = "skill-discovery";

/// The most folders, reviewable or not, that one answer carries; any more make it `limited`.
pub const CANDIDATE_LIMIT: usize = 100;

/// The progress phase of a discovery.
const PHASE: &str = "discover";

/// One listing of a repository, at one named ref, runs at a time.
pub fn discover_skills_key(req: &DiscoverSkillsReq) -> TaskKey {
    let repo = github_locator(&req.repo).unwrap_or_else(|_| format!("{:?}", req.repo));
    let subject = match req.reference.as_deref().filter(|name| *name != "HEAD") {
        Some(reference) => format!("{repo}@{reference:?}"),
        None => repo,
    };
    TaskKey::exclusive(DISCOVER_SKILLS, subject)
}

/// Lists `req.repo` at its default branch's commit and returns its skill folders. A named ref must be at that
/// commit, as for a review.
pub fn discover_skills(ctx: &Ctx<'_>, req: DiscoverSkillsReq) -> Result<SkillCandidatesDto, Error> {
    ctx.cancel.check()?;
    let reference = named_reference(req.reference.as_deref())?;
    let locator = github_locator(&req.repo).map_err(|error| unsupported(error.message()))?;
    let repo = locator
        .strip_prefix(GITHUB_LOCATOR_PREFIX)
        .unwrap_or(&locator)
        .to_owned();
    ctx.progress.progress(Progress {
        phase: PHASE,
        done: 0,
        total: Some(1),
    });
    let transport = ctx.session.transport();
    let collector = GitHub::new(transport.as_ref(), Token::from_env(ctx.env))
        .with_cancel(ctx.cancel)
        .with_reference(reference);
    let listed = collector.discover(&locator);
    ctx.cancel.check()?;
    let listed = listed.map_err(|_| match collector.take_cause() {
        Some(cause) if cause.is_reference() => unsupported(cause.to_string()),
        cause => Error::Review(ReviewFailed {
            error: ReviewError::Failed {
                reason: FailReason::Collector,
                detail: format!("the collector could not list {repo}"),
            },
            cause,
        }),
    })?;

    let mut answer = SkillCandidatesDto {
        repo,
        commit: listed.commit,
        candidates: Vec::new(),
        plugin_agents: listed.plugin_agents.into_iter().map(AgentIdDto).collect(),
        unavailable: Vec::new(),
        incomplete: listed.truncated,
        limited: false,
    };
    for folder in listed.folders {
        if answer.candidates.len() + answer.unavailable.len() == CANDIDATE_LIMIT {
            answer.limited = true;
            break;
        }
        if folder.is_empty() {
            answer.unavailable.push(UnavailableSkillDto {
                path: folder,
                reason:
                    "SKILL.md is at the repository root. OAH reviews a skill in its own folder."
                        .to_owned(),
            });
            continue;
        }
        match source_spec(&answer.repo, &folder) {
            Ok(_) => answer.candidates.push(folder),
            Err(error) => answer.unavailable.push(UnavailableSkillDto {
                path: folder,
                reason: error.message(),
            }),
        }
    }
    ctx.progress.progress(Progress {
        phase: PHASE,
        done: 1,
        total: Some(1),
    });
    Ok(answer)
}
