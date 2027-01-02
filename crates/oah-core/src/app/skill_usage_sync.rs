// 로컬 스킬·플러그인 사용량 자동 집계: Claude Code PostToolUse 훅과 Claude/Codex/Antigravity
// 세션 로그의 유계 증분 스캔으로 `$OAH_HOME/skill-plugin-meta.json`의 호출 횟수와 최근 시각을 갱신한다.
//! Automatic skill and plugin usage tracking from Claude Code `PostToolUse` hooks and bounded
//! incremental scanning of local Claude Code, Codex, and Antigravity session logs.
//!
//! Raw session text, prompts, arguments, and user file paths are NEVER persisted: only hashed
//! file cursors and hashed `tool_use_id` deduplication entries (`$OAH_HOME/skill-usage-cursor.json`)
//! plus opaque `(meta_key, count, last_used_at)` counters (`$OAH_HOME/skill-plugin-meta.json`) are stored.

use super::agent_checks::config_home;
use super::installed::{PROJECT_LOCATIONS, USER_LOCATIONS, config_dir};
use super::skill_plugin_meta::{ItemMetaKind, plugin_meta_key, record_usage_batch, skill_meta_key};
use crate::config::AgentId;
use crate::dto::{SkillScopeDto, rfc3339_utc};
use crate::fsx::{FileLock, LockOptions, write_atomic};
use crate::paths::{self, Env};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CURSOR_FILE_NAME: &str = "skill-usage-cursor.json";
const CURSOR_SCHEMA_VERSION: u32 = 1;
const MAX_CURSOR_BYTES: u64 = 1_048_576;
const SCAN_THROTTLE_MS: u64 = 10_000;
const MAX_FILES_PER_SOURCE: usize = 64;
const MAX_SCAN_BYTES_PER_RUN: usize = 16 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 512 * 1024;
const MAX_SCAN_DURATION: Duration = Duration::from_millis(350);
const MAX_CURSOR_ENTRIES: usize = 512;
const MAX_SEEN_TOOL_USE_IDS: usize = 1024;
const BEST_EFFORT_LOCK: LockOptions = LockOptions {
    wait: Duration::ZERO,
    poll: Duration::ZERO,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct FileCursor {
    len: u64,
    mtime_secs: u64,
    offset: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CursorDocument {
    #[serde(default = "default_cursor_version")]
    version: u32,
    #[serde(default)]
    last_scan_ms: u64,
    #[serde(default)]
    files: BTreeMap<String, FileCursor>,
    #[serde(default)]
    seen_tool_use_ids: VecDeque<String>,
}

fn default_cursor_version() -> u32 {
    CURSOR_SCHEMA_VERSION
}

impl Default for CursorDocument {
    fn default() -> Self {
        Self {
            version: CURSOR_SCHEMA_VERSION,
            last_scan_ms: 0,
            files: BTreeMap::new(),
            seen_tool_use_ids: VecDeque::new(),
        }
    }
}

impl CursorDocument {
    fn contains_tool_use(&self, hashed_id: &str) -> bool {
        self.seen_tool_use_ids.iter().any(|seen| seen == hashed_id)
    }

    fn record_tool_use(&mut self, hashed_id: String) {
        if self.contains_tool_use(&hashed_id) {
            return;
        }
        self.seen_tool_use_ids.push_back(hashed_id);
        while self.seen_tool_use_ids.len() > MAX_SEEN_TOOL_USE_IDS {
            self.seen_tool_use_ids.pop_front();
        }
    }
}

#[derive(Debug, Clone)]
struct InstalledSkillEntry {
    meta_key: String,
    engine: AgentId,
    scope: SkillScopeDto,
    visible_dir: PathBuf,
}

#[derive(Debug, Clone)]
struct InstalledPluginEntry {
    meta_key: String,
    agent: AgentId,
    is_project_scope: bool,
    short_name: String,
    stable_id: String,
    install_path: Option<PathBuf>,
}

struct UsageResolver {
    project_canon: Option<PathBuf>,
    skills_by_visible_dir: HashMap<PathBuf, String>,
    skills_by_canon_dir: HashMap<PathBuf, Vec<(AgentId, SkillScopeDto, String)>>,
    skills_by_name: HashMap<String, Vec<InstalledSkillEntry>>,
    plugins: Vec<InstalledPluginEntry>,
}

impl UsageResolver {
    fn build(env: &Env, project_root: Option<&Path>) -> Self {
        let mut skills_by_visible_dir = HashMap::new();
        let mut skills_by_canon_dir: HashMap<PathBuf, Vec<(AgentId, SkillScopeDto, String)>> =
            HashMap::new();
        let mut skills_by_name: HashMap<String, Vec<InstalledSkillEntry>> = HashMap::new();

        let project_canon = project_root.map(canonical_or_self);
        if let Some(ref root_canon) = project_canon {
            let project_id = paths::folder_id(root_canon);
            for &(relative, engine, _) in PROJECT_LOCATIONS {
                let skills_root = config_dir(env, root_canon, relative).join("skills");
                collect_skills_in_root(
                    &skills_root,
                    SkillScopeDto::Project,
                    engine,
                    root_canon,
                    Some(&project_id),
                    &mut skills_by_visible_dir,
                    &mut skills_by_canon_dir,
                    &mut skills_by_name,
                );
            }
        }

        // Align user skill scanning with `installed::scan` (`config_dir(env, &home, relative)`)
        // so computed `skill_meta_key` values match `skills_installed_enriched` 1:1.
        if let Ok(home) = paths::user_home(env) {
            let home_canon = canonical_or_self(&home);
            for &(relative, engine, _) in USER_LOCATIONS {
                let skills_root = config_dir(env, &home_canon, relative).join("skills");
                collect_skills_in_root(
                    &skills_root,
                    SkillScopeDto::User,
                    engine,
                    &home_canon,
                    None,
                    &mut skills_by_visible_dir,
                    &mut skills_by_canon_dir,
                    &mut skills_by_name,
                );
            }
        }

        let plugins = collect_installed_plugins(env, project_canon.as_deref());

        Self {
            project_canon,
            skills_by_visible_dir,
            skills_by_canon_dir,
            skills_by_name,
            plugins,
        }
    }

    fn matches_project_cwd(&self, cwd: Option<&str>) -> bool {
        let (Some(project_root), Some(raw_cwd)) = (&self.project_canon, cwd) else {
            return false;
        };
        let trimmed = raw_cwd.trim();
        if trimmed.is_empty() {
            return false;
        }
        canonical_or_self(Path::new(trimmed)).starts_with(project_root)
    }

    fn resolve_skill_path(
        &self,
        raw_path: &str,
        preferred_agent: AgentId,
    ) -> Option<(String, ItemMetaKind)> {
        let trimmed = raw_path.trim().trim_matches(|c| c == '"' || c == '\'');
        if trimmed.is_empty() {
            return None;
        }
        let path = Path::new(trimmed);
        let skill_dir = if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
        {
            path.parent()?
        } else {
            return None;
        };

        // 1. Prefer exact visible-path match (preserving symlink engine attribution when e.g.
        //    `~/.claude/skills/x` symlinks to `~/.agents/skills/x`).
        let visible_norm = normalize_visible_dir(skill_dir);
        if let Some(key) = self.skills_by_visible_dir.get(&visible_norm) {
            return Some((key.clone(), ItemMetaKind::Skill));
        }

        // 2. Fallback to canonical target directory, preferring the invoking agent's entry.
        let canon_dir = canonical_or_self(skill_dir);
        if let Some(candidates) = self.skills_by_canon_dir.get(&canon_dir) {
            let best = candidates
                .iter()
                .min_by_key(|(engine, scope, key)| {
                    let engine_rank = if *engine == preferred_agent { 0u8 } else { 1u8 };
                    let scope_rank = match scope {
                        SkillScopeDto::Project => 0u8,
                        SkillScopeDto::User => 1u8,
                    };
                    (engine_rank, scope_rank, key.as_str())
                })
                .map(|(_, _, key)| key.clone());
            if let Some(key) = best {
                return Some((key, ItemMetaKind::Skill));
            }
        }

        // 3. Check if the `SKILL.md` lives inside an installed plugin's `installPath`.
        for plugin in &self.plugins {
            if let Some(ref install_path) = plugin.install_path
                && canon_dir.starts_with(install_path)
            {
                return Some((plugin.meta_key.clone(), ItemMetaKind::Plugin));
            }
        }
        None
    }

    fn resolve_skill_name(
        &self,
        raw_skill: &str,
        preferred_agent: AgentId,
        allow_project_scope: bool,
    ) -> Vec<(String, ItemMetaKind)> {
        let trimmed = raw_skill.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        let (plugin_hint, skill_leaf) = match trimmed.split_once(':') {
            Some((prefix, suffix)) if !prefix.is_empty() && !suffix.is_empty() => {
                (Some(prefix.trim()), suffix.trim())
            }
            _ => (None, trimmed),
        };

        if let Some(plugin_name) = plugin_hint
            && let Some(key) =
                self.match_plugin_name(plugin_name, preferred_agent, allow_project_scope)
        {
            hits.push((key, ItemMetaKind::Plugin));
        }

        let lookup_name = skill_leaf.to_ascii_lowercase();
        if let Some(candidates) = self.skills_by_name.get(&lookup_name) {
            let best = candidates
                .iter()
                .filter(|entry| allow_project_scope || entry.scope == SkillScopeDto::User)
                .min_by_key(|entry| {
                    let scope_rank = match entry.scope {
                        SkillScopeDto::Project => 0u8,
                        SkillScopeDto::User => 1u8,
                    };
                    let engine_rank = if entry.engine == preferred_agent {
                        0u8
                    } else {
                        1u8
                    };
                    (scope_rank, engine_rank, &entry.visible_dir)
                });
            if let Some(entry) = best {
                hits.push((entry.meta_key.clone(), ItemMetaKind::Skill));
            }
        }
        hits
    }

    fn resolve_mcp_tool(
        &self,
        tool_name: &str,
        preferred_agent: AgentId,
        allow_project_scope: bool,
    ) -> Option<(String, ItemMetaKind)> {
        let rest = tool_name.strip_prefix("mcp__")?;
        let server_segment = rest.split("__").next()?.trim();
        if server_segment.is_empty() {
            return None;
        }
        if let Some(after_plugin) = server_segment.strip_prefix("plugin_") {
            for plugin in &self.plugins {
                if plugin.agent != preferred_agent {
                    continue;
                }
                if plugin.is_project_scope && !allow_project_scope {
                    continue;
                }
                let normalized_plugin = normalize_ident(&plugin.short_name);
                if after_plugin == normalized_plugin
                    || after_plugin.starts_with(&format!("{normalized_plugin}_"))
                    || after_plugin == plugin.short_name
                    || after_plugin.starts_with(&format!("{}_", plugin.short_name))
                {
                    return Some((plugin.meta_key.clone(), ItemMetaKind::Plugin));
                }
            }
        }
        self.match_plugin_name(server_segment, preferred_agent, allow_project_scope)
            .map(|key| (key, ItemMetaKind::Plugin))
    }

    fn resolve_mcp_server(
        &self,
        server_name: &str,
        preferred_agent: AgentId,
        allow_project_scope: bool,
    ) -> Option<(String, ItemMetaKind)> {
        self.match_plugin_name(server_name.trim(), preferred_agent, allow_project_scope)
            .map(|key| (key, ItemMetaKind::Plugin))
    }

    fn match_plugin_name(
        &self,
        name: &str,
        preferred_agent: AgentId,
        allow_project_scope: bool,
    ) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        let target = normalize_ident(name);
        let eligible = |p: &&InstalledPluginEntry| allow_project_scope || !p.is_project_scope;
        self.plugins
            .iter()
            .filter(eligible)
            .filter(|p| p.agent == preferred_agent)
            .find(|p| {
                p.short_name.eq_ignore_ascii_case(name)
                    || normalize_ident(&p.short_name) == target
                    || p.stable_id.eq_ignore_ascii_case(name)
            })
            .or_else(|| {
                self.plugins.iter().filter(eligible).find(|p| {
                    p.short_name.eq_ignore_ascii_case(name)
                        || normalize_ident(&p.short_name) == target
                })
            })
            .map(|p| p.meta_key.clone())
    }
}

fn normalize_ident(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace(['-', ' '], "_")
}

fn canonical_or_self(path: &Path) -> PathBuf {
    paths::simplify_verbatim(fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// Normalizes a visible skill directory path by canonicalizing its parent (`.../skills`) while
/// preserving the final skill folder entry name (matching `skill_meta_key`'s `normalize_target_path`).
fn normalize_visible_dir(dir: &Path) -> PathBuf {
    if let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) {
        canonical_or_self(parent).join(name)
    } else {
        lexical_clean(dir)
    }
}

fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    paths::simplify_verbatim(out)
}

#[allow(clippy::too_many_arguments)]
fn collect_skills_in_root(
    skills_root: &Path,
    scope: SkillScopeDto,
    engine: AgentId,
    install_root: &Path,
    project_id: Option<&str>,
    by_visible_dir: &mut HashMap<PathBuf, String>,
    by_canon_dir: &mut HashMap<PathBuf, Vec<(AgentId, SkillScopeDto, String)>>,
    by_name: &mut HashMap<String, Vec<InstalledSkillEntry>>,
) {
    let Ok(entries) = fs::read_dir(skills_root) else {
        return;
    };
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let visible_dir = skills_root.join(name);
        if !visible_dir.join("SKILL.md").is_file() {
            continue;
        }
        let meta_key = skill_meta_key(scope, engine, install_root, project_id, &visible_dir);
        let visible_norm = normalize_visible_dir(&visible_dir);
        let canon_dir = canonical_or_self(&visible_dir);
        by_visible_dir
            .entry(visible_norm.clone())
            .or_insert_with(|| meta_key.clone());
        by_canon_dir
            .entry(canon_dir)
            .or_default()
            .push((engine, scope, meta_key.clone()));
        by_name
            .entry(name.to_ascii_lowercase())
            .or_default()
            .push(InstalledSkillEntry {
                meta_key,
                engine,
                scope,
                visible_dir: visible_norm,
            });
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeInstalledPluginsFile {
    #[serde(default)]
    plugins: HashMap<String, Vec<ClaudePluginRecord>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudePluginRecord {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    project_path: Option<PathBuf>,
    #[serde(default)]
    install_path: Option<PathBuf>,
}

fn collect_installed_plugins(env: &Env, project_canon: Option<&Path>) -> Vec<InstalledPluginEntry> {
    let mut out = Vec::new();
    let project_id = project_canon.map(paths::folder_id);

    // 1. Claude Code plugins from `$CLAUDE_CONFIG_DIR/plugins/installed_plugins.json`
    if let Ok(claude_root) = config_home(env, "CLAUDE_CONFIG_DIR", &[".claude"]) {
        let installed_file = claude_root.join("plugins").join("installed_plugins.json");
        if let Ok(bytes) = read_bounded_bytes(&installed_file, 2 * 1024 * 1024)
            && let Ok(parsed) = serde_json::from_slice::<ClaudeInstalledPluginsFile>(&bytes)
        {
            for (stable_id, records) in parsed.plugins {
                let short_name = stable_id
                    .split_once('@')
                    .map_or(stable_id.as_str(), |(name, _)| name)
                    .to_owned();
                for record in records {
                    let scope = record.scope.as_deref().unwrap_or("user").to_owned();
                    let is_project_scope = matches!(scope.as_str(), "local" | "project");
                    let (install_root, rec_project_id) = if is_project_scope {
                        let rec_proj = record
                            .project_path
                            .as_deref()
                            .map(canonical_or_self)
                            .or_else(|| project_canon.map(Path::to_path_buf));
                        if let (Some(want), Some(have)) = (project_canon, &rec_proj)
                            && want != have.as_path()
                        {
                            continue;
                        }
                        let root = rec_proj.unwrap_or_else(|| claude_root.clone());
                        let pid = project_id.clone().or_else(|| Some(paths::folder_id(&root)));
                        (root, pid)
                    } else {
                        (claude_root.clone(), None)
                    };
                    let meta_key = plugin_meta_key(
                        AgentId::Claude,
                        Some(&scope),
                        &install_root,
                        rec_project_id.as_deref(),
                        &stable_id,
                    );
                    out.push(InstalledPluginEntry {
                        meta_key,
                        agent: AgentId::Claude,
                        is_project_scope,
                        short_name: short_name.clone(),
                        stable_id: stable_id.clone(),
                        install_path: record.install_path.as_deref().map(canonical_or_self),
                    });
                }
            }
        }
    }

    // 2. Antigravity local plugins (`~/.gemini/config/plugins/<name>`)
    if let Ok(home) = paths::user_home(env) {
        let agy_install_root = home.join(".gemini").join("antigravity");
        let agy_plugins_dir = home.join(".gemini").join("config").join("plugins");
        if let Ok(entries) = fs::read_dir(&agy_plugins_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if name.starts_with('.') {
                    continue;
                }
                let meta_key = plugin_meta_key(
                    AgentId::Antigravity,
                    Some("user"),
                    &agy_install_root,
                    None,
                    &name,
                );
                out.push(InstalledPluginEntry {
                    meta_key,
                    agent: AgentId::Antigravity,
                    is_project_scope: false,
                    short_name: name.clone(),
                    stable_id: name,
                    install_path: Some(canonical_or_self(&path)),
                });
            }
        }
    }

    out
}

struct ObservedHit {
    key: String,
    kind: ItemMetaKind,
    ts: String,
    tool_use_id_hash: Option<String>,
}

/// Records skill/plugin usage from one Claude Code `PostToolUse` hook JSON payload on stdin.
/// Deduplicates against the incremental Claude JSONL scanner via hashed `tool_use_id` in
/// `$OAH_HOME/skill-usage-cursor.json`. Always best-effort and non-blocking.
pub fn record_claude_post_tool_use(env: &Env, payload: &str) {
    let Ok(json) = serde_json::from_str::<Value>(payload) else {
        return;
    };
    let Some(tool_name) = json.get("tool_name").and_then(Value::as_str) else {
        return;
    };
    let tool_input = json.get("tool_input");
    let tool_use_hash = json
        .get("tool_use_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(hash_tool_use_id);
    let cwd = json
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let project_root = cwd
        .as_deref()
        .and_then(|dir| paths::locate_project(env, dir).ok().map(|p| p.root))
        .or(cwd);

    let resolver = UsageResolver::build(env, project_root.as_deref());
    let now = rfc3339_utc(SystemTime::now());
    let mut hits = Vec::new();
    collect_claude_tool_hits(
        &resolver,
        tool_name,
        tool_input,
        &now,
        true,
        tool_use_hash.clone(),
        &mut hits,
    );
    if hits.is_empty() {
        return;
    }

    // Hold cursor lock (best-effort) when deduplicating `tool_use_id` against JSONL scans.
    let cursor_path = paths::oah_home(env)
        .ok()
        .map(|home| home.join(CURSOR_FILE_NAME));
    if let Some(ref cp) = cursor_path {
        if let Some(parent) = cp.parent()
            && !parent.is_dir()
        {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(_lock) = FileLock::acquire(cp, BEST_EFFORT_LOCK) {
            let mut cursor = read_cursor(cp);
            if let Some(ref hash) = tool_use_hash
                && cursor.contains_tool_use(hash)
            {
                return;
            }
            let deltas = aggregate_hits(hits);
            if record_usage_batch(env, &deltas)
                && let Some(hash) = tool_use_hash
            {
                cursor.record_tool_use(hash);
                save_cursor(cp, &cursor);
            }
            return;
        }
    }

    let deltas = aggregate_hits(hits);
    let _ = record_usage_batch(env, &deltas);
}

/// Best-effort incremental scan of local Claude Code, Codex, and Antigravity session logs,
/// throttled to at most once every 10 seconds so repeated Desktop refreshes stay instant.
pub fn sync_local_session_usage(env: &Env, project_root: Option<&Path>) {
    let _ = sync_local_session_usage_inner(env, project_root, true);
}

/// Unthrottled variant used by unit tests to force an immediate incremental pass.
#[cfg(test)]
pub(crate) fn sync_local_session_usage_now(env: &Env, project_root: Option<&Path>) {
    let _ = sync_local_session_usage_inner(env, project_root, false);
}

fn sync_local_session_usage_inner(
    env: &Env,
    project_root: Option<&Path>,
    respect_throttle: bool,
) -> Option<()> {
    let cursor_path = paths::oah_home(env).ok()?.join(CURSOR_FILE_NAME);
    if let Some(parent) = cursor_path.parent()
        && !parent.is_dir()
    {
        fs::create_dir_all(parent).ok()?;
    }
    let _lock = FileLock::acquire(&cursor_path, BEST_EFFORT_LOCK).ok()?;
    let mut cursor = read_cursor(&cursor_path);
    let now_ms = unix_millis(SystemTime::now());
    if respect_throttle && now_ms.saturating_sub(cursor.last_scan_ms) < SCAN_THROTTLE_MS {
        return Some(());
    }

    let candidates = collect_session_files(env);
    if candidates.is_empty() {
        return Some(());
    }

    let resolver = UsageResolver::build(env, project_root);
    let started = Instant::now();
    let mut bytes_budget = MAX_SCAN_BYTES_PER_RUN;
    let mut all_hits: Vec<ObservedHit> = Vec::new();
    let mut pending_cursors: Vec<(String, FileCursor)> = Vec::new();

    for (source, path, len, mtime_secs) in candidates {
        if bytes_budget == 0 || started.elapsed() >= MAX_SCAN_DURATION {
            break;
        }
        let file_key = hash_path(&path);
        let prev = cursor.files.get(&file_key).cloned().unwrap_or_default();
        if prev.len == len && prev.mtime_secs == mtime_secs && prev.offset >= len {
            continue;
        }
        let start_offset = if len < prev.offset { 0 } else { prev.offset };
        let Some((new_offset, read_bytes)) = scan_jsonl_file(
            source,
            &path,
            start_offset,
            bytes_budget,
            started,
            &resolver,
            &mut all_hits,
        ) else {
            continue;
        };
        bytes_budget = bytes_budget.saturating_sub(read_bytes);
        pending_cursors.push((
            file_key,
            FileCursor {
                len,
                mtime_secs,
                offset: new_offset,
            },
        ));
    }

    // Filter out Claude `tool_use` events already recorded live by `oah hook usage-track`.
    let mut newly_seen_ids: Vec<String> = Vec::new();
    let mut batch_seen: HashSet<String> = HashSet::new();
    let mut filtered_hits: Vec<ObservedHit> = Vec::with_capacity(all_hits.len());
    for hit in all_hits {
        if let Some(ref hash) = hit.tool_use_id_hash {
            if cursor.contains_tool_use(hash) {
                continue;
            }
            if batch_seen.insert(hash.clone()) {
                newly_seen_ids.push(hash.clone());
            }
        }
        filtered_hits.push(hit);
    }

    if !filtered_hits.is_empty() {
        let deltas = aggregate_hits(filtered_hits);
        // Only advance cursor offsets if `skill-plugin-meta.json` was durably updated;
        // on lock contention, leave offsets untouched so the next scan retries cleanly.
        if !record_usage_batch(env, &deltas) {
            return Some(());
        }
    }

    for (file_key, file_cursor) in pending_cursors {
        cursor.files.insert(file_key, file_cursor);
    }
    for hash in newly_seen_ids {
        cursor.record_tool_use(hash);
    }

    cursor.last_scan_ms = now_ms;
    prune_cursor(&mut cursor);
    if !cursor.files.is_empty() || cursor_path.exists() {
        save_cursor(&cursor_path, &cursor);
    }
    Some(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogSource {
    Claude,
    Codex,
    Antigravity,
}

fn collect_session_files(env: &Env) -> Vec<(LogSource, PathBuf, u64, u64)> {
    let mut all = Vec::new();

    if let Ok(claude_root) = config_home(env, "CLAUDE_CONFIG_DIR", &[".claude"]) {
        let mut claude_files = Vec::new();
        collect_jsonl_depth(&claude_root.join("projects"), 3, &mut claude_files);
        retain_newest(LogSource::Claude, claude_files, &mut all);
    }

    if let Ok(codex_root) = config_home(env, "CODEX_HOME", &[".codex"]) {
        let mut codex_files = Vec::new();
        collect_jsonl_depth(&codex_root.join("sessions"), 5, &mut codex_files);
        retain_newest(LogSource::Codex, codex_files, &mut all);
    }

    if let Ok(home) = paths::user_home(env) {
        let brain_dir = home.join(".gemini").join("antigravity-cli").join("brain");
        let mut agy_files = Vec::new();
        if let Ok(entries) = fs::read_dir(&brain_dir) {
            for entry in entries.flatten() {
                let transcript = entry
                    .path()
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl");
                if let Ok(meta) = fs::symlink_metadata(&transcript)
                    && meta.is_file()
                    && !meta.file_type().is_symlink()
                {
                    let mtime = file_mtime_secs(&meta);
                    agy_files.push((transcript, meta.len(), mtime));
                }
            }
        }
        retain_newest(LogSource::Antigravity, agy_files, &mut all);
    }

    all
}

fn collect_jsonl_depth(dir: &Path, depth: u8, out: &mut Vec<(PathBuf, u64, u64)>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_jsonl_depth(&path, depth - 1, out);
        } else if meta.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"))
        {
            out.push((path, meta.len(), file_mtime_secs(&meta)));
        }
    }
}

fn retain_newest(
    source: LogSource,
    mut files: Vec<(PathBuf, u64, u64)>,
    out: &mut Vec<(LogSource, PathBuf, u64, u64)>,
) {
    files.sort_unstable_by_key(|b| std::cmp::Reverse(b.2));
    files.truncate(MAX_FILES_PER_SOURCE);
    for (path, len, mtime) in files {
        out.push((source, path, len, mtime));
    }
}

enum BoundedLine {
    Eof,
    Partial,
    Complete(usize),
    Oversized(usize),
}

/// Reads a single `\n`-terminated line into `buf` without ever allocating more than `max_bytes`.
/// Oversized lines are drained to the next `\n` so the file cursor advances safely without OOM.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<BoundedLine> {
    buf.clear();
    let mut consumed_total = 0usize;
    let mut oversized = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(if consumed_total == 0 {
                BoundedLine::Eof
            } else {
                BoundedLine::Partial
            });
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if !oversized && buf.len().saturating_add(take) <= max_bytes {
                buf.extend_from_slice(&available[..take]);
            } else {
                oversized = true;
                buf.clear();
            }
            reader.consume(take);
            consumed_total = consumed_total.saturating_add(take);
            return Ok(if oversized {
                BoundedLine::Oversized(consumed_total)
            } else {
                BoundedLine::Complete(consumed_total)
            });
        }
        let avail_len = available.len();
        if !oversized && buf.len().saturating_add(avail_len) <= max_bytes {
            buf.extend_from_slice(available);
        } else {
            oversized = true;
            buf.clear();
        }
        reader.consume(avail_len);
        consumed_total = consumed_total.saturating_add(avail_len);
    }
}

fn scan_jsonl_file(
    source: LogSource,
    path: &Path,
    start_offset: u64,
    bytes_budget: usize,
    started: Instant,
    resolver: &UsageResolver,
    hits: &mut Vec<ObservedHit>,
) -> Option<(u64, usize)> {
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(start_offset)).ok()?;
    let mut reader = BufReader::with_capacity(32 * 1024, file);
    let mut offset = start_offset;
    let mut total_read = 0usize;
    let mut buf = Vec::new();
    let fallback_ts = rfc3339_utc(SystemTime::now());
    let mut session_matches_project = false;

    loop {
        if total_read >= bytes_budget || started.elapsed() >= MAX_SCAN_DURATION {
            break;
        }
        let line_bytes = match read_bounded_line(&mut reader, &mut buf, MAX_LINE_BYTES).ok()? {
            BoundedLine::Eof | BoundedLine::Partial => break,
            BoundedLine::Oversized(n) => {
                offset = offset.saturating_add(n as u64);
                total_read = total_read.saturating_add(n);
                continue;
            }
            BoundedLine::Complete(n) => n,
        };
        offset = offset.saturating_add(line_bytes as u64);
        total_read = total_read.saturating_add(line_bytes);

        let Ok(line) = std::str::from_utf8(&buf) else {
            continue;
        };
        // Track Codex session cwd from `session_meta` lines for project-scope isolation.
        if source == LogSource::Codex
            && line.contains("\"session_meta\"")
            && let Ok(meta_json) = serde_json::from_str::<Value>(line)
            && meta_json.get("type").and_then(Value::as_str) == Some("session_meta")
        {
            let cwd = meta_json
                .get("payload")
                .and_then(|p| p.get("cwd"))
                .and_then(Value::as_str);
            session_matches_project = resolver.matches_project_cwd(cwd);
            continue;
        }
        if !line_may_contain_usage(source, line) {
            continue;
        }
        let Ok(json) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match source {
            LogSource::Claude => parse_claude_jsonl_line(resolver, &json, &fallback_ts, hits),
            LogSource::Codex => {
                parse_codex_jsonl_line(resolver, &json, &fallback_ts, session_matches_project, hits)
            }
            LogSource::Antigravity => parse_agy_jsonl_line(resolver, &json, &fallback_ts, hits),
        }
    }

    Some((offset, total_read))
}

