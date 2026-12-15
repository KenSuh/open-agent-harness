// 프로젝트 도구: Team Workflow 의 Project Wiki·Impact Map·Jev 카드가 부르는 로컬 작업을 모은다.
//! The local operations behind the Team Workflow project tools.

pub(crate) mod graph;
pub mod runner;
pub mod wiki;
pub mod wiki_actions;
#[cfg(any(target_os = "macos", windows))]
mod wiki_active_generation;
pub mod wiki_ollama_http;
pub mod wiki_ollama_metadata;
#[cfg(any(target_os = "macos", windows))]
mod wiki_source_rules;
#[cfg(any(target_os = "macos", windows))]
pub(crate) mod wiki_source_snapshot;
#[cfg(any(target_os = "macos", windows))]
#[path = "wiki_state_acquisition/root.rs"]
pub mod wiki_state;
#[cfg(any(target_os = "macos", windows))]
mod wiki_state_acquisition;
#[cfg(any(target_os = "macos", windows))]
mod wiki_state_decode;

#[cfg(any(target_os = "macos", windows))]
#[allow(dead_code, reason = "Native result routing is a later step")]
mod wiki_gbrain_results;
#[cfg(any(target_os = "macos", windows))]
#[allow(dead_code, reason = "Native Build routing is a later step")]
mod wiki_generation_mirror;
#[cfg(any(target_os = "macos", windows))]
mod wiki_manifest;
#[cfg(any(target_os = "macos", windows))]
#[allow(dead_code, reason = "Native result routing is a later step")]
mod wiki_mirror_content;
#[cfg(any(target_os = "macos", windows))]
#[allow(dead_code, reason = "Native result routing is a later step")]
mod wiki_mirror_reader;
