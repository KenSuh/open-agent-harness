use super::detection::{Detection, Status};
use super::probe::{Probe, Resolution, Resolved};
use super::steps::semver;
use crate::config::AgentId;
use serde::de::{DeserializeOwned, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

const SERVICE_QUERY_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECTIONS: &[&str] = &["auth", "list", "--format", "json", "--log-level", "error"];
const DEFAULT_MODEL: &[&str] = &["api", "GET", "/api/model/default", "--log-level", "error"];

#[derive(Clone, Copy)]
pub(crate) enum OpenCodeQuery {
    Connections,
    Model,
    Details,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OpenCodeDetails {
    pub checked: bool,
    pub saved_connections: Option<usize>,
    pub default_model: Option<String>,
}

pub(crate) fn supports(detection: &Detection) -> bool {
    detection.agent == AgentId::Opencode
        && detection.status == Status::SignInUnknown
        && detection
            .version
            .as_deref()
            .and_then(|version| version.strip_prefix("opencode "))
            .and_then(semver)
            .is_some_and(|version| version[0] == 2 && version >= [2, 4, 1])
}

#[derive(Deserialize)]
struct Integration {
    connections: Vec<Connection>,
}

/// Each upstream connection entry must be a JSON object (e.g. `credential` or `env`). Using a map-only visitor
/// rejects JSON arrays such as `[]` (which a derived empty struct accepts via `visit_seq`) while discarding all
/// keys and values so no provider, account or credential text is retained.
struct Connection;

impl<'de> Deserialize<'de> for Connection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectOnly;
        impl<'de> Visitor<'de> for ObjectOnly {
            type Value = Connection;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Connection)
            }
        }
        deserializer.deserialize_map(ObjectOnly)
    }
}

#[derive(Deserialize)]
struct DefaultModel {
    data: Model,
}

#[derive(Deserialize)]
struct Model {
    #[serde(rename = "providerID")]
    provider: String,
    #[serde(rename = "modelID")]
    model: String,
}

fn valid_identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= 160 && !value.chars().any(char::is_control)
}

fn read_json<T: DeserializeOwned>(
    probe: &dyn Probe,
    program: &Resolved,
    args: &[&str],
) -> Option<T> {
    let run = probe.run(program, args, SERVICE_QUERY_TIMEOUT).ok()?;
    if run.exit != Some(0) {
        return None;
    }
    serde_json::from_str(&run.stdout).ok()
}

/// Provider-level verified connection record for fail-closed router admission.
/// Retains ONLY the provider identifier and whether at least one connection object carries an
/// affirmative non-empty `type` (discarding labels, tokens, and all credential values).
#[derive(Deserialize)]
struct VerifiedIntegration {
    #[serde(default, alias = "providerID", alias = "provider_id")]
    id: Option<String>,
    connections: Vec<VerifiedConnection>,
}

struct VerifiedConnection {
    has_affirmative_type: bool,
}

impl<'de> Deserialize<'de> for VerifiedConnection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ConnectionVisitor;
        impl<'de> Visitor<'de> for ConnectionVisitor {
            type Value = VerifiedConnection;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object representing a saved connection")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut has_affirmative_type = false;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "type" {
                        let val: serde_json::Value = map.next_value()?;
                        if let Some(kind) = val.as_str()
                            && matches!(
                                kind.trim().to_ascii_lowercase().as_str(),
                                "credential" | "env" | "oauth" | "api" | "token"
                            )
                        {
                            has_affirmative_type = true;
                        }
                    } else {
                        let _: IgnoredAny = map.next_value()?;
                    }
                }
                Ok(VerifiedConnection {
                    has_affirmative_type,
                })
            }
        }
        deserializer.deserialize_map(ConnectionVisitor)
    }
}

/// Read verified OpenCode provider IDs from `opencode auth list --format json --log-level error`.
///
/// Returns `None` if the command fails or returns malformed JSON (unknown / fail-closed).
/// Returns `Some(providers)` containing ONLY lowercased provider IDs that have at least one
/// non-empty connection object with an affirmative connection `type` (never counting empty `{}`
/// objects or unidentified providers).
pub(crate) fn read_verified_providers(probe: &dyn Probe) -> Option<BTreeSet<String>> {
    let Resolution::Found(program) = super::resolve_agent_command(probe, "opencode") else {
        return None;
    };
    let integrations = read_json::<Vec<VerifiedIntegration>>(probe, &program, CONNECTIONS)?;
    let mut providers = BTreeSet::new();
    for item in integrations {
        let Some(provider_id) = item.id.as_deref().map(str::trim) else {
            continue;
        };
        if !valid_identifier(provider_id) {
            continue;
        }
        if item.connections.iter().any(|c| c.has_affirmative_type) {
            providers.insert(provider_id.to_ascii_lowercase());
        }
    }
    Some(providers)
}

pub(crate) fn read(probe: &dyn Probe, query: OpenCodeQuery) -> OpenCodeDetails {
    let Resolution::Found(program) = super::resolve_agent_command(probe, "opencode") else {
        return OpenCodeDetails {
            checked: true,
            ..OpenCodeDetails::default()
        };
    };
    let saved_connections = match query {
        OpenCodeQuery::Connections | OpenCodeQuery::Details => {
            read_json::<Vec<Integration>>(probe, &program, CONNECTIONS)
                .map(|integrations| integrations.iter().map(|item| item.connections.len()).sum())
        }
        OpenCodeQuery::Model => None,
    };
    let default_model = match query {
        OpenCodeQuery::Model | OpenCodeQuery::Details => {
            let model = read_json::<DefaultModel>(probe, &program, DEFAULT_MODEL);
            model.and_then(
                |DefaultModel {
                     data: Model { provider, model },
                 }| {
                    (valid_identifier(&provider) && valid_identifier(&model))
                        .then(|| format!("{provider}/{model}"))
                },
            )
        }
        OpenCodeQuery::Connections => None,
    };
    OpenCodeDetails {
        checked: true,
        saved_connections,
        default_model,
    }
}
