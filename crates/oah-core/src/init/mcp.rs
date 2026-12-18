use std::{
    fmt, fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue, json};
use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::{
    fsx,
    paths::{self, Env},
};

const SERVER_NAME: &str = "oah";
const COMMAND: &str = "oah";
const ARGS: [&str; 2] = ["mcp", "serve"];

/// Supported agent MCP configuration targets for `oah mcp serve` auto-registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum McpTarget {
    ClaudeCode,
    Codex,
    Antigravity,
    Cursor,
}

impl McpTarget {
    pub const ALL: [Self; 4] = [Self::ClaudeCode, Self::Codex, Self::Antigravity, Self::Cursor];

    pub const fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Cursor => "Cursor",
        }
    }

    pub fn config_path(self, home: &Path) -> PathBuf {
        match self {
            Self::ClaudeCode => home.join(".claude.json"),
            Self::Codex => home.join(".codex/config.toml"),
            Self::Antigravity => home.join(".gemini/config/mcp_config.json"),
            Self::Cursor => home.join(".cursor/mcp.json"),
        }
    }

    pub fn is_installed(self, home: &Path) -> bool {
        match self {
            Self::ClaudeCode => home.join(".claude.json").exists() || home.join(".claude").is_dir(),
            Self::Codex => home.join(".codex/config.toml").exists() || home.join(".codex").is_dir(),
            Self::Antigravity => {
                home.join(".gemini/config/mcp_config.json").exists()
                    || home.join(".gemini/config").is_dir()
                    || home.join(".gemini").is_dir()
            }
            Self::Cursor => home.join(".cursor/mcp.json").exists() || home.join(".cursor").is_dir(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpRegisterAction {
    Created,
    Updated,
    AlreadyConfigured,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRegisterEntry {
    pub target: McpTarget,
    pub path: PathBuf,
    pub action: McpRegisterAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpRegisterError {
    pub target: McpTarget,
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for McpRegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({}): {}",
            self.target.label(),
            self.path.display(),
            self.message
        )
    }
}

impl std::error::Error for McpRegisterError {}

/// Detect installed agent targets under the user's home directory.
pub fn detect_installed_targets(env: &Env) -> Vec<McpTarget> {
    let Ok(home) = paths::user_home(env) else {
        return Vec::new();
    };
    McpTarget::ALL
        .into_iter()
        .filter(|target| target.is_installed(&home))
        .collect()
}

/// Register `oah mcp serve` for all detected installed agents.
pub fn register_detected(env: &Env) -> Result<Vec<McpRegisterEntry>, McpRegisterError> {
    let Ok(home) = paths::user_home(env) else {
        return Ok(Vec::new());
    };
    let targets: Vec<McpTarget> = McpTarget::ALL
        .into_iter()
        .filter(|target| target.is_installed(&home))
        .collect();
    let mut entries = Vec::with_capacity(targets.len());
    for target in targets {
        entries.push(register_target(target, &home)?);
    }
    Ok(entries)
}

/// Register `oah mcp serve` for a specific target under `home`.
pub fn register_target(
    target: McpTarget,
    home: &Path,
) -> Result<McpRegisterEntry, McpRegisterError> {
    let path = target.config_path(home);
    let existing = match fsx::read_regular_optional(&path) {
        Ok(found) => found,
        Err(err) => {
            return Err(McpRegisterError {
                target,
                path,
                message: format!("failed to read config: {err}"),
            });
        }
    };

    let original_text = match existing {
        Some((bytes, _)) => {
            let text = String::from_utf8(bytes).map_err(|err| McpRegisterError {
                target,
                path: path.clone(),
                message: format!("config is not valid UTF-8: {err}"),
            })?;
            Some(text)
        }
        None => None,
    };

    let updated = match target {
        McpTarget::Codex => merge_toml(original_text.as_deref()),
        McpTarget::ClaudeCode | McpTarget::Antigravity | McpTarget::Cursor => {
            merge_json(target, original_text.as_deref())
        }
    }
    .map_err(|message| McpRegisterError {
        target,
        path: path.clone(),
        message,
    })?;

    let Some(new_bytes) = updated else {
        return Ok(McpRegisterEntry {
            target,
            path,
            action: McpRegisterAction::AlreadyConfigured,
        });
    };

    if let Some(parent) = path.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        return Err(McpRegisterError {
            target,
            path,
            message: format!("failed to create parent directory: {err}"),
        });
    }

    let action = if original_text.is_some() {
        McpRegisterAction::Updated
    } else {
        McpRegisterAction::Created
    };

    if let Err(err) = fsx::write_atomic(&path, &new_bytes) {
        return Err(McpRegisterError {
            target,
            path,
            message: format!("failed to write config atomically: {err}"),
        });
    }

    Ok(McpRegisterEntry {
        target,
        path,
        action,
    })
}

fn merge_json(target: McpTarget, existing: Option<&str>) -> Result<Option<Vec<u8>>, String> {
    let mut root: Map<String, JsonValue> = match existing {
        Some(text) if !text.trim().is_empty() => serde_json::from_str::<JsonValue>(text)
            .map_err(|err| format!("malformed JSON: {err}"))?
            .as_object()
            .cloned()
            .ok_or_else(|| String::from("top-level JSON value must be an object"))?,
        _ => Map::new(),
    };

    let servers_val = root
        .entry(String::from("mcpServers"))
        .or_insert_with(|| JsonValue::Object(Map::new()));
    let servers = servers_val
        .as_object_mut()
        .ok_or_else(|| String::from("mcpServers must be a JSON object"))?;

    if let Some(current) = servers.get(SERVER_NAME)
        && is_oah_json_entry(current)
    {
        return Ok(None);
    }

    let entry = match target {
        McpTarget::ClaudeCode => json!({
            "type": "stdio",
            "command": COMMAND,
            "args": ARGS,
            "env": {},
        }),
        McpTarget::Antigravity | McpTarget::Cursor => json!({
            "command": COMMAND,
            "args": ARGS,
        }),
        McpTarget::Codex => unreachable!("Codex uses TOML"),
    };

    servers.insert(String::from(SERVER_NAME), entry);
    let mut out = serde_json::to_vec_pretty(&JsonValue::Object(root))
        .map_err(|err| format!("failed to serialize JSON: {err}"))?;
    out.push(b'\n');
    Ok(Some(out))
}

fn is_oah_json_entry(val: &JsonValue) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    let cmd_ok = obj.get("command").and_then(JsonValue::as_str) == Some(COMMAND);
    let args_ok = obj
        .get("args")
        .and_then(JsonValue::as_array)
        .is_some_and(|arr| {
            arr.len() == 2
                && arr[0].as_str() == Some(ARGS[0])
                && arr[1].as_str() == Some(ARGS[1])
        });
    cmd_ok && args_ok
}

fn merge_toml(existing: Option<&str>) -> Result<Option<Vec<u8>>, String> {
    let mut doc: DocumentMut = match existing {
        Some(text) if !text.trim().is_empty() => text
            .parse::<DocumentMut>()
            .map_err(|err| format!("malformed TOML: {err}"))?,
        _ => DocumentMut::new(),
    };

    let root = doc.as_table_mut();
    let servers_item = root
        .entry("mcp_servers")
        .or_insert_with(|| Item::Table(Table::new()));
    let servers = servers_item
        .as_table_like_mut()
        .ok_or_else(|| String::from("mcp_servers must be a TOML table"))?;

    if let Some(current) = servers.get(SERVER_NAME)
        && is_oah_toml_entry(current)
    {
        return Ok(None);
    }

    let mut entry = Table::new();
    entry.insert("command", value(COMMAND));
    let mut args = Array::new();
    args.push(ARGS[0]);
    args.push(ARGS[1]);
    entry.insert("args", value(args));

    servers.insert(SERVER_NAME, Item::Table(entry));
    let mut out = doc.to_string().into_bytes();
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    Ok(Some(out))
}

fn is_oah_toml_entry(item: &Item) -> bool {
    let Some(table) = item.as_table_like() else {
        return false;
    };
    let cmd_ok = table.get("command").and_then(Item::as_str) == Some(COMMAND);
    let args_ok = table
        .get("args")
        .and_then(Item::as_array)
        .is_some_and(|arr| {
            arr.len() == 2
                && arr.get(0).and_then(|v| v.as_str()) == Some(ARGS[0])
                && arr.get(1).and_then(|v| v.as_str()) == Some(ARGS[1])
        });
    cmd_ok && args_ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn creates_and_merges_json_configs_preserving_existing_servers() {
        let dir = tempdir().unwrap();
        let home = dir.path();

        fs::write(
            home.join(".claude.json"),
            r#"{"theme":"dark","mcpServers":{"aside":{"type":"stdio","command":"aside","args":["mcp"]}}}"#,
        )
        .unwrap();
        fs::create_dir_all(home.join(".cursor")).unwrap();

        let claude = register_target(McpTarget::ClaudeCode, home).unwrap();
        assert_eq!(claude.action, McpRegisterAction::Updated);

        let cursor = register_target(McpTarget::Cursor, home).unwrap();
        assert_eq!(cursor.action, McpRegisterAction::Created);

        let claude_json: JsonValue =
            serde_json::from_str(&fs::read_to_string(home.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(claude_json["theme"], "dark");
        assert_eq!(claude_json["mcpServers"]["aside"]["command"], "aside");
        assert_eq!(claude_json["mcpServers"]["oah"]["command"], "oah");
        assert_eq!(
            claude_json["mcpServers"]["oah"]["args"],
            json!(["mcp", "serve"])
        );

        // Idempotent re-run
        let claude_again = register_target(McpTarget::ClaudeCode, home).unwrap();
        assert_eq!(claude_again.action, McpRegisterAction::AlreadyConfigured);
    }

    #[test]
    fn merges_codex_toml_preserving_comments_and_other_servers() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::write(
            home.join(".codex/config.toml"),
            "# user comment\nmodel = \"gpt-5.4\"\n\n[mcp_servers.aside]\ncommand = \"aside\"\nargs = [\"mcp\"]\n",
        )
        .unwrap();

        let res = register_target(McpTarget::Codex, home).unwrap();
        assert_eq!(res.action, McpRegisterAction::Updated);

        let text = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert!(text.contains("# user comment"));
        assert!(text.contains("[mcp_servers.aside]"));
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(doc["mcp_servers"]["oah"]["command"].as_str(), Some("oah"));

        let res_again = register_target(McpTarget::Codex, home).unwrap();
        assert_eq!(res_again.action, McpRegisterAction::AlreadyConfigured);
    }

    #[test]
    fn malformed_configs_fail_closed_without_overwriting() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let bad_json = "{ not valid json";
        fs::write(home.join(".claude.json"), bad_json).unwrap();

        let err = register_target(McpTarget::ClaudeCode, home).unwrap_err();
        assert!(err.message.contains("malformed JSON"));
        assert_eq!(fs::read_to_string(home.join(".claude.json")).unwrap(), bad_json);

        fs::create_dir_all(home.join(".codex")).unwrap();
        let bad_toml = "mcp_servers = \"not-a-table\"\n";
        fs::write(home.join(".codex/config.toml"), bad_toml).unwrap();
        let err_toml = register_target(McpTarget::Codex, home).unwrap_err();
        assert!(err_toml.message.contains("mcp_servers must be a TOML table"));
        assert_eq!(
            fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
            bad_toml
        );
    }
}
