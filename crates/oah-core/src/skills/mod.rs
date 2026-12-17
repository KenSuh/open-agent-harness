// 스킬 폴더 사실: 모은 스킬 파일들의 공개 computedHash 를 계산하고, 설치된 에이전트별 링크 계획을 세운다.
//! Facts about a skill folder. [`hash`] computes the public `computedHash` of a skill's files; [`link_plan`] plans
//! which installed agents read a store directly, need a link or a switch, or stay visible.

pub mod admission;
pub mod candidates;
pub mod find;
pub mod hash;
pub mod inventory;
mod link_plan;
pub mod plan;
pub mod roots;
pub mod schedule;
pub mod selection;
pub mod task_needs;
pub mod task_selection;
pub mod toolkit;

pub use hash::computed_hash;
pub use link_plan::{
    AgentView, LinkAction, LinkPlanRequest, PlannedLink, Scope, SkillDirs, SwitchOp, link_plan,
};
