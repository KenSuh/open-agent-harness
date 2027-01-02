// 스킬·플러그인 메타데이터·사용량 저장소: $OAH_HOME/skill-plugin-meta.json 에 사용자 정의 라벨과 호출 횟수·최근 사용 시각을 원자적으로 저장하고, SKILL.md·플러그인 설명에서 한 줄 요약을 뽑는다.
//! Local custom labels, 1-line role summaries, and invocation usage tracking for installed skills
//! and plugins, stored exclusively under `$OAH_HOME/skill-plugin-meta.json` via atomic writes.

use super::Ctx;
use crate::config::{AgentId, ConfigError, codes as config_codes};
use crate::dto::{Empty, InstalledSkillDto, SkillScopeDto, rfc3339_utc};
use crate::error::Error;
use crate::fsx::{FileLock, FsxError, FsxErrorKind, LockOptions, write_atomic};
use crate::paths::{self, Env};
use crate::review::frontmatter::frontmatter;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const META_FILE_NAME: &str = "skill-plugin-meta.json";
const SCHEMA_VERSION: u32 = 1;
const MAX_META_BYTES: u64 = 1_048_576;
const MAX_KEY_LEN: usize = 256;
const MAX_LABEL_LEN: usize = 32;
const MAX_LABELS_PER_ITEM: usize = 8;
const MAX_SUMMARY_CHARS: usize = 140;
const MAX_SKILL_MD_BYTES: u64 = 32_768;
const BEST_EFFORT_LOCK_OPTIONS: LockOptions = LockOptions {
    wait: Duration::ZERO,
    poll: Duration::ZERO,
};