fn contains_skill_md_ci(line: &str) -> bool {
    line.as_bytes()
        .windows(8)
        .any(|w| w.eq_ignore_ascii_case(b"skill.md"))
}

fn line_may_contain_usage(source: LogSource, line: &str) -> bool {
    match source {
        LogSource::Claude => {
            line.contains("\"tool_use\"")
                && (contains_skill_md_ci(line)
                    || line.contains("\"Skill\"")
                    || line.contains("\"mcp__"))
        }
        LogSource::Codex => {
            (line.contains("function_call")
                || line.contains("custom_tool_call")
                || line.contains("mcp_tool_call"))
                && (contains_skill_md_ci(line)
                    || line.contains("mcp__")
                    || line.contains("mcp_tool_call"))
        }
        LogSource::Antigravity => {
            line.contains("\"PLANNER_RESPONSE\"")
                && line.contains("\"tool_calls\"")
                && (contains_skill_md_ci(line) || line.contains("call_mcp_tool"))
        }
    }
}

fn parse_claude_jsonl_line(
    resolver: &UsageResolver,
    json: &Value,
    fallback_ts: &str,
    hits: &mut Vec<ObservedHit>,
) {
    let ts = json
        .get("timestamp")
        .and_then(Value::as_str)
        .filter(|t| chrono::DateTime::parse_from_rfc3339(t).is_ok())
        .unwrap_or(fallback_ts);
    let allow_project_scope = resolver.matches_project_cwd(json.get("cwd").and_then(Value::as_str));

    if let Some(content) = json
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
    {
        for block in content {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            let tool_use_hash = block
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(hash_tool_use_id);
            if let Some(name) = block.get("name").and_then(Value::as_str) {
                collect_claude_tool_hits(
                    resolver,
                    name,
                    block.get("input"),
                    ts,
                    allow_project_scope,
                    tool_use_hash,
                    hits,
                );
            }
        }
    } else if json.get("type").and_then(Value::as_str) == Some("tool_use")
        && let Some(name) = json.get("name").and_then(Value::as_str)
    {
        let tool_use_hash = json
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(hash_tool_use_id);
        collect_claude_tool_hits(
            resolver,
            name,
            json.get("input"),
            ts,
            allow_project_scope,
            tool_use_hash,
            hits,
        );
    }
}

