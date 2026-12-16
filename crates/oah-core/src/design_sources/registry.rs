use std::borrow::Cow;
use std::collections::BTreeMap;

use chrono::{SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{
    Map, Value, json,
    value::{RawValue, to_raw_value},
};

use super::{ReadError, RegistrationInput, SourceReader, SourceSpec, state, version_one};
use crate::intent::{python_repr, python_space};
use crate::lease_document::{StateLock, ordered_wtf8_members, write_python_json_float};
use crate::paths::Env;

const FILE: &str = "registry.json";
const KIND: &str = "oah-sources-registry";
pub(super) const DISMISSALS: &str = "dismissals.json";
pub(super) const DISMISSALS_LIMIT: usize = 1 << 20;
const MAX_DISMISSALS: usize = 10_000;

#[derive(Serialize)]
pub struct Registration {
    pub outcome: &'static str,
    pub source: SourceSpec,
}

pub(super) fn entries(value: &Value) -> Result<&Map<String, Value>, ReadError> {
    value["sources"]
        .as_object()
        .filter(|_| version_one(&value["version"]) && value["kind"] == KIND)
        .ok_or_else(invalid_registry)
}

fn invalid_registry() -> ReadError {
    ReadError::environment(
        "OAH_SOURCES_STATE_CORRUPT: sources/registry.json is not a version-1 sources registry; oah never resets it. Move it aside to register sources again",
    )
}

fn unreadable(id: &str, register: bool) -> ReadError {
    let repr = python_repr(id);
    let fix = if register {
        "; move the registry aside or remove that entry by hand"
    } else {
        ""
    };
    ReadError::environment(format!(
        "OAH_SOURCES_STATE_CORRUPT: the registry entry {repr} cannot be read{fix}"
    ))
}

struct Entry {
    id: String,
    spec: Option<SourceSpec>,
    raw: Box<RawValue>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Stored<'a> {
    Entry(Value),
    Unreadable(&'a RawValue),
}

pub fn register(env: &Env, input: RegistrationInput<'_>) -> Result<Registration, ReadError> {
    let spec = SourceSpec::build(input)?;
    SourceReader::open(env)?.register(spec)
}

impl SourceReader {
    fn register(&self, mut spec: SourceSpec) -> Result<Registration, ReadError> {
        let lock = self.state.lock()?;
        let mut registry = self.editable_registry()?;
        if let Some(index) = registry.iter().position(|entry| entry.id == spec.id) {
            let mut current = registry[index]
                .spec
                .take()
                .ok_or_else(|| unreadable(&spec.id, true))?;
            if current.spec_digest != spec.spec_digest {
                return Err(ReadError::refuse(format!(
                    "OAH_SOURCES_EXISTS: {} already tracks {} with other settings; run oah sources remove {} first, or choose another --id",
                    spec.id,
                    current.locator(),
                    spec.id
                )));
            }
            spec.designs.extend(current.designs.iter().cloned());
            spec.designs.sort();
            spec.designs.dedup();
            if spec.designs == current.designs {
                return Ok(Registration {
                    outcome: "present",
                    source: current,
                });
            }
            current.designs = spec.designs;
            registry.remove(index);
            self.save_registry(&lock, &registry, Some(&current))?;
            return Ok(Registration {
                outcome: "updated",
                source: current,
            });
        }
        if let Some(entry) = registry.iter_mut().find(|entry| {
            entry
                .spec
                .as_ref()
                .is_some_and(|current| current.spec_digest == spec.spec_digest)
        }) {
            return Ok(Registration {
                outcome: "present",
                source: entry.spec.take().expect("matching registration"),
            });
        }
        if registry.len() >= 200 {
            return Err(ReadError::refuse(
                "OAH_SOURCES_LIMIT: at most 200 sources can be registered; remove one you no longer follow",
            ));
        }
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).map_err(|error| {
            ReadError::environment(format!(
                "OAH_SOURCES_IO: {error}. Check permissions and free disk space, then retry."
            ))
        })?;
        spec.registration = token.iter().map(|byte| format!("{byte:02x}")).collect();
        spec.registered_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false);
        self.save_registry(&lock, &registry, Some(&spec))?;
        Ok(Registration {
            outcome: "registered",
            source: spec,
        })
    }

    pub fn remove(&self, id: &str) -> Result<bool, ReadError> {
        let lock = self.state.lock()?;
        let mut registry = self.editable_registry()?;
        let Some(index) = registry.iter().position(|entry| entry.id == id) else {
            return Ok(false);
        };
        if registry[index].spec.is_none() {
            return Err(unreadable(id, false));
        }
        self.state.retire_head(id)?;
        registry.remove(index);
        self.save_registry(&lock, &registry, None)?;
        Ok(true)
    }

    pub fn dismiss(&self, key: &str, reason: &str) -> Result<(), ReadError> {
        let reason = reason
            .split(python_space)
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if reason.is_empty() || reason.chars().count() > 200 {
            return Err(ReadError::refuse(
                "OAH_SOURCES_USAGE: give --reason as one line of up to 200 characters",
            ));
        }
        let lock = self.state.lock()?;
        let bytes = self.state.read(DISMISSALS, DISMISSALS_LIMIT)?;
        let mut dismissed = dismissal_entries(bytes.as_deref())?;
        if dismissed.len() >= MAX_DISMISSALS && !dismissed.contains_key(key) {
            return Err(ReadError::refuse(format!(
                "OAH_SOURCES_LIMIT: at most {MAX_DISMISSALS} dismissals are kept"
            )));
        }
        let at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false);
        let note =
            to_raw_value(&json!({"at": at, "reason": reason})).expect("serializable dismissal");
        dismissed.insert(key.into(), &note);
        #[derive(Serialize)]
        struct Document<'a> {
            dismissed: BTreeMap<String, DismissalValue<'a>>,
            version: u8,
        }
        let dismissed = dismissed
            .into_iter()
            .map(|(key, raw)| (key, DismissalValue::read(raw)))
            .collect();
        let mut bytes = serde_json::to_vec_pretty(&Document {
            dismissed,
            version: 1,
        })
        .expect("serializable dismissals");
        bytes.push(b'\n');
        Ok(self.state.write(&lock, DISMISSALS, &bytes)?)
    }

    fn editable_registry(&self) -> Result<Vec<Entry>, ReadError> {
        let Some(bytes) = self.state.read(FILE, 1 << 20)? else {
            return Ok(Vec::new());
        };
        let value = state::decode(&bytes, FILE)?;
        if value.is_null() {
            return Ok(Vec::new());
        }
        let parsed = entries(&value)?;
        let text = std::str::from_utf8(&bytes).expect("source decoder validates UTF-8");
        let sources = ordered_wtf8_members(text)
            .and_then(|members| {
                members
                    .into_iter()
                    .find(|(key, _)| key.as_ref() == b"sources")
            })
            .and_then(|(_, raw)| ordered_wtf8_members(raw))
            .ok_or_else(invalid_registry)?;
        sources
            .into_iter()
            .map(|(id, raw)| {
                let id = String::from_utf8(id.into_owned()).map_err(|_| invalid_registry())?;
                let spec = parsed
                    .get(&id)
                    .and_then(|value| SourceSpec::parse(&id, value));
                let raw = RawValue::from_string(raw.into()).map_err(|_| invalid_registry())?;
                Ok(Entry { id, spec, raw })
            })
            .collect()
    }

    fn save_registry(
        &self,
        lock: &StateLock,
        registry: &[Entry],
        update: Option<&SourceSpec>,
    ) -> Result<(), ReadError> {
        fn stored(spec: &SourceSpec) -> Stored<'_> {
            Stored::Entry(serde_json::to_value(spec).expect("serializable source spec"))
        }
        let mut sources: BTreeMap<_, _> = registry
            .iter()
            .map(|entry| {
                (
                    entry.id.as_str(),
                    entry
                        .spec
                        .as_ref()
                        .map_or(Stored::Unreadable(&entry.raw), stored),
                )
            })
            .collect();
        if let Some(spec) = update {
            sources.insert(&spec.id, stored(spec));
        }
        #[derive(Serialize)]
        struct Document<'a> {
            kind: &'static str,
            sources: BTreeMap<&'a str, Stored<'a>>,
            version: u8,
        }
        let mut bytes = serde_json::to_vec_pretty(&Document {
            kind: KIND,
            sources,
            version: 1,
        })
        .expect("serializable sources registry");
        bytes.push(b'\n');
        Ok(self.state.write(lock, FILE, &bytes)?)
    }
}

