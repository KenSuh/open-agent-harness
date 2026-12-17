// 프로젝트 도구: Team Workflow 의 Project Wiki·Impact Map·Jev 카드가 부르는 로컬 작업을 모은다.
//! The local operations behind the Team Workflow project tools.

pub(crate) mod graph;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use crate::review::json as canonical_json;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod impact_map_manifest;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod impact_map_store;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[allow(
    dead_code,
    reason = "Default-branch and projection consumers are not routed yet"
)]
mod impact_map_validate;
pub mod impact_sql;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub const NATIVE_IMPACT_UNAVAILABLE: (&str, &str) = (
    "OAH_IMPACT_PLATFORM_UNSUPPORTED",
    "the native Impact Map requires macOS, Linux or Windows. Use the Python source CLI on this platform.",
);
pub(crate) mod jev_auto;
pub mod jev_device_keys;
pub mod jev_probe;
pub(crate) mod jev_project;
pub mod runner;
pub mod wiki;
pub mod wiki_actions;
#[cfg(any(target_os = "macos", windows))]
mod wiki_active_generation;
#[cfg(any(target_os = "macos", windows))]
#[allow(
    dead_code,
    reason = "Desktop Build routing will call the checked-state engine"
)]
pub(crate) mod wiki_build;
#[cfg(any(target_os = "macos", windows))]
#[allow(dead_code, reason = "Native Build routing is a later step")]
mod wiki_build_lock;
#[cfg(any(target_os = "macos", windows))]
#[allow(dead_code, reason = "Native Build routing is a later step")]
mod wiki_build_plan;
#[cfg(any(target_os = "macos", windows))]
#[allow(dead_code, reason = "Native Build routing is a later step")]
mod wiki_build_provider;
#[cfg(any(target_os = "macos", windows))]
pub(crate) mod wiki_index_probe;
#[cfg(any(target_os = "macos", windows))]
pub(crate) mod wiki_index_search;
#[cfg(any(target_os = "macos", windows))]
pub(crate) mod wiki_index_status;
#[cfg(any(target_os = "macos", windows))]
pub(crate) mod wiki_lexical_search;
pub mod wiki_ollama_http;
pub mod wiki_ollama_metadata;

#[cfg(any(target_os = "macos", windows))]
mod wiki_result_projection;
#[cfg(any(target_os = "macos", windows))]
mod wiki_semantic_passage;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[cfg_attr(
    target_os = "linux",
    allow(
        dead_code,
        reason = "Only lower_hex is used by impact_map_manifest on Linux"
    )
)]
mod wiki_source_rules;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[cfg_attr(
    target_os = "linux",
    allow(
        dead_code,
        reason = "Only glob compilation is used by impact_map_manifest on Linux"
    )
)]
mod wiki_source_selection;
#[cfg(any(target_os = "macos", windows))]
pub(crate) mod wiki_source_snapshot;
#[cfg(any(target_os = "macos", windows))]
#[path = "wiki_state_acquisition/root.rs"]
pub mod wiki_state;
#[cfg(any(target_os = "macos", windows))]
mod wiki_state_acquisition;
#[cfg(windows)]
pub(crate) fn verify_wiki_state_dir(path: &std::path::Path, owned: bool) -> bool {
    if owned {
        wiki_state_acquisition::open_state(path).is_ok()
    } else {
        wiki_state_acquisition::open_state_ancestor(path).is_ok()
    }
}
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod wiki_state_decode;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[cfg_attr(
    target_os = "linux",
    allow(
        dead_code,
        reason = "Imported by wiki_mirror_content for shared git_blob_oid"
    )
)]
mod wiki_gbrain_results;
#[cfg(any(target_os = "macos", windows))]
#[allow(dead_code, reason = "Native Build routing is a later step")]
mod wiki_generation_mirror;
#[cfg(any(target_os = "macos", windows))]
mod wiki_manifest;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[cfg_attr(
    target_os = "linux",
    allow(
        dead_code,
        reason = "Only git_blob_oid is used by impact_map_manifest on Linux"
    )
)]
mod wiki_mirror_content;
#[cfg(any(target_os = "macos", windows))]
mod wiki_mirror_reader;

fn is_relative_note(file: &str) -> bool {
    file.len() <= 1024
        && !file.contains(['\\', ':'])
        && !file.chars().any(char::is_control)
        && std::path::Path::new(file)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        && file
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.'))
}