fn collect_claude_tool_hits(
    resolver: &UsageResolver,
    tool_name: &str,
    tool_input: Option<&Value>,
    ts: &str,
    allow_project_scope: bool,
    tool_use_id_hash: Option<String>,
    hits: &mut Vec<ObservedHit>,
) {
    if tool_name == "Skill" {
        if let Some(skill) = tool_input
            .and_then(|i| i.get("skill"))
            .and_then(Value::as_str)
        {
            for (key, kind) in
                resolver.resolve_skill_name(skill, AgentId::Claude, allow_project_scope)
            {
                hits.push(ObservedHit {
                    key,
                    kind,
                    ts: ts.to_owned(),
                    tool_use_id_hash: tool_use_id_hash.clone(),
                });
            }
        }
        return;
    }

    if matches!(tool_name, "Read" | "View") {
        let path_str = tool_input
            .and_then(|i| i.get("file_path").or_else(|| i.get("path")))
            .and_then(Value::as_str);
        if let Some(raw_path) = path_str
            && let Some((key, kind)) = resolver.resolve_skill_path(raw_path, AgentId::Claude)
        {
            hits.push(ObservedHit {
                key,
                kind,
                ts: ts.to_owned(),
                tool_use_id_hash,
            });
        }
        return;
    }

    if tool_name.starts_with("mcp__")
        && let Some((key, kind)) =
            resolver.resolve_mcp_tool(tool_name, AgentId::Claude, allow_project_scope)
    {
        hits.push(ObservedHit {
            key,
            kind,
            ts: ts.to_owned(),
            tool_use_id_hash,
        });
    }
}

