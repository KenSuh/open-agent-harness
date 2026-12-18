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
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const META_FILE_NAME: &str = "skill-plugin-meta.json";
const SCHEMA_VERSION: u32 = 1;
const MAX_META_BYTES: u64 = 1_048_576;
const MAX_KEY_LEN: usize = 256;
const MAX_LABEL_LEN: usize = 32;
const MAX_LABELS_PER_ITEM: usize = 8;
const MAX_SUMMARY_CHARS: usize = 140;
const MAX_SKILL_MD_BYTES: u64 = 32_768;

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
    pub usage: UsageStatsDto,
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

/// Canonical metadata key for an installed skill.
pub fn skill_meta_key(scope: SkillScopeDto, engine: AgentId, name: &str) -> String {
    let scope_slug = match scope {
        SkillScopeDto::Project => "project",
        SkillScopeDto::User => "user",
    };
    format!("skill:{scope_slug}:{}:{name}", engine.as_str())
}

/// Canonical metadata key for an installed plugin.
pub fn plugin_meta_key(agent: AgentId, id: &str) -> String {
    format!("plugin:{}:{id}", agent.as_str())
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
pub fn skill_plugin_meta_list(
    ctx: &Ctx<'_>,
    _req: Empty,
) -> Result<SkillPluginMetaListDto, Error> {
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

/// Records one invocation for a skill or plugin (increments count, updates `last_used_at`) under `$OAH_HOME`.
pub fn skill_plugin_meta_record_usage(
    ctx: &Ctx<'_>,
    req: RecordItemUsageReq,
) -> Result<ItemMetaDto, Error> {
    record_usage_at(ctx.env, &req, SystemTime::now())
}

/// Records a skill invocation (best-effort, never fails the caller).
pub fn record_skill_invocation(env: &Env, scope: SkillScopeDto, engine: AgentId, name: &str) {
    let key = skill_meta_key(scope, engine, name);
    let _ = record_usage_at(
        env,
        &RecordItemUsageReq {
            key,
            kind: ItemMetaKind::Skill,
        },
        SystemTime::now(),
    );
}

/// Records a plugin invocation (best-effort, never fails the caller).
pub fn record_plugin_invocation(env: &Env, agent: AgentId, plugin_id: &str) {
    let key = plugin_meta_key(agent, plugin_id);
    let _ = record_usage_at(
        env,
        &RecordItemUsageReq {
            key,
            kind: ItemMetaKind::Plugin,
        },
        SystemTime::now(),
    );
}

/// Loads persisted metadata for read-only inventory enrichment (never fails inventory reads).
pub(super) fn lookup_table(env: &Env) -> BTreeMap<String, (Vec<CustomLabelDto>, UsageStatsDto)> {
    load_strict(env)
        .unwrap_or_default()
        .items
        .into_iter()
        .map(|(key, entry)| (key, (entry.labels, entry.usage)))
        .collect()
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
    let doc: MetaDocument = serde_json::from_slice(&bytes)
        .map_err(|error| invalid(format!("skill-plugin-meta.json is unreadable: {error}")))?;
    Ok(doc)
}

fn save_doc(path: &Path, doc: &MetaDocument) -> Result<(), Error> {
    let bytes = serde_json::to_vec_pretty(doc)
        .map_err(|error| invalid(format!("cannot encode skill/plugin metadata: {error}")))?;
    write_atomic(path, &bytes)?;
    Ok(())
}

fn with_locked_doc<T>(
    env: &Env,
    mutate: impl FnOnce(&mut MetaDocument) -> Result<T, Error>,
) -> Result<T, Error> {
    let path = meta_path(env)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            FsxError::io(FsxErrorKind::Io, parent, "cannot create OAH_HOME", error)
        })?;
    }
    let _lock = FileLock::acquire(&path, LockOptions::default())?;
    let mut doc = read_doc(&path)?;
    doc.version = SCHEMA_VERSION;
    let out = mutate(&mut doc)?;
    save_doc(&path, &doc)?;
    Ok(out)
}

fn set_labels_in(env: &Env, req: &SetItemLabelsReq) -> Result<ItemMetaDto, Error> {
    let key = validate_key(&req.key, req.kind)?;
    let labels = validate_labels(&req.labels)?;
    with_locked_doc(env, |doc| {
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
) -> Result<ItemMetaDto, Error> {
    let key = validate_key(&req.key, req.kind)?;
    let timestamp = rfc3339_utc(now);
    with_locked_doc(env, |doc| {
        let entry = doc.items.entry(key.clone()).or_default();
        entry.kind = Some(req.kind);
        entry.usage.count = entry.usage.count.saturating_add(1);
        entry.usage.last_used_at = Some(timestamp);
        Ok(ItemMetaDto {
            key,
            kind: req.kind,
            labels: entry.labels.clone(),
            usage: entry.usage.clone(),
        })
    })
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
    if trimmed.is_empty() || trimmed.chars().all(|c| c == '\u{fffd}' || c.is_whitespace()) {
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
            || line.chars().all(|c| matches!(c, '-' | '*' | '_' | '=' | '|'))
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
    use crate::tasks::{CancelToken, NoProgress};

    fn test_env() -> (tempfile::TempDir, Env) {
        let dir = tempfile::tempdir().unwrap();
        let oah_home = dir.path().join("oah-home");
        let env = Env::new(dir.path())
            .unwrap()
            .with(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, dir.path())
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
        let (_dir, env) = test_env();
        let session = Session::new(env.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);

        let key = skill_meta_key(SkillScopeDto::User, AgentId::Codex, "tidy");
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
        assert!(paths::oah_home(&env).unwrap().join(META_FILE_NAME).is_file());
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
        let key = skill_meta_key(SkillScopeDto::User, AgentId::Codex, "linter");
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
        assert_eq!(row.usage.count, 1);
        assert!(row.usage.last_used_at.is_some());

        let json = serde_json::to_value(row).unwrap();
        assert_eq!(json["name"], "linter");
        assert_eq!(json["engine"], "codex");
        assert_eq!(json["scope"], "user");
        assert_eq!(json["summary"], "Checks formatting and lint rules.");
        assert_eq!(json["usage"]["count"], 1);
    }
}
