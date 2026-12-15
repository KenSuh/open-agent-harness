//! Serialized fields are declared in sorted wire-key order. The hash covers
//! that compact JSON, including null links and excluding derived digests.

use super::DesignError;
use super::wire::{
    Fields, decimal, digest, one_line, quoted, record_text, valid_branch, valid_digest,
    valid_event, valid_id, valid_uid, words,
};
use num_bigint::BigUint;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use std::collections::BTreeMap;

const PROJECT: &str = "oah-design-project";
const POINTER: &str = "oah-design";
const REVISION: &str = "oah-design-revision";
const ACCEPTANCE: &str = "oah-design-acceptance";
const BAD_IDENTITY: &str = "uid or event is malformed";
const BAD_BRANCH: &str = "authority is not a refs/heads/<branch> ref";

#[derive(Debug, Serialize)]
pub struct ProjectRecord {
    pub authority: String,
    pub created_at: String,
    pub event: String,
    pub former_titles: Vec<String>,
    pub id: String,
    kind: &'static str,
    pub title: String,
    #[serde(serialize_with = "decimal")]
    pub title_revision: BigUint,
    pub uid: String,
    version: u8,
    #[serde(skip)]
    pub record_bytes: Vec<u8>,
}

impl ProjectRecord {
    pub fn decode(data: &[u8], path: &str, project: &str) -> Result<Self, DesignError> {
        let text = record_text(data, path)?;
        let fields = Fields::record(&text, path, PROJECT)?;
        let id = fields.id("id")?;
        let uid = fields.string("uid", "uid is not 32 hex characters")?;
        let title = fields.text("title")?;
        let title_revision = fields.number("title_revision")?;
        let former: Vec<&RawValue> = fields.required("former_titles")?;
        let authority = fields.string("authority", BAD_BRANCH)?;
        let created_at = fields.when("created_at")?;
        let event = fields.string("event", "event is not an event ID")?;
        if id != project {
            return Err(fields.error(format!(
                "id is '{id}', but the folder is {}",
                quoted(project)
            )));
        }
        if !valid_uid(&uid) {
            return Err(fields.error("uid is not 32 hex characters"));
        }
        if !valid_branch(&authority) {
            return Err(fields.error(BAD_BRANCH));
        }
        if !valid_event(&event) {
            return Err(fields.error("event is not an event ID"));
        }
        let mismatch = || fields.error("former_titles does not match title_revision");
        if title_revision != BigUint::from(former.len() + 1) {
            return Err(mismatch());
        }
        let former_titles = former
            .into_iter()
            .map(|raw| {
                serde_json::from_str::<String>(raw.get())
                    .ok()
                    .filter(|s| one_line(s))
                    .ok_or_else(mismatch)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            id,
            uid,
            title,
            title_revision,
            former_titles,
            authority,
            created_at,
            event,
            kind: PROJECT,
            version: 1,
            record_bytes: data.to_vec(),
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Current {
    pub digest: String,
    pub manifest: String,
    #[serde(serialize_with = "decimal")]
    pub revision: BigUint,
}

#[derive(Debug, Serialize)]
pub struct Accepted {
    pub digest: String,
    pub record: String,
    #[serde(serialize_with = "decimal")]
    pub revision: BigUint,
    #[serde(serialize_with = "decimal")]
    pub sequence: BigUint,
}

#[derive(Debug, Serialize)]
pub struct Pointer {
    pub accepted: Option<Accepted>,
    pub created_at: String,
    pub current: Current,
    #[serde(rename = "id")]
    pub design: String,
    kind: &'static str,
    pub project: String,
    pub uid: String,
    version: u8,
}

impl Pointer {
    pub fn decode(data: &[u8], path: &str) -> Result<Self, DesignError> {
        let text = record_text(data, path)?;
        let fields = Fields::record(&text, path, POINTER)?;
        let current = fields.object("current")?;
        let accepted = match fields.optional("accepted")? {
            Some(a) => Some(Accepted {
                sequence: a.number("sequence")?,
                revision: a.number("revision")?,
                digest: a.digest("digest")?,
                record: a.digest("record")?,
            }),
            None => None,
        };
        let pointer = Self {
            project: fields.id("project")?,
            uid: fields.string("uid", "uid is malformed")?,
            design: fields.id("id")?,
            created_at: fields.when("created_at")?,
            current: Current {
                revision: current.number("revision")?,
                digest: current.digest("digest")?,
                manifest: current.digest("manifest")?,
            },
            accepted,
            kind: POINTER,
            version: 1,
        };
        if !valid_uid(&pointer.uid) {
            return Err(fields.error("uid is malformed"));
        }
        Ok(pointer)
    }
}

#[derive(Debug, Serialize)]
pub struct Parent {
    pub manifest: String,
    #[serde(serialize_with = "decimal")]
    pub revision: BigUint,
}

#[derive(Debug, Serialize)]
pub struct RevisionInfo {
    pub at: String,
    pub design: String,
    pub digest: String,
    pub event: String,
    kind: &'static str,
    pub origin: String,
    pub parent: Option<Parent>,
    pub parts: BTreeMap<String, String>,
    pub project: String,
    pub reason: String,
    #[serde(serialize_with = "decimal")]
    pub revision: BigUint,
    pub title: String,
    pub uid: String,
    version: u8,
    #[serde(skip)]
    pub manifest: String,
}

#[derive(Serialize)]
struct Content<'a> {
    design: &'a str,
    parts: &'a BTreeMap<String, String>,
    project: &'a str,
    title: &'a str,
    uid: &'a str,
}

const MAX_PARTS: usize = 16;

struct RawParts<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for RawParts<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PartEntries;

        impl<'de> Visitor<'de> for PartEntries {
            type Value = RawParts<'de>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a part digest object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut entries: Vec<(String, &RawValue)> = Vec::new();
                while let Some((name, raw)) = map.next_entry::<String, &RawValue>()? {
                    if entries.len() > MAX_PARTS {
                        continue;
                    }
                    if let Some((_, value)) = entries.iter_mut().find(|(key, _)| *key == name) {
                        *value = raw;
                    } else {
                        entries.push((name, raw));
                    }
                }
                Ok(RawParts(entries))
            }
        }
        deserializer.deserialize_map(PartEntries)
    }
}