fn parse_codex_jsonl_line(
    resolver: &UsageResolver,
    json: &Value,
    fallback_ts: &str,
    allow_project_scope: bool,
    hits: &mut Vec<ObservedHit>,
) {
    if json.get("type").and_then(Value::as_str) != Some("response_item") {
        return;
    }
    let Some(payload) = json.get("payload").and_then(Value::as_object) else {
        return;
    };
    let Some(ptype) = payload.get("type").and_then(Value::as_str) else {
        return;
    };
    if !matches!(
        ptype,
        "function_call" | "custom_tool_call" | "mcp_tool_call"
    ) {
        return;
    }
    let ts = json
        .get("timestamp")
        .and_then(Value::as_str)
        .filter(|t| chrono::DateTime::parse_from_rfc3339(t).is_ok())
        .unwrap_or(fallback_ts);

    if let Some(name) = payload.get("name").and_then(Value::as_str)
        && name.starts_with("mcp__")
        && let Some((key, kind)) =
            resolver.resolve_mcp_tool(name, AgentId::Codex, allow_project_scope)
    {
        hits.push(ObservedHit {
            key,
            kind,
            ts: ts.to_owned(),
            tool_use_id_hash: None,
        });
    }
    if ptype == "mcp_tool_call"
        && let Some(server) = payload.get("server").and_then(Value::as_str)
        && let Some((key, kind)) =
            resolver.resolve_mcp_server(server, AgentId::Codex, allow_project_scope)
    {
        hits.push(ObservedHit {
            key,
            kind,
            ts: ts.to_owned(),
            tool_use_id_hash: None,
        });
    }

    for field in ["arguments", "input"] {
        if let Some(text) = payload.get(field).and_then(Value::as_str) {
            for candidate in extract_skill_md_paths(text) {
                if let Some((key, kind)) = resolver.resolve_skill_path(&candidate, AgentId::Codex) {
                    hits.push(ObservedHit {
                        key,
                        kind,
                        ts: ts.to_owned(),
                        tool_use_id_hash: None,
                    });
                }
            }
        }
    }
}