/// Built-in DialKit preset color palette names for custom labels.
pub const LABEL_PALETTE: [&str; 8] = [
    "slate", "blue", "emerald", "amber", "rose", "violet", "cyan", "orange",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemMetaKind {
    Skill,
    Plugin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomLabelDto {
    pub text: String,
    pub color: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageStatsDto {
    #[serde(default)]
    pub count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemMetaDto {
    pub key: String,
    pub kind: ItemMetaKind,
    #[serde(default)]
    pub labels: Vec<CustomLabelDto>,
    #[serde(default)]
    pub usage: UsageStatsDto,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPluginMetaListDto {
    pub items: Vec<ItemMetaDto>,
    pub palette: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SetItemLabelsReq {
    pub key: String,
    pub kind: ItemMetaKind,
    pub labels: Vec<CustomLabelDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecordItemUsageReq {
    pub key: String,
    pub kind: ItemMetaKind,
}

/// An installed skill enriched with its DialKit role summary, custom labels, and usage stats.
/// Uses `#[serde(flatten)]` so every existing `InstalledSkillDto` field stays at the top level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnrichedInstalledSkillDto {
    #[serde(flatten)]
    pub skill: InstalledSkillDto,
    pub meta_key: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<CustomLabelDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageStatsDto>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredItemMeta {
    kind: Option<ItemMetaKind>,
    #[serde(default)]
    labels: Vec<CustomLabelDto>,
    #[serde(default)]
    usage: UsageStatsDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MetaDocument {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    items: BTreeMap<String, StoredItemMeta>,
}

fn default_version() -> u32 {
    SCHEMA_VERSION
}

impl Default for MetaDocument {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            items: BTreeMap::new(),
        }
    }
}

/// Bounded, opaque metadata key for a distinct installed skill, derived from its scope, engine,
/// installation root, project identity (when project-scoped), and skill path.
pub fn skill_meta_key(
    scope: SkillScopeDto,
    engine: AgentId,
    install_root: &Path,
    project_id: Option<&str>,
    skill_path: &Path,
) -> String {
    let scope_slug = match scope {
        SkillScopeDto::Project => "project",
        SkillScopeDto::User => "user",
    };
    let (root_norm, path_norm) = normalize_target_path(install_root, skill_path);
    let digest = hash_fields(
        "oah-meta-skill-v1",
        &[
            scope_slug.as_bytes(),
            engine.as_str().as_bytes(),
            project_id.unwrap_or("").as_bytes(),
            root_norm.as_os_str().as_encoded_bytes(),
            path_norm.as_os_str().as_encoded_bytes(),
        ],
    );
    format!("skill:v1:{digest}")
}

/// Bounded, opaque metadata key for a distinct installed plugin, derived from its agent, scope,
/// installation root, project identity (when applicable), and plugin identifier.
pub fn plugin_meta_key(
    agent: AgentId,
    scope: Option<&str>,
    install_root: &Path,
    project_id: Option<&str>,
    plugin_id: &str,
) -> String {
    let root_norm = canonical_or_self(install_root);
    let digest = hash_fields(
        "oah-meta-plugin-v1",
        &[
            agent.as_str().as_bytes(),
            scope.unwrap_or("").as_bytes(),
            project_id.unwrap_or("").as_bytes(),
            root_norm.as_os_str().as_encoded_bytes(),
            plugin_id.as_bytes(),
        ],
    );
    format!("plugin:v1:{digest}")
}

fn canonical_or_self(path: &Path) -> PathBuf {
    paths::simplify_verbatim(fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}

fn normalize_target_path(install_root: &Path, target: &Path) -> (PathBuf, PathBuf) {
    let root_canon = canonical_or_self(install_root);
    let target_norm = if let Ok(rel) = target.strip_prefix(install_root) {
        root_canon.join(rel.components().collect::<PathBuf>())
    } else if let Ok(rel) = target.strip_prefix(&root_canon) {
        root_canon.join(rel.components().collect::<PathBuf>())
    } else if let (Some(parent), Some(name)) = (target.parent(), target.file_name()) {
        canonical_or_self(parent).join(name)
    } else {
        canonical_or_self(target)
    };
    (root_canon, target_norm)
}

fn hash_fields(domain: &str, fields: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    hasher.update((domain.len() as u64).to_be_bytes());
    hasher.update(domain.as_bytes());
    for field in fields {
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Extracts a crisp 1-line role summary from a local skill's `SKILL.md`, with clean fallbacks.
pub fn extract_skill_summary(folder: &Path, name: &str) -> String {
    if let Some(text) = read_bounded_lossy(&folder.join("SKILL.md"), MAX_SKILL_MD_BYTES) {
        let parsed = frontmatter(&text);
        if let Some(summary) = parsed.description.as_deref().and_then(one_line_summary) {
            return summary;
        }
        if let Some(summary) = first_markdown_summary(&text) {
            return summary;
        }
    }
    format!("Local skill · {name}")
}

/// Extracts a crisp 1-line role summary from a plugin's description/source/name.
pub fn extract_plugin_summary(
    description: Option<&str>,
    source: Option<&str>,
    name: &str,
) -> String {
    if let Some(summary) = description.and_then(one_line_summary) {
        return summary;
    }
    if let Some(src) = source.and_then(one_line_summary) {
        return format!("Plugin from {src}");
    }
    format!("Agent plugin · {name}")
}

/// Lists all persisted custom labels and usage telemetry entries from `$OAH_HOME/skill-plugin-meta.json`.
pub fn skill_plugin_meta_list(ctx: &Ctx<'_>, _req: Empty) -> Result<SkillPluginMetaListDto, Error> {
    let project_root = ctx.session.project().map(|open| open.project.root);
    super::skill_usage_sync::sync_local_session_usage(ctx.env, project_root.as_deref());
    let doc = load_strict(ctx.env)?;
    let items = doc
        .items
        .into_iter()
        .map(|(key, stored)| {
            let kind = stored.kind.unwrap_or_else(|| infer_kind(&key));
            ItemMetaDto {
                key,
                kind,
                labels: stored.labels,
                usage: stored.usage,
            }
        })
        .collect();
    Ok(SkillPluginMetaListDto {
        items,
        palette: LABEL_PALETTE.iter().map(|c| (*c).to_owned()).collect(),
    })
}

/// Replaces the custom color labels/tags for one skill or plugin and persists atomically under `$OAH_HOME`.
pub fn skill_plugin_meta_set_labels(
    ctx: &Ctx<'_>,
    req: SetItemLabelsReq,
) -> Result<ItemMetaDto, Error> {
    set_labels_in(ctx.env, &req)
}

/// Records one observed invocation for a skill or plugin (increments count, updates `last_used_at`
/// monotonically) under `$OAH_HOME`.
pub fn skill_plugin_meta_record_usage(
    ctx: &Ctx<'_>,
    req: RecordItemUsageReq,
) -> Result<ItemMetaDto, Error> {
    record_usage_at(ctx.env, &req, SystemTime::now(), LockOptions::default())
}

/// Records an observed skill execution (best-effort with a tightly bounded lock wait, never fails
/// or stalls the caller).
pub fn record_skill_invocation(
    env: &Env,
    scope: SkillScopeDto,
    engine: AgentId,
    install_root: &Path,
    project_id: Option<&str>,
    skill_path: &Path,
) {
    let key = skill_meta_key(scope, engine, install_root, project_id, skill_path);
    let _ = record_usage_at(
        env,
        &RecordItemUsageReq {
            key,
            kind: ItemMetaKind::Skill,
        },
        SystemTime::now(),
        BEST_EFFORT_LOCK_OPTIONS,
    );
}

/// Records an observed plugin execution (best-effort with a single non-waiting lock attempt,
/// never fails or stalls the caller).
pub fn record_plugin_invocation(
    env: &Env,
    agent: AgentId,
    scope: Option<&str>,
    install_root: &Path,
    project_id: Option<&str>,
    plugin_id: &str,
) {
    let key = plugin_meta_key(agent, scope, install_root, project_id, plugin_id);
    let _ = record_usage_at(
        env,
        &RecordItemUsageReq {
            key,
            kind: ItemMetaKind::Plugin,
        },
        SystemTime::now(),
        BEST_EFFORT_LOCK_OPTIONS,
    );
}

/// Records an observed invocation for a locally installed skill given its `SKILL.md` file or
/// skill directory path, computing the exact `skill_meta_key` used by `skills_installed_enriched`.
/// Skills outside recognized project/user skill folders (e.g., bundled kit cache) are ignored.
pub fn record_observed_skill_path(env: &Env, project_root: Option<&Path>, skill_path: &Path) {
    let skill_dir = if skill_path.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
        let Some(parent) = skill_path.parent() else {
            return;
        };
        parent
    } else {
        skill_path
    };
    let canon_dir = canonical_or_self(skill_dir);
    let Some(parent_skills_dir) = canon_dir.parent() else {
        return;
    };

    if let Some(root) = project_root {
        let root_canon = canonical_or_self(root);
        let project_id = paths::folder_id(&root_canon);
        for &(relative, engine, _) in super::installed::PROJECT_LOCATIONS {
            let expected_skills = canonical_or_self(
                &super::installed::config_dir(env, &root_canon, relative).join("skills"),
            );
            if parent_skills_dir == expected_skills {
                record_skill_invocation(
                    env,
                    SkillScopeDto::Project,
                    engine,
                    &root_canon,
                    Some(&project_id),
                    &canon_dir,
                );
                return;
            }
        }
    }

    if let Ok(home) = paths::user_home(env) {
        let home_canon = canonical_or_self(&home);
        for &(relative, engine, _) in super::installed::USER_LOCATIONS {
            let expected_skills = canonical_or_self(
                &super::installed::config_dir(env, &home_canon, relative).join("skills"),
            );
            if parent_skills_dir == expected_skills {
                record_skill_invocation(
                    env,
                    SkillScopeDto::User,
                    engine,
                    &home_canon,
                    None,
                    &canon_dir,
                );
                return;
            }
        }
    }
}

/// Records observed skill and enabled-plugin invocations from a production `skills::selection`
/// pass (e.g., `packet_render::stage_plans` or `native_offer::prepare`).
pub(crate) fn record_selection_observations(
    env: &Env,
    project_root: Option<&Path>,
    selection: &crate::skills::selection::Selection,
) {
    let mut seen_plugins = HashSet::new();
    for skill in &selection.skills {
        if let Some(obs) = &skill.plugin_observation {
            let key = plugin_meta_key(
                obs.agent,
                Some(&obs.scope),
                &obs.install_root,
                obs.project_id.as_deref(),
                &obs.plugin_id,
            );
            if seen_plugins.insert(key) {
                record_plugin_invocation(
                    env,
                    obs.agent,
                    Some(&obs.scope),
                    &obs.install_root,
                    obs.project_id.as_deref(),
                    &obs.plugin_id,
                );
            }
        } else {
            record_observed_skill_path(env, project_root, &skill.path);
        }
    }
}

/// Records observed skill invocations when `oah skills select` binds reviewed skills to a task
/// need and those review IDs match locally installed managed skill copies.
pub(crate) fn record_selected_reviews(env: &Env, project_root: &Path, review_ids: &[String]) {
    use crate::fsx::skill_publish::{Engine, ProjectRoot, SkillLeaf, UserRoot};

    if review_ids.is_empty() {
        return;
    }
    let targets: HashSet<&str> = review_ids.iter().map(String::as_str).collect();
    let root_canon = canonical_or_self(project_root);
    let project_id = paths::folder_id(&root_canon);
    let home_canon = paths::user_home(env).ok().map(|h| canonical_or_self(&h));

    if let Some(home_ref) = home_canon.as_deref()
        && let Ok(project_pin) = ProjectRoot::open(&root_canon, home_ref)
    {
        for (relative, publish_engine, agent) in [
            (".claude", Engine::Claude, AgentId::Claude),
            (".agents", Engine::Codex, AgentId::Codex),
        ] {
            let skills_dir = root_canon.join(relative).join("skills");
            let Ok(entries) = fs::read_dir(&skills_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let Ok(leaf) = SkillLeaf::new(&name) else {
                    continue;
                };
                if let Ok(Some(installed)) = project_pin.installed(publish_engine, &leaf)
                    && targets.contains(installed.binding.review_id.as_str())
                {
                    record_skill_invocation(
                        env,
                        SkillScopeDto::Project,
                        agent,
                        &root_canon,
                        Some(&project_id),
                        &skills_dir.join(&name),
                    );
                }
            }
        }
    }

    if let Some(home_canon) = home_canon
        && let Ok(user_pin) = UserRoot::open(&home_canon)
    {
        for (relative, publish_engine, agent) in [
            (".claude", Engine::Claude, AgentId::Claude),
            (".agents", Engine::Codex, AgentId::Codex),
        ] {
            let skills_dir = home_canon.join(relative).join("skills");
            let Ok(entries) = fs::read_dir(&skills_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let Ok(leaf) = SkillLeaf::new(&name) else {
                    continue;
                };
                if let Ok(Some(installed)) = user_pin.installed(publish_engine, &leaf)
                    && targets.contains(installed.binding.review_id.as_str())
                {
                    record_skill_invocation(
                        env,
                        SkillScopeDto::User,
                        agent,
                        &home_canon,
                        None,
                        &skills_dir.join(&name),
                    );
                }
            }
        }
    }
}

/// Atomically applies a batch of observed `(meta_key, kind, count_delta, last_used_at)`
/// increments under `$OAH_HOME/skill-plugin-meta.json` using a single non-waiting lock attempt.
/// Returns `true` only when the batch was durably persisted (or empty), so callers can avoid
/// advancing incremental scan cursors on lock contention or I/O errors.
pub(crate) fn record_usage_batch(
    env: &Env,
    updates: &[(String, ItemMetaKind, u64, String)],
) -> bool {
    if updates.is_empty() {
        return true;
    }
    with_locked_doc(env, BEST_EFFORT_LOCK_OPTIONS, |doc| {
        for (raw_key, kind, delta, ts) in updates {
            if *delta == 0 {
                continue;
            }
            let Ok(key) = validate_key(raw_key, *kind) else {
                continue;
            };
            let entry = doc.items.entry(key).or_default();
            entry.kind = Some(*kind);
            entry.usage.count = entry.usage.count.saturating_add(*delta);
            entry.usage.last_used_at =
                Some(merge_last_used_at(entry.usage.last_used_at.as_deref(), ts));
        }
        Ok(())
    })
    .is_ok()
}

/// Loads persisted metadata for read-only inventory enrichment (never fails inventory reads).
/// Returns `None` when the metadata file exists but cannot be read or uses an unsupported schema
/// version, so callers can distinguish unavailable telemetry from observed zero usage.
pub(super) fn lookup_table(
    env: &Env,
) -> Option<BTreeMap<String, (Vec<CustomLabelDto>, UsageStatsDto)>> {
    load_strict(env).ok().map(|doc| {
        doc.items
            .into_iter()
            .map(|(key, entry)| (key, (entry.labels, entry.usage)))
            .collect()
    })
}

fn meta_path(env: &Env) -> Result<PathBuf, Error> {
    Ok(paths::oah_home(env)?.join(META_FILE_NAME))
}

fn load_strict(env: &Env) -> Result<MetaDocument, Error> {
    let path = meta_path(env)?;
    read_doc(&path)
}

fn read_doc(path: &Path) -> Result<MetaDocument, Error> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(MetaDocument::default()),
        Err(error) => {
            return Err(FsxError::io(
                FsxErrorKind::Io,
                path,
                "cannot read skill/plugin metadata",
                error,
            )
            .into());
        }
    };
    let mut bytes = Vec::new();
    file.take(MAX_META_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            FsxError::io(
                FsxErrorKind::Io,
                path,
                "cannot read skill/plugin metadata",
                error,
            )
        })?;
    if bytes.len() as u64 > MAX_META_BYTES {
        return Err(invalid("skill-plugin-meta.json exceeds the 1 MiB limit"));
    }
    if bytes.is_empty() {
        return Ok(MetaDocument::default());
    }
    let raw: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| invalid(format!("skill-plugin-meta.json is unreadable: {error}")))?;
    let Some(object) = raw.as_object() else {
        return Err(invalid("skill-plugin-meta.json must contain a JSON object"));
    };
    if let Some(version_val) = object.get("version") {
        let Some(version) = version_val.as_u64() else {
            return Err(invalid(
                "skill-plugin-meta.json has an invalid schema version",
            ));
        };
        if version != u64::from(SCHEMA_VERSION) {
            return Err(invalid(format!(
                "skill-plugin-meta.json schema version {version} is not supported (expected {SCHEMA_VERSION})"
            )));
        }
    }
    let doc: MetaDocument = serde_json::from_value(raw)
        .map_err(|error| invalid(format!("skill-plugin-meta.json is unreadable: {error}")))?;
    if doc.version != SCHEMA_VERSION {
        return Err(invalid(format!(
            "skill-plugin-meta.json schema version {} is not supported (expected {SCHEMA_VERSION})",
            doc.version
        )));
    }
    Ok(doc)
}

fn save_doc(path: &Path, doc: &MetaDocument) -> Result<(), Error> {
    let bytes = serde_json::to_vec_pretty(doc)
        .map_err(|error| invalid(format!("cannot encode skill/plugin metadata: {error}")))?;
    if bytes.len() as u64 > MAX_META_BYTES {
        return Err(invalid(format!(
            "skill-plugin-meta.json exceeds the 1 MiB limit ({} bytes); previous file preserved",
            bytes.len()
        )));
    }
    write_atomic(path, &bytes)?;
    Ok(())
}

fn with_locked_doc<T>(
    env: &Env,
    lock_options: LockOptions,
    mutate: impl FnOnce(&mut MetaDocument) -> Result<T, Error>,
) -> Result<T, Error> {
    let path = meta_path(env)?;
    if let Some(parent) = path.parent()
        && !parent.is_dir()
    {
        fs::create_dir_all(parent).map_err(|error| {
            FsxError::io(FsxErrorKind::Io, parent, "cannot create OAH_HOME", error)
        })?;
    }
    let _lock = FileLock::acquire(&path, lock_options)?;
    let mut doc = read_doc(&path)?;
    let out = mutate(&mut doc)?;
    save_doc(&path, &doc)?;
    Ok(out)
}

fn set_labels_in(env: &Env, req: &SetItemLabelsReq) -> Result<ItemMetaDto, Error> {
    let key = validate_key(&req.key, req.kind)?;
    let labels = validate_labels(&req.labels)?;
    with_locked_doc(env, LockOptions::default(), |doc| {
        let entry = doc.items.entry(key.clone()).or_default();
        entry.kind = Some(req.kind);
        entry.labels = labels.clone();
        let usage = entry.usage.clone();
        if entry.labels.is_empty() && entry.usage.count == 0 && entry.usage.last_used_at.is_none() {
            doc.items.remove(&key);
        }
        Ok(ItemMetaDto {
            key,
            kind: req.kind,
            labels,
            usage,
        })
    })
}

fn record_usage_at(
    env: &Env,
    req: &RecordItemUsageReq,
    now: SystemTime,
    lock_options: LockOptions,
) -> Result<ItemMetaDto, Error> {
    let key = validate_key(&req.key, req.kind)?;
    let timestamp = rfc3339_utc(now);
    with_locked_doc(env, lock_options, |doc| {
        let entry = doc.items.entry(key.clone()).or_default();
        entry.kind = Some(req.kind);
        entry.usage.count = entry.usage.count.saturating_add(1);
        entry.usage.last_used_at = Some(merge_last_used_at(
            entry.usage.last_used_at.as_deref(),
            &timestamp,
        ));
        Ok(ItemMetaDto {
            key,
            kind: req.kind,
            labels: entry.labels.clone(),
            usage: entry.usage.clone(),
        })
    })
}

fn merge_last_used_at(existing: Option<&str>, incoming: &str) -> String {
    let incoming_parsed = chrono::DateTime::parse_from_rfc3339(incoming).ok();
    match (existing, incoming_parsed) {
        (Some(prev), Some(inc)) => match chrono::DateTime::parse_from_rfc3339(prev) {
            Ok(prev_dt) if prev_dt.to_utc() > inc.to_utc() => prev.to_owned(),
            _ => incoming.to_owned(),
        },
        (Some(prev), None) if chrono::DateTime::parse_from_rfc3339(prev).is_ok() => prev.to_owned(),
        _ => incoming.to_owned(),
    }
}

fn validate_key(raw: &str, kind: ItemMetaKind) -> Result<String, Error> {
    let key = raw.trim();
    if key.is_empty() || key.len() > MAX_KEY_LEN || key.chars().any(char::is_control) {
        return Err(invalid(
            "metadata key must be 1..=256 bytes without control characters",
        ));
    }
    let prefix = match kind {
        ItemMetaKind::Skill => "skill:",
        ItemMetaKind::Plugin => "plugin:",
    };
    let Some(rest) = key.strip_prefix(prefix) else {
        return Err(invalid(format!("metadata key must start with {prefix:?}")));
    };
    if rest.is_empty() {
        return Err(invalid("metadata key target cannot be empty"));
    }
    Ok(key.to_owned())
}

fn validate_labels(labels: &[CustomLabelDto]) -> Result<Vec<CustomLabelDto>, Error> {
    if labels.len() > MAX_LABELS_PER_ITEM {
        return Err(invalid(format!(
            "at most {MAX_LABELS_PER_ITEM} custom labels are allowed per item"
        )));
    }
    let mut seen = HashSet::new();
    let mut cleaned = Vec::with_capacity(labels.len());
    for label in labels {
        let text = label.text.trim();
        if text.is_empty()
            || text.chars().count() > MAX_LABEL_LEN
            || text.chars().any(char::is_control)
        {
            return Err(invalid(format!(
                "label text must be 1..={MAX_LABEL_LEN} characters without control characters"
            )));
        }
        let color = validate_color(&label.color)?;
        if seen.insert(text.to_lowercase()) {
            cleaned.push(CustomLabelDto {
                text: text.to_owned(),
                color,
            });
        }
    }
    Ok(cleaned)
}

fn validate_color(raw: &str) -> Result<String, Error> {
    let normalized = raw.trim().to_ascii_lowercase();
    if LABEL_PALETTE.contains(&normalized.as_str()) {
        return Ok(normalized);
    }
    let bytes = normalized.as_bytes();
    if bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return Ok(normalized);
    }
    Err(invalid(
        "label color must be a preset palette token or #rrggbb hex color",
    ))
}

fn infer_kind(key: &str) -> ItemMetaKind {
    if key.starts_with("plugin:") {
        ItemMetaKind::Plugin
    } else {
        ItemMetaKind::Skill
    }
}

fn invalid(message: impl Into<String>) -> Error {
    ConfigError::new(config_codes::INVALID, message.into()).into()
}

fn read_bounded_lossy(path: &Path, limit: u64) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn one_line_summary(raw: &str) -> Option<String> {
    let mut collapsed = String::new();
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .all(|c| c == '\u{fffd}' || c.is_whitespace())
    {
        return None;
    }
    Some(truncate_chars(trimmed, MAX_SUMMARY_CHARS))
}

fn first_markdown_summary(text: &str) -> Option<String> {
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut index = 0;
    if lines.first().is_some_and(|first| first.trim() == "---")
        && let Some(end) = (1..lines.len()).find(|&i| matches!(lines[i].trim(), "---" | "..."))
    {
        index = end + 1;
    }
    let mut in_fence = false;
    let mut heading_fallback: Option<String> = None;
    for raw_line in &lines[index..] {
        let line = raw_line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence
            || line.is_empty()
            || line.starts_with("<!--")
            || line
                .chars()
                .all(|c| matches!(c, '-' | '*' | '_' | '=' | '|'))
        {
            continue;
        }
        if let Some(heading) = line.strip_prefix('#') {
            let clean = heading.trim_start_matches('#').trim();
            if heading_fallback.is_none() {
                heading_fallback = one_line_summary(clean);
            }
            continue;
        }
        let cleaned = line
            .trim_start_matches(['>', '-', '*', '+'])
            .trim()
            .replace(['`', '*'], "");
        if let Some(summary) = one_line_summary(&cleaned) {
            return Some(summary);
        }
    }
    heading_fallback
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    if let Some(space) = out.rfind(' ')
        && space >= keep / 2
    {
        out.truncate(space);
    }
    let out = out.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':'));
    format!("{out}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Session;
    use crate::error::Coded;
    use crate::tasks::{CancelToken, NoProgress};

    fn test_env() -> (tempfile::TempDir, Env) {
        let dir = tempfile::tempdir().unwrap();
        let oah_home = dir.path().join("oah-home");
        let env = Env::new(dir.path())
            .unwrap()
            .with("PATH", std::env::var_os("PATH").unwrap_or_default())
            .with(
                if cfg!(windows) { "USERPROFILE" } else { "HOME" },
                dir.path(),
            )
            .with("OAH_HOME", &oah_home);
        (dir, env)
    }

    #[test]
    fn extracts_one_line_summary_from_frontmatter_markdown_and_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let fm_dir = dir.path().join("fm");
        fs::create_dir_all(&fm_dir).unwrap();
        fs::write(
            fm_dir.join("SKILL.md"),
            "---\nname: reviewer\ndescription: >\n  Reviews pull requests\n  for security and style.\n---\n\n# Reviewer\n",
        )
        .unwrap();
        assert_eq!(
            extract_skill_summary(&fm_dir, "reviewer"),
            "Reviews pull requests for security and style."
        );

        let body_dir = dir.path().join("body");
        fs::create_dir_all(&body_dir).unwrap();
        fs::write(
            body_dir.join("SKILL.md"),
            "# Formatter\n\nFormats Rust and TypeScript files cleanly.\n",
        )
        .unwrap();
        assert_eq!(
            extract_skill_summary(&body_dir, "formatter"),
            "Formats Rust and TypeScript files cleanly."
        );

        let raw_dir = dir.path().join("raw");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::write(raw_dir.join("SKILL.md"), [0xff, 0xfe]).unwrap();
        assert_eq!(
            extract_skill_summary(&raw_dir, "broken"),
            "Local skill · broken"
        );

        let empty_dir = dir.path().join("empty");
        fs::create_dir_all(&empty_dir).unwrap();
        fs::write(empty_dir.join("SKILL.md"), "   \n").unwrap();
        assert_eq!(
            extract_skill_summary(&empty_dir, "blank"),
            "Local skill · blank"
        );
    }

    #[test]
    fn extracts_plugin_summary_with_fallbacks() {
        assert_eq!(
            extract_plugin_summary(Some("  Linting\nand formatting  "), Some("market"), "lint"),
            "Linting and formatting"
        );
        assert_eq!(
            extract_plugin_summary(None, Some("acme-market"), "lint"),
            "Plugin from acme-market"
        );
        assert_eq!(
            extract_plugin_summary(None, None, "lint"),
            "Agent plugin · lint"
        );
    }

    #[test]
    fn persists_labels_and_usage_atomically_under_oah_home() {
        let (dir, env) = test_env();
        let session = Session::new(env.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);

        let skill_dir = dir.path().join(".agents/skills/tidy");
        let key = skill_meta_key(
            SkillScopeDto::User,
            AgentId::Codex,
            dir.path(),
            None,
            &skill_dir,
        );
        assert!(key.starts_with("skill:v1:"));
        assert!(key.len() <= MAX_KEY_LEN);
        let saved = skill_plugin_meta_set_labels(
            &ctx,
            SetItemLabelsReq {
                key: key.clone(),
                kind: ItemMetaKind::Skill,
                labels: vec![
                    CustomLabelDto {
                        text: " Core ".into(),
                        color: "BLUE".into(),
                    },
                    CustomLabelDto {
                        text: "core".into(),
                        color: "rose".into(),
                    },
                    CustomLabelDto {
                        text: "qa".into(),
                        color: "#10B981".into(),
                    },
                ],
            },
        )
        .unwrap();
        assert_eq!(
            saved.labels,
            vec![
                CustomLabelDto {
                    text: "Core".into(),
                    color: "blue".into(),
                },
                CustomLabelDto {
                    text: "qa".into(),
                    color: "#10b981".into(),
                },
            ]
        );
        assert_eq!(saved.usage.count, 0);

        let u1 = skill_plugin_meta_record_usage(
            &ctx,
            RecordItemUsageReq {
                key: key.clone(),
                kind: ItemMetaKind::Skill,
            },
        )
        .unwrap();
        assert_eq!(u1.usage.count, 1);
        assert!(u1.usage.last_used_at.is_some());

        let u2 = skill_plugin_meta_record_usage(
            &ctx,
            RecordItemUsageReq {
                key: key.clone(),
                kind: ItemMetaKind::Skill,
            },
        )
        .unwrap();
        assert_eq!(u2.usage.count, 2);

        let listed = skill_plugin_meta_list(&ctx, Empty {}).unwrap();
        assert_eq!(listed.items.len(), 1);
        assert_eq!(listed.items[0].key, key);
        assert_eq!(listed.items[0].labels.len(), 2);
        assert_eq!(listed.items[0].usage.count, 2);
        assert!(
            paths::oah_home(&env)
                .unwrap()
                .join(META_FILE_NAME)
                .is_file()
        );
    }

    #[test]
    fn rejects_invalid_keys_colors_and_excess_labels() {
        let (_dir, env) = test_env();
        let session = Session::new(env);
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);

        assert!(
            skill_plugin_meta_set_labels(
                &ctx,
                SetItemLabelsReq {
                    key: "plugin:codex:foo".into(),
                    kind: ItemMetaKind::Skill,
                    labels: vec![],
                },
            )
            .is_err()
        );
        assert!(
            skill_plugin_meta_set_labels(
                &ctx,
                SetItemLabelsReq {
                    key: "skill:user:codex:foo".into(),
                    kind: ItemMetaKind::Skill,
                    labels: vec![CustomLabelDto {
                        text: "bad".into(),
                        color: "url(javascript:alert(1))".into(),
                    }],
                },
            )
            .is_err()
        );
        let too_many = (0..9)
            .map(|i| CustomLabelDto {
                text: format!("tag-{i}"),
                color: "slate".into(),
            })
            .collect();
        assert!(
            skill_plugin_meta_set_labels(
                &ctx,
                SetItemLabelsReq {
                    key: "skill:user:codex:foo".into(),
                    kind: ItemMetaKind::Skill,
                    labels: too_many,
                },
            )
            .is_err()
        );
    }

    #[test]
    fn skills_installed_enriched_flattens_base_fields_with_summary_labels_and_usage() {
        let (dir, env) = test_env();
        let skill_dir = dir.path().join(".agents/skills/linter");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: linter\ndescription: Checks formatting and lint rules.\n---\n",
        )
        .unwrap();

        let session = Session::new(env);
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);
        let key = skill_meta_key(
            SkillScopeDto::User,
            AgentId::Codex,
            dir.path(),
            None,
            &skill_dir,
        );
        skill_plugin_meta_set_labels(
            &ctx,
            SetItemLabelsReq {
                key: key.clone(),
                kind: ItemMetaKind::Skill,
                labels: vec![CustomLabelDto {
                    text: "CI".into(),
                    color: "cyan".into(),
                }],
            },
        )
        .unwrap();
        skill_plugin_meta_record_usage(
            &ctx,
            RecordItemUsageReq {
                key: key.clone(),
                kind: ItemMetaKind::Skill,
            },
        )
        .unwrap();

        let rows = crate::app::skills_installed_enriched(&ctx, Empty {}).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.skill.name, "linter");
        assert_eq!(row.meta_key, key);
        assert_eq!(row.summary, "Checks formatting and lint rules.");
        assert_eq!(row.labels.len(), 1);
        assert_eq!(row.labels[0].text, "CI");
        let usage = row.usage.as_ref().expect("usage telemetry available");
        assert_eq!(usage.count, 1);
        assert!(usage.last_used_at.is_some());

        let json = serde_json::to_value(row).unwrap();
        assert_eq!(json["name"], "linter");
        assert_eq!(json["engine"], "codex");
        assert_eq!(json["scope"], "user");
        assert_eq!(json["summary"], "Checks formatting and lint rules.");
        assert_eq!(json["usage"]["count"], 1);
    }

    #[test]
    fn duplicate_skill_names_across_roots_do_not_collide() {
        let (dir, env) = test_env();
        let agents_lint = dir.path().join(".agents/skills/lint");
        let codex_lint = dir.path().join(".codex/skills/lint");
        fs::create_dir_all(&agents_lint).unwrap();
        fs::create_dir_all(&codex_lint).unwrap();
        fs::write(
            agents_lint.join("SKILL.md"),
            "---\nname: lint\ndescription: Shared agents lint.\n---\n",
        )
        .unwrap();
        fs::write(
            codex_lint.join("SKILL.md"),
            "---\nname: lint\ndescription: Codex-only lint.\n---\n",
        )
        .unwrap();

        let session = Session::new(env);
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);

        let initial = crate::app::skills_installed_enriched(&ctx, Empty {}).unwrap();
        assert_eq!(initial.len(), 2);
        let agents_row = initial
            .iter()
            .find(|r| r.skill.location.contains(".agents"))
            .unwrap();
        let codex_row = initial
            .iter()
            .find(|r| r.skill.location.contains(".codex"))
            .unwrap();
        assert_ne!(agents_row.meta_key, codex_row.meta_key);
        assert!(agents_row.meta_key.starts_with("skill:v1:"));
        assert!(codex_row.meta_key.starts_with("skill:v1:"));

        skill_plugin_meta_set_labels(
            &ctx,
            SetItemLabelsReq {
                key: agents_row.meta_key.clone(),
                kind: ItemMetaKind::Skill,
                labels: vec![CustomLabelDto {
                    text: "AgentsOnly".into(),
                    color: "blue".into(),
                }],
            },
        )
        .unwrap();
        skill_plugin_meta_record_usage(
            &ctx,
            RecordItemUsageReq {
                key: agents_row.meta_key.clone(),
                kind: ItemMetaKind::Skill,
            },
        )
        .unwrap();

        let updated = crate::app::skills_installed_enriched(&ctx, Empty {}).unwrap();
        let agents_after = updated
            .iter()
            .find(|r| r.skill.location.contains(".agents"))
            .unwrap();
        let codex_after = updated
            .iter()
            .find(|r| r.skill.location.contains(".codex"))
            .unwrap();
        assert_eq!(agents_after.labels.len(), 1);
        assert_eq!(agents_after.labels[0].text, "AgentsOnly");
        assert_eq!(agents_after.usage.as_ref().unwrap().count, 1);

        assert!(codex_after.labels.is_empty());
        assert_eq!(codex_after.usage.as_ref().unwrap().count, 0);
        assert!(codex_after.usage.as_ref().unwrap().last_used_at.is_none());
    }

    #[test]
    fn duplicate_skill_and_plugin_names_across_projects_do_not_collide() {
        let (dir, env) = test_env();
        let proj_a = dir.path().join("proj-a");
        let proj_b = dir.path().join("proj-b");
        for proj in [&proj_a, &proj_b] {
            let skill = proj.join(".claude/skills/lint");
            fs::create_dir_all(&skill).unwrap();
            fs::write(
                skill.join("SKILL.md"),
                "---\nname: lint\ndescription: Project lint.\n---\n",
            )
            .unwrap();
        }

        let session = Session::new(env);
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);

        let open_a = crate::app::project_open(&ctx, &proj_a).unwrap();
        let rows_a = crate::app::skills_installed_enriched(&ctx, Empty {}).unwrap();
        let key_a = rows_a
            .iter()
            .find(|r| r.skill.scope == SkillScopeDto::Project && r.skill.name == "lint")
            .unwrap()
            .meta_key
            .clone();
        skill_plugin_meta_set_labels(
            &ctx,
            SetItemLabelsReq {
                key: key_a.clone(),
                kind: ItemMetaKind::Skill,
                labels: vec![CustomLabelDto {
                    text: "ProjA".into(),
                    color: "emerald".into(),
                }],
            },
        )
        .unwrap();
        skill_plugin_meta_record_usage(
            &ctx,
            RecordItemUsageReq {
                key: key_a.clone(),
                kind: ItemMetaKind::Skill,
            },
        )
        .unwrap();

        let open_b = crate::app::project_open(&ctx, &proj_b).unwrap();
        let rows_b = crate::app::skills_installed_enriched(&ctx, Empty {}).unwrap();
        let row_b = rows_b
            .iter()
            .find(|r| r.skill.scope == SkillScopeDto::Project && r.skill.name == "lint")
            .unwrap();
        assert_ne!(row_b.meta_key, key_a);
        assert!(row_b.labels.is_empty());
        assert_eq!(row_b.usage.as_ref().unwrap().count, 0);

        // Plugin keys also isolate project/local scopes across projects while sharing user scope.
        let plug_a = plugin_meta_key(
            AgentId::Claude,
            Some("project"),
            &proj_a,
            Some(&open_a.id),
            "lint@market:project",
        );
        let plug_b = plugin_meta_key(
            AgentId::Claude,
            Some("project"),
            &proj_b,
            Some(&open_b.id),
            "lint@market:project",
        );
        assert_ne!(plug_a, plug_b);
        let plug_user_1 = plugin_meta_key(
            AgentId::Claude,
            Some("user"),
            dir.path(),
            None,
            "lint@market:user",
        );
        let plug_user_2 = plugin_meta_key(
            AgentId::Claude,
            Some("user"),
            dir.path(),
            None,
            "lint@market:user",
        );
        assert_eq!(plug_user_1, plug_user_2);
    }

    #[test]
    fn enforces_one_mib_cap_before_write_for_labels_and_usage() {
        let (_dir, env) = test_env();
        let session = Session::new(env.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);

        // Build a compact JSON file well under 1 MiB (~630 KiB) whose pretty-printed encoding
        // exceeds 1 MiB, matching the R1 overflow scenario.
        let mut items = BTreeMap::new();
        for i in 0..6_100 {
            items.insert(
                format!("skill:v1:{i:064x}"),
                StoredItemMeta {
                    kind: Some(ItemMetaKind::Skill),
                    labels: vec![],
                    usage: UsageStatsDto {
                        count: 1,
                        last_used_at: None,
                    },
                },
            );
        }
        let doc = MetaDocument {
            version: SCHEMA_VERSION,
            items,
        };
        let compact = serde_json::to_vec(&doc).unwrap();
        assert!(
            (compact.len() as u64) < MAX_META_BYTES,
            "compact fixture must be readable under 1 MiB"
        );
        assert!(
            (serde_json::to_vec_pretty(&doc).unwrap().len() as u64) > MAX_META_BYTES,
            "pretty fixture must exceed 1 MiB"
        );

        let path = meta_path(&env).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &compact).unwrap();
        assert_eq!(
            skill_plugin_meta_list(&ctx, Empty {}).unwrap().items.len(),
            6_100
        );

        let label_err = skill_plugin_meta_set_labels(
            &ctx,
            SetItemLabelsReq {
                key: "skill:v1:overflow-label".into(),
                kind: ItemMetaKind::Skill,
                labels: vec![CustomLabelDto {
                    text: "tag".into(),
                    color: "blue".into(),
                }],
            },
        )
        .unwrap_err();
        assert_eq!(label_err.code(), config_codes::INVALID);
        assert_eq!(fs::read(&path).unwrap(), compact);
        assert_eq!(
            skill_plugin_meta_list(&ctx, Empty {}).unwrap().items.len(),
            6_100
        );

        let usage_err = skill_plugin_meta_record_usage(
            &ctx,
            RecordItemUsageReq {
                key: "skill:v1:overflow-usage".into(),
                kind: ItemMetaKind::Skill,
            },
        )
        .unwrap_err();
        assert_eq!(usage_err.code(), config_codes::INVALID);
        assert_eq!(fs::read(&path).unwrap(), compact);
        assert_eq!(
            skill_plugin_meta_list(&ctx, Empty {}).unwrap().items.len(),
            6_100
        );
    }

    #[test]
    fn best_effort_telemetry_completes_quickly_when_lock_is_held() {
        let (dir, env) = test_env();
        let path = meta_path(&env).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let held = FileLock::acquire(&path, LockOptions::default()).unwrap();

        let skill_dir = dir.path().join(".agents/skills/fast");
        let total_start = std::time::Instant::now();
        for _ in 0..5 {
            let s0 = std::time::Instant::now();
            record_skill_invocation(
                &env,
                SkillScopeDto::User,
                AgentId::Codex,
                dir.path(),
                None,
                &skill_dir,
            );
            let d_skill = s0.elapsed();
            assert!(
                d_skill < Duration::from_millis(20),
                "contended skill telemetry exceeded 20ms budget: {d_skill:?}"
            );

            let p0 = std::time::Instant::now();
            record_plugin_invocation(
                &env,
                AgentId::Codex,
                Some("user"),
                dir.path(),
                None,
                "fast@market",
            );
            let d_plugin = p0.elapsed();
            assert!(
                d_plugin < Duration::from_millis(20),
                "contended plugin telemetry exceeded 20ms budget: {d_plugin:?}"
            );
        }
        let total_elapsed = total_start.elapsed();
        assert!(
            total_elapsed < Duration::from_millis(100),
            "10 non-waiting best-effort telemetry calls stalled for {total_elapsed:?} under a held lock"
        );
        assert!(
            !path.exists(),
            "contended best-effort telemetry must not write while another writer holds the lock"
        );

        // Explicit user label save MUST keep the normal serialized writer lock (blocks until release).
        let session = Session::new(env);
        let key = skill_meta_key(
            SkillScopeDto::User,
            AgentId::Codex,
            dir.path(),
            None,
            &skill_dir,
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let cancel = CancelToken::new();
            let ctx = session.ctx(&cancel, &NoProgress);
            tx.send(()).unwrap();
            skill_plugin_meta_set_labels(
                &ctx,
                SetItemLabelsReq {
                    key,
                    kind: ItemMetaKind::Skill,
                    labels: vec![CustomLabelDto {
                        text: "Ready".into(),
                        color: "emerald".into(),
                    }],
                },
            )
            .unwrap()
        });
        rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !writer.is_finished(),
            "explicit label save must wait on the writer lock instead of dropping writes"
        );
        drop(held);

        let saved = writer.join().unwrap();
        assert_eq!(saved.labels.len(), 1);
        assert_eq!(saved.labels[0].text, "Ready");
    }

    #[test]
    fn rejects_unsupported_future_schema_version_without_mutating_file() {
        let (dir, env) = test_env();
        let skill_dir = dir.path().join(".agents/skills/future");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: future\ndescription: Future test skill.\n---\n",
        )
        .unwrap();

        let path = meta_path(&env).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let v2_bytes = br#"{"version":2,"future_field":{"keep":true},"items":{}}"#;
        fs::write(&path, v2_bytes).unwrap();

        let session = Session::new(env.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);

        let list_err = skill_plugin_meta_list(&ctx, Empty {}).unwrap_err();
        assert_eq!(list_err.code(), config_codes::INVALID);
        assert!(list_err.message().contains("version 2"));

        let key = skill_meta_key(
            SkillScopeDto::User,
            AgentId::Codex,
            dir.path(),
            None,
            &skill_dir,
        );
        assert!(
            skill_plugin_meta_set_labels(
                &ctx,
                SetItemLabelsReq {
                    key: key.clone(),
                    kind: ItemMetaKind::Skill,
                    labels: vec![CustomLabelDto {
                        text: "Test".into(),
                        color: "blue".into(),
                    }],
                },
            )
            .is_err()
        );
        assert!(
            skill_plugin_meta_record_usage(
                &ctx,
                RecordItemUsageReq {
                    key,
                    kind: ItemMetaKind::Skill,
                },
            )
            .is_err()
        );
        record_skill_invocation(
            &env,
            SkillScopeDto::User,
            AgentId::Codex,
            dir.path(),
            None,
            &skill_dir,
        );

        // Original bytes must survive completely untouched (never downgraded to v1).
        assert_eq!(fs::read(&path).unwrap(), v2_bytes);

        // Enriched inventory stays readable and reports usage as unavailable (None), not 0 calls.
        let rows = crate::app::skills_installed_enriched(&ctx, Empty {}).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].usage.is_none());
    }

    #[test]
    fn merges_last_used_at_monotonically_on_reversed_timestamps_and_delay() {
        let (_dir, env) = test_env();
        let key = "skill:v1:monotonic-test".to_owned();
        let req = RecordItemUsageReq {
            key: key.clone(),
            kind: ItemMetaKind::Skill,
        };
        let t_older = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_050);
        let t_newer = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_100);
        let newer_iso = rfc3339_utc(t_newer);

        let first = record_usage_at(&env, &req, t_newer, LockOptions::default()).unwrap();
        assert_eq!(first.usage.count, 1);
        assert_eq!(
            first.usage.last_used_at.as_deref(),
            Some(newer_iso.as_str())
        );

        // Delayed writer with an older timestamp arrives second: count increments, timestamp stays newer.
        let second = record_usage_at(&env, &req, t_older, LockOptions::default()).unwrap();
        assert_eq!(second.usage.count, 2);
        assert_eq!(
            second.usage.last_used_at.as_deref(),
            Some(newer_iso.as_str())
        );

        // Concurrent delayed writer waiting on the lock while a newer write commits first.
        let t_newest = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_200);
        let t_delayed = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_150);
        let newest_iso = rfc3339_utc(t_newest);

        let path = meta_path(&env).unwrap();
        let lock = FileLock::acquire(&path, LockOptions::default()).unwrap();
        let env_delayed = env.clone();
        let req_delayed = req.clone();
        let handle = std::thread::spawn(move || {
            record_usage_at(
                &env_delayed,
                &req_delayed,
                t_delayed,
                LockOptions::default(),
            )
            .unwrap()
        });
        // Give the delayed thread time to start waiting on the lock, then commit the newer event
        // directly before releasing the lock.
        std::thread::sleep(Duration::from_millis(30));
        {
            let mut doc = read_doc(&path).unwrap();
            let entry = doc.items.entry(key.clone()).or_default();
            entry.usage.count += 1;
            entry.usage.last_used_at = Some(merge_last_used_at(
                entry.usage.last_used_at.as_deref(),
                &newest_iso,
            ));
            save_doc(&path, &doc).unwrap();
        }
        drop(lock);

        let after_delayed = handle.join().unwrap();
        assert_eq!(after_delayed.usage.count, 4);
        assert_eq!(
            after_delayed.usage.last_used_at.as_deref(),
            Some(newest_iso.as_str())
        );
    }
}