fn parts(fields: &Fields<'_>) -> Result<BTreeMap<String, String>, DesignError> {
    let RawParts(parts) = fields.required("parts")?;
    if parts.len() > MAX_PARTS || !parts.iter().any(|(name, _)| name == "design") {
        return Err(fields.error("parts must name the design part and at most 16 parts"));
    }
    parts
        .into_iter()
        .map(|(name, raw)| {
            let value = serde_json::from_str::<String>(raw.get()).ok();
            match value {
                Some(value) if valid_id(&name, 32) && valid_digest(&value) => Ok((name, value)),
                _ => Err(fields.error(format!("part {} is malformed", quoted(&name)))),
            }
        })
        .collect()
}

impl RevisionInfo {
    pub fn decode(data: &[u8], path: &str) -> Result<Self, DesignError> {
        let text = record_text(data, path)?;
        let fields = Fields::record(&text, path, REVISION)?;
        let parent = match fields.optional("parent")? {
            Some(p) => Some(Parent {
                revision: p.number("revision")?,
                manifest: p.digest("manifest")?,
            }),
            None => None,
        };
        let parts = parts(&fields)?;
        let origin = fields.string("origin", "origin is malformed")?;
        if !words(&origin, 32) {
            return Err(fields.error("origin is malformed"));
        }
        let mut info = Self {
            project: fields.id("project")?,
            uid: fields.string("uid", BAD_IDENTITY)?,
            design: fields.id("design")?,
            revision: fields.number("revision")?,
            parent,
            digest: fields.digest("digest")?,
            title: fields.text("title")?,
            parts,
            reason: fields.text("reason")?,
            origin,
            event: fields.string("event", BAD_IDENTITY)?,
            at: fields.when("at")?,
            kind: REVISION,
            version: 1,
            manifest: String::new(),
        };
        if !valid_uid(&info.uid) || !valid_event(&info.event) {
            return Err(fields.error(BAD_IDENTITY));
        }
        if info
            .parent
            .as_ref()
            .is_some_and(|p| p.revision >= info.revision)
        {
            return Err(fields.error("parent revision is not lower than the revision"));
        }
        let content = Content {
            design: &info.design,
            parts: &info.parts,
            project: &info.project,
            title: &info.title,
            uid: &info.uid,
        };
        if info.digest != digest(path, &content)? {
            return Err(fields.error("digest does not match its uid, IDs, title and part digests"));
        }
        info.manifest = digest(path, &info)?;
        Ok(info)
    }
}

#[derive(Debug, Serialize)]
pub struct Previous {
    pub record: String,
    #[serde(serialize_with = "decimal")]
    pub sequence: BigUint,
}

#[derive(Debug, Serialize)]
pub struct AcceptanceInfo {
    pub at: String,
    pub design: String,
    pub digest: String,
    pub event: String,
    kind: &'static str,
    pub manifest: String,
    pub previous: Option<Previous>,
    pub project: String,
    pub reason: String,
    #[serde(serialize_with = "decimal")]
    pub revision: BigUint,
    #[serde(serialize_with = "decimal")]
    pub sequence: BigUint,
    pub uid: String,
    version: u8,
    #[serde(skip)]
    pub record: String,
}

impl AcceptanceInfo {
    pub fn decode(data: &[u8], path: &str) -> Result<Self, DesignError> {
        let text = record_text(data, path)?;
        let fields = Fields::record(&text, path, ACCEPTANCE)?;
        let previous = match fields.optional("previous")? {
            Some(p) => Some(Previous {
                sequence: p.number("sequence")?,
                record: p.digest("record")?,
            }),
            None => None,
        };
        let mut item = Self {
            project: fields.id("project")?,
            uid: fields.string("uid", BAD_IDENTITY)?,
            design: fields.id("design")?,
            sequence: fields.number("sequence")?,
            previous,
            revision: fields.number("revision")?,
            digest: fields.digest("digest")?,
            manifest: fields.digest("manifest")?,
            reason: fields.text("reason")?,
            event: fields.string("event", BAD_IDENTITY)?,
            at: fields.when("at")?,
            kind: ACCEPTANCE,
            version: 1,
            record: String::new(),
        };
        if !valid_uid(&item.uid) || !valid_event(&item.event) {
            return Err(fields.error(BAD_IDENTITY));
        }
        if item
            .previous
            .as_ref()
            .is_some_and(|p| p.sequence >= item.sequence)
        {
            return Err(fields.error("previous sequence is not lower than the sequence"));
        }
        item.record = digest(path, &item)?;
        Ok(item)
    }
}