fn parse_agy_jsonl_line(
    resolver: &UsageResolver,
    json: &Value,
    fallback_ts: &str,
    hits: &mut Vec<ObservedHit>,
) {
    if json.get("type").and_then(Value::as_str) != Some("PLANNER_RESPONSE") {
        return;
    }
    let Some(tool_calls) = json.get("tool_calls").and_then(Value::as_array) else {
        return;
    };
    let ts = json
        .get("created_at")
        .and_then(Value::as_str)
        .filter(|t| chrono::DateTime::parse_from_rfc3339(t).is_ok())
        .unwrap_or(fallback_ts);

    for call in tool_calls {
        let Some(name) = call.get("name").and_then(Value::as_str) else {
            continue;
        };
        let args = call.get("args");
        if name == "read_file" {
            let path_str = args
                .and_then(|a| a.get("Path").or_else(|| a.get("path")))
                .and_then(Value::as_str);
            if let Some(raw_path) = path_str
                && let Some((key, kind)) =
                    resolver.resolve_skill_path(raw_path, AgentId::Antigravity)
            {
                hits.push(ObservedHit {
                    key,
                    kind,
                    ts: ts.to_owned(),
                    tool_use_id_hash: None,
                });
            }
        } else if name == "call_mcp_tool"
            && let Some(server) = args
                .and_then(|a| a.get("ServerName").or_else(|| a.get("server_name")))
                .and_then(Value::as_str)
            && let Some((key, kind)) =
                resolver.resolve_mcp_server(server, AgentId::Antigravity, false)
        {
            hits.push(ObservedHit {
                key,
                kind,
                ts: ts.to_owned(),
                tool_use_id_hash: None,
            });
        }
    }
}