pub(super) fn dismissal_entries(
    bytes: Option<&[u8]>,
) -> Result<BTreeMap<String, &RawValue>, state::StateError> {
    let Some(bytes) = bytes else {
        return Ok(BTreeMap::new());
    };
    let value = state::decode(bytes, DISMISSALS)?;
    if value.is_null() {
        return Ok(BTreeMap::new());
    }
    let members: BTreeMap<String, &RawValue> = serde_json::from_slice(bytes).unwrap_or_default();
    let version_one = members
        .get("version")
        .is_some_and(|raw| raw.get() == "true" || raw.get().parse::<f64>() == Ok(1.0));
    if version_one
        && let Some(raw) = members.get("dismissed")
        && value["dismissed"].is_object()
    {
        return Ok(serde_json::from_str(raw.get()).expect("validated dismissal object"));
    }
    Err(state::StateError::bad(
        DISMISSALS,
        "is not a version-1 dismissal list",
    ))
}

#[derive(Serialize)]
#[serde(untagged)]
enum DismissalValue<'a> {
    Object(BTreeMap<String, Self>),
    Array(Vec<Self>),
    Text(String),
    Literal(Cow<'a, RawValue>),
}

impl<'a> DismissalValue<'a> {
    fn read(raw: &'a RawValue) -> Self {
        let text = raw.get();
        match text.as_bytes()[0] {
            b'{' => {
                let entries: BTreeMap<String, &RawValue> = serde_json::from_str(text).unwrap();
                Self::Object(
                    entries
                        .into_iter()
                        .map(|(key, raw)| (key, Self::read(raw)))
                        .collect(),
                )
            }
            b'[' => {
                let entries: Vec<&RawValue> = serde_json::from_str(text).unwrap();
                Self::Array(entries.into_iter().map(Self::read).collect())
            }
            b'"' => Self::Text(serde_json::from_str(text).unwrap()),
            b'-' if text == "-0" => Self::Literal(Cow::Owned(to_raw_value(&0).unwrap())),
            b'-' | b'0'..=b'9' if text.contains(['.', 'e', 'E']) => {
                let mut bytes = Vec::new();
                write_python_json_float(&mut bytes, text.parse().unwrap()).unwrap();
                let normalized = RawValue::from_string(String::from_utf8(bytes).unwrap()).unwrap();
                Self::Literal(Cow::Owned(normalized))
            }
            _ => Self::Literal(Cow::Borrowed(raw)),
        }
    }
}