fn unescape_json_path_backslashes(raw: &str) -> String {
    if !raw.contains("\\\\") {
        return raw.to_owned();
    }
    if let Some(rest) = raw.strip_prefix("\\\\\\\\") {
        // JSON-escaped UNC path `\\\\server\\share\\...` -> `\\server\share\...`
        format!("\\\\{}", rest.replace("\\\\", "\\"))
    } else if let Some(rest) = raw.strip_prefix("\\\\") {
        // Already-unescaped UNC path `\\server\share\...` -> preserve leading `\\`.
        format!("\\\\{}", rest.replace("\\\\", "\\"))
    } else {
        raw.replace("\\\\", "\\")
    }
}

fn find_skill_md_end_ci(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let needle = b"skill.md";
    if from + needle.len() > bytes.len() {
        return None;
    }
    bytes[from..]
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
        .map(|rel| from + rel + needle.len())
}

/// Extracts candidate `.../SKILL.md` (case-insensitive) paths from shell commands or JSON argument
/// strings, handling JSON-escaped Windows backslashes, UNC prefixes, and paths containing spaces.
fn extract_skill_md_paths(text: &str) -> Vec<String> {
    let mut results = Vec::new();
    let mut search_from = 0usize;
    while let Some(end) = find_skill_md_end_ci(text, search_from) {
        let before = &text[..end];
        let start = before
            .rfind(['"', '\'', '\n', '\r', '\t', '(', '[', '{', '='])
            .map_or(0, |idx| idx + 1);
        let raw_candidate = before[start..].trim();
        let unescaped = unescape_json_path_backslashes(raw_candidate);
        // For unquoted shell commands like `cat /path/with spaces/.agents/skills/x/SKILL.md`,
        // try trimming leading command words until the remainder looks like an existing path
        // or starts with a path root (`/`, `~`, drive letter, or `\\`).
        let path_part = if Path::new(&unescaped).exists() {
            unescaped
        } else {
            let mut chosen = unescaped.clone();
            for (idx, _) in unescaped.match_indices(' ') {
                let tail = unescaped[idx + 1..].trim_start();
                let looks_like_root = tail.starts_with('/')
                    || tail.starts_with("~/")
                    || tail.starts_with("\\\\")
                    || (tail.len() >= 3
                        && tail.as_bytes()[0].is_ascii_alphabetic()
                        && tail.as_bytes()[1] == b':'
                        && matches!(tail.as_bytes()[2], b'\\' | b'/'));
                if looks_like_root {
                    chosen = tail.to_owned();
                    if Path::new(&chosen).exists() {
                        break;
                    }
                }
            }
            chosen
        };
        let suffix_len = "SKILL.md".len();
        if path_part.len() > suffix_len {
            let sep = path_part.as_bytes()[path_part.len() - suffix_len - 1];
            if matches!(sep, b'/' | b'\\') && !results.contains(&path_part) {
                results.push(path_part);
            }
        }
        search_from = end;
    }
    results
}

fn aggregate_hits(hits: Vec<ObservedHit>) -> Vec<(String, ItemMetaKind, u64, String)> {
    let mut map: BTreeMap<String, (ItemMetaKind, u64, String)> = BTreeMap::new();
    for hit in hits {
        map.entry(hit.key)
            .and_modify(|(_, count, max_ts)| {
                *count = count.saturating_add(1);
                if is_newer_ts(&hit.ts, max_ts) {
                    *max_ts = hit.ts.clone();
                }
            })
            .or_insert((hit.kind, 1, hit.ts));
    }
    map.into_iter()
        .map(|(key, (kind, count, ts))| (key, kind, count, ts))
        .collect()
}

fn is_newer_ts(candidate: &str, current: &str) -> bool {
    match (
        chrono::DateTime::parse_from_rfc3339(candidate),
        chrono::DateTime::parse_from_rfc3339(current),
    ) {
        (Ok(c), Ok(cur)) => c.to_utc() > cur.to_utc(),
        (Ok(_), Err(_)) => true,
        _ => false,
    }
}

fn read_cursor(path: &Path) -> CursorDocument {
    let Ok(bytes) = read_bounded_bytes(path, MAX_CURSOR_BYTES) else {
        return CursorDocument::default();
    };
    serde_json::from_slice::<CursorDocument>(&bytes)
        .ok()
        .filter(|doc| doc.version == CURSOR_SCHEMA_VERSION)
        .unwrap_or_default()
}

fn save_cursor(path: &Path, doc: &CursorDocument) {
    if let Ok(bytes) = serde_json::to_vec(doc)
        && bytes.len() as u64 <= MAX_CURSOR_BYTES
    {
        let _ = write_atomic(path, &bytes);
    }
}

fn prune_cursor(doc: &mut CursorDocument) {
    if doc.files.len() <= MAX_CURSOR_ENTRIES {
        return;
    }
    let mut entries: Vec<(String, u64)> = doc
        .files
        .iter()
        .map(|(k, v)| (k.clone(), v.mtime_secs))
        .collect();
    entries.sort_unstable_by_key(|a| a.1);
    let drop_count = doc.files.len() - MAX_CURSOR_ENTRIES;
    for (key, _) in entries.into_iter().take(drop_count) {
        doc.files.remove(&key);
    }
}

fn read_bounded_bytes(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let mut out = Vec::new();
    file.take(limit + 1).read_to_end(&mut out)?;
    if out.len() as u64 > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file exceeds bounded read limit",
        ));
    }
    Ok(out)
}

fn file_mtime_secs(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn unix_millis(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn hash_path(path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"oah-usage-cursor-v1:");
    hasher.update(path.as_os_str().as_encoded_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn hash_tool_use_id(tool_use_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"oah-tool-use-v1:");
    hasher.update(tool_use_id.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::skill_plugin_meta::lookup_table;
    use tempfile::TempDir;

    fn test_env(home: &Path, project: &Path) -> Env {
        let mut env = Env::new(project).unwrap();
        env.set("HOME", home);
        env.set("USERPROFILE", home);
        env.set("OAH_HOME", home.join(".oah"));
        env.set("CLAUDE_CONFIG_DIR", home.join(".claude"));
        env.set("CODEX_HOME", home.join(".codex"));
        env
    }

    #[test]
    fn claude_post_tool_use_and_jsonl_scanner_deduplicate_via_tool_use_id() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project");
        fs::create_dir_all(home.join(".claude/skills/my-skill")).unwrap();
        fs::write(
            home.join(".claude/skills/my-skill/SKILL.md"),
            "---\nname: my-skill\ndescription: test\n---\n",
        )
        .unwrap();
        fs::create_dir_all(home.join(".claude/plugins/cache/superpowers")).unwrap();
        fs::write(
            home.join(".claude/plugins/installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "superpowers@claude-plugins-official": [{
                        "scope": "user",
                        "installPath": home.join(".claude/plugins/cache/superpowers"),
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::create_dir_all(&project).unwrap();
        let env = test_env(&home, &project);

        let skill_md = home.join(".claude/skills/my-skill/SKILL.md");
        // Live PostToolUse hook fires with `tool_use_id: "toolu_abc123"`.
        record_claude_post_tool_use(
            &env,
            &serde_json::json!({
                "tool_name": "Read",
                "tool_use_id": "toolu_abc123",
                "tool_input": { "file_path": skill_md },
                "cwd": project,
            })
            .to_string(),
        );
        record_claude_post_tool_use(
            &env,
            &serde_json::json!({
                "tool_name": "Skill",
                "tool_use_id": "toolu_def456",
                "tool_input": { "skill": "superpowers:my-skill" },
                "cwd": project,
            })
            .to_string(),
        );
        record_claude_post_tool_use(
            &env,
            &serde_json::json!({
                "tool_name": "mcp__plugin_superpowers_main__run",
                "tool_use_id": "toolu_ghi789",
                "tool_input": {},
                "cwd": project,
            })
            .to_string(),
        );

        // Now the exact same `toolu_abc123` appears in `~/.claude/projects/demo/sess.jsonl`.
        let claude_log_dir = home.join(".claude/projects/demo");
        fs::create_dir_all(&claude_log_dir).unwrap();
        let claude_line = serde_json::json!({
            "timestamp": "2027-01-01T10:00:00Z",
            "cwd": project,
            "message": {
                "content": [{
                    "type": "tool_use",
                    "id": "toolu_abc123",
                    "name": "Read",
                    "input": { "file_path": skill_md }
                }]
            }
        })
        .to_string();
        fs::write(
            claude_log_dir.join("sess.jsonl"),
            format!("{claude_line}\n"),
        )
        .unwrap();

        sync_local_session_usage_now(&env, Some(&project));

        let table = lookup_table(&env).expect("meta table");
        let home_canon = canonical_or_self(&home);
        let skill_key = skill_meta_key(
            SkillScopeDto::User,
            AgentId::Claude,
            &home_canon,
            None,
            &home_canon.join(".claude/skills/my-skill"),
        );
        let plugin_key = plugin_meta_key(
            AgentId::Claude,
            Some("user"),
            &home_canon.join(".claude"),
            None,
            "superpowers@claude-plugins-official",
        );
        // Must stay 2 (NOT 3): `toolu_abc123` was deduplicated!
        assert_eq!(table.get(&skill_key).map(|(_, u)| u.count), Some(2));
        assert_eq!(table.get(&plugin_key).map(|(_, u)| u.count), Some(2));
    }

    #[test]
    fn incremental_session_scanner_counts_claude_codex_agy_without_double_counting() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project");
        let other_project = tmp.path().join("other-project");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&other_project).unwrap();

        let claude_skill = home.join(".claude/skills/alpha");
        let project_skill = project.join(".claude/skills/alpha");
        let codex_skill = home.join(".agents/skills/beta");
        let agy_skill = home.join(".gemini/antigravity/skills/gamma");
        for dir in [&claude_skill, &project_skill, &codex_skill, &agy_skill] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("SKILL.md"), "---\nname: x\ndescription: y\n---\n").unwrap();
        }

        // Claude session log with an oversized line (> 512 KiB) followed by a valid Read + a
        // cross-project Skill call (cwd = other_project -> must credit USER alpha, NOT project alpha!).
        let claude_log_dir = home.join(".claude/projects/demo");
        fs::create_dir_all(&claude_log_dir).unwrap();
        let claude_log = claude_log_dir.join("sess1.jsonl");
        let giant_line = format!("{{\"blob\":\"{}\"}}", "x".repeat(MAX_LINE_BYTES + 1024));
        let claude_line = serde_json::json!({
            "timestamp": "2027-01-01T10:00:00Z",
            "cwd": other_project,
            "message": {
                "content": [{
                    "type": "tool_use",
                    "id": "toolu_1",
                    "name": "Skill",
                    "input": { "skill": "alpha" }
                }]
            }
        })
        .to_string();
        fs::write(&claude_log, format!("{giant_line}\n{claude_line}\n")).unwrap();

        // Codex session log
        let codex_log_dir = home.join(".codex/sessions/2027/01/01");
        fs::create_dir_all(&codex_log_dir).unwrap();
        let codex_log = codex_log_dir.join("rollout.jsonl");
        let codex_line = serde_json::json!({
            "timestamp": "2027-01-01T11:00:00Z",
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call",
                "name": "exec",
                "input": format!("cat {}", codex_skill.join("SKILL.md").display())
            }
        })
        .to_string();
        fs::write(&codex_log, format!("{codex_line}\n")).unwrap();

        // Antigravity transcript log (with a SYSTEM_MESSAGE that must be ignored + a real PLANNER_RESPONSE)
        let agy_log_dir = home.join(".gemini/antigravity-cli/brain/conv1/.system_generated/logs");
        fs::create_dir_all(&agy_log_dir).unwrap();
        let agy_log = agy_log_dir.join("transcript.jsonl");
        let agy_sys = serde_json::json!({
            "type": "SYSTEM_MESSAGE",
            "created_at": "2027-01-01T12:00:00Z",
            "content": format!("Available skill: {}", agy_skill.join("SKILL.md").display())
        })
        .to_string();
        let agy_call = serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "created_at": "2027-01-01T12:05:00Z",
            "tool_calls": [{
                "name": "read_file",
                "args": { "Path": agy_skill.join("SKILL.md") }
            }]
        })
        .to_string();
        fs::write(&agy_log, format!("{agy_sys}\n{agy_call}\n")).unwrap();

        let env = test_env(&home, &project);
        sync_local_session_usage_now(&env, Some(&project));
        // Second scan on unchanged logs must NOT double-count!
        sync_local_session_usage_now(&env, Some(&project));

        let table = lookup_table(&env).expect("meta table");
        let home_canon = canonical_or_self(&home);
        let project_canon = canonical_or_self(&project);
        let project_id = paths::folder_id(&project_canon);
        let k_claude_user = skill_meta_key(
            SkillScopeDto::User,
            AgentId::Claude,
            &home_canon,
            None,
            &home_canon.join(".claude/skills/alpha"),
        );
        let k_claude_project = skill_meta_key(
            SkillScopeDto::Project,
            AgentId::Claude,
            &project_canon,
            Some(&project_id),
            &project_canon.join(".claude/skills/alpha"),
        );
        let k_codex = skill_meta_key(
            SkillScopeDto::User,
            AgentId::Codex,
            &home_canon,
            None,
            &home_canon.join(".agents/skills/beta"),
        );
        let k_agy = skill_meta_key(
            SkillScopeDto::User,
            AgentId::Antigravity,
            &home_canon,
            None,
            &home_canon.join(".gemini/antigravity/skills/gamma"),
        );

        assert_eq!(table.get(&k_claude_user).map(|(_, u)| u.count), Some(1));
        assert_eq!(
            table.get(&k_claude_project).map(|(_, u)| u.count),
            None,
            "session from other_project must not credit active project's scoped skill"
        );
        assert_eq!(
            table
                .get(&k_claude_user)
                .and_then(|(_, u)| u.last_used_at.as_deref()),
            Some("2027-01-01T10:00:00Z")
        );
        assert_eq!(table.get(&k_codex).map(|(_, u)| u.count), Some(1));
        assert_eq!(table.get(&k_agy).map(|(_, u)| u.count), Some(1));

        // Appending one more event with a new id increments ONLY the new entry.
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(&claude_log)
            .unwrap();
        use std::io::Write;
        let claude_line_2 = serde_json::json!({
            "timestamp": "2027-01-01T10:05:00Z",
            "cwd": other_project,
            "message": {
                "content": [{
                    "type": "tool_use",
                    "id": "toolu_2",
                    "name": "Skill",
                    "input": { "skill": "alpha" }
                }]
            }
        })
        .to_string();
        writeln!(f, "{claude_line_2}").unwrap();
        sync_local_session_usage_now(&env, Some(&project));
        let table2 = lookup_table(&env).expect("meta table after append");
        assert_eq!(table2.get(&k_claude_user).map(|(_, u)| u.count), Some(2));
        assert_eq!(table2.get(&k_codex).map(|(_, u)| u.count), Some(1));
        assert_eq!(table2.get(&k_agy).map(|(_, u)| u.count), Some(1));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_skill_attributes_to_visible_engine_key_without_collision() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project");
        fs::create_dir_all(&project).unwrap();
        let codex_dir = home.join(".agents/skills/shared");
        let claude_skills = home.join(".claude/skills");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::create_dir_all(&claude_skills).unwrap();
        fs::write(
            codex_dir.join("SKILL.md"),
            "---\nname: shared\ndescription: s\n---\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&codex_dir, claude_skills.join("shared")).unwrap();

        let env = test_env(&home, &project);
        let resolver = UsageResolver::build(&env, Some(&project));
        let home_canon = canonical_or_self(&home);
        let k_codex = skill_meta_key(
            SkillScopeDto::User,
            AgentId::Codex,
            &home_canon,
            None,
            &home_canon.join(".agents/skills/shared"),
        );
        let k_claude = skill_meta_key(
            SkillScopeDto::User,
            AgentId::Claude,
            &home_canon,
            None,
            &home_canon.join(".claude/skills/shared"),
        );
        assert_ne!(k_codex, k_claude);

        let got_codex = resolver
            .resolve_skill_path(
                &codex_dir.join("SKILL.md").display().to_string(),
                AgentId::Codex,
            )
            .unwrap();
        let got_claude = resolver
            .resolve_skill_path(
                &claude_skills.join("shared/SKILL.md").display().to_string(),
                AgentId::Claude,
            )
            .unwrap();
        assert_eq!(got_codex.0, k_codex);
        assert_eq!(got_claude.0, k_claude);
    }

    #[test]
    fn extract_skill_md_paths_handles_case_insensitive_windows_and_unc_paths() {
        let unc = r#"{"path":"\\\\server\\share\\skills\\demo\\skill.md"}"#;
        assert_eq!(
            extract_skill_md_paths(unc),
            vec![r"\\server\share\skills\demo\skill.md"]
        );
        let win = r#"{"path":"C:\\Users\\<user>\\.agents\\skills\\x\\SKILL.md"}"#;
        assert_eq!(
            extract_skill_md_paths(win),
            vec![r"C:\Users\<user>\.agents\skills\x\SKILL.md"]
        );
    }
}
