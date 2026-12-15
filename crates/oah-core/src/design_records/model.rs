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

mod build;
pub use build::{BuiltAcceptance, BuiltRevision, DesignChange, SaveRevision};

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
    pub(crate) fn registered(
        id: &str,
        uid: &str,
        title: &str,
        authority: &str,
        at: &str,
        event: &str,
    ) -> Self {
        Self {
            authority: authority.into(),
            created_at: at.into(),
            event: event.into(),
            former_titles: Vec::new(),
            id: id.into(),
            kind: PROJECT,
            title: title.into(),
            title_revision: 1u8.into(),
            uid: uid.into(),
            version: 1,
            record_bytes: Vec::new(),
        }
    }

    pub fn decode(data: &[u8], path: &str, project: &str) -> Result<Self, DesignError> {
        let text = record_text(data, path)?;
        let fields = Fields::record(&text, path, PROJECT)?;
        let id = fields.id("id")?;
        let uid = fields.string("uid")?;
        let title = fields.text("title")?;
        let title_revision = fields.number("title_revision")?;
        let former: Vec<&RawValue> = fields.required("former_titles")?;
        let authority = fields.string("authority")?;
        let created_at = fields.when("created_at")?;
        let event = fields.string("event")?;
        if id != project {
            return Err(fields.error(format!(
                "id is '{id}', but the folder is {}",
                quoted(project)
            )));
        }
        let uid = uid
            .filter(|s| valid_uid(s))
            .ok_or_else(|| fields.error("uid is not 32 hex characters"))?;
        let authority = authority
            .filter(|s| valid_branch(s))
            .ok_or_else(|| fields.error(BAD_BRANCH))?;
        let event = event
            .filter(|s| valid_event(s))
            .ok_or_else(|| fields.error("event is not an event ID"))?;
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Current {
    pub digest: String,
    pub manifest: String,
    #[serde(serialize_with = "decimal")]
    pub revision: BigUint,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Accepted {
    pub digest: String,
    pub record: String,
    #[serde(serialize_with = "decimal")]
    pub revision: BigUint,
    #[serde(serialize_with = "decimal")]
    pub sequence: BigUint,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
        let project = fields.id("project")?;
        let uid = fields.string("uid")?;
        let design = fields.id("id")?;
        let created_at = fields.when("created_at")?;
        let current = Current {
            revision: current.number("revision")?,
            digest: current.digest("digest")?,
            manifest: current.digest("manifest")?,
        };
        let uid = uid
            .filter(|s| valid_uid(s))
            .ok_or_else(|| fields.error("uid is malformed"))?;
        Ok(Self {
            project,
            uid,
            design,
            created_at,
            current,
            accepted,
            kind: POINTER,
            version: 1,
        })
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
        let origin = fields
            .string("origin")?
            .filter(|s| words(s, 32))
            .ok_or_else(|| fields.error("origin is malformed"))?;
        let project = fields.id("project")?;
        let uid = fields.string("uid")?;
        let design = fields.id("design")?;
        let revision = fields.number("revision")?;
        let revision_digest = fields.digest("digest")?;
        let title = fields.text("title")?;
        let reason = fields.text("reason")?;
        let event = fields.string("event")?;
        let at = fields.when("at")?;
        let (uid, event) = uid
            .filter(|s| valid_uid(s))
            .zip(event.filter(|s| valid_event(s)))
            .ok_or_else(|| fields.error(BAD_IDENTITY))?;
        let mut info = Self {
            project,
            uid,
            design,
            revision,
            parent,
            digest: revision_digest,
            title,
            parts,
            reason,
            origin,
            event,
            at,
            kind: REVISION,
            version: 1,
            manifest: String::new(),
        };
        if info
            .parent
            .as_ref()
            .is_some_and(|p| p.revision >= info.revision)
        {
            return Err(fields.error("parent revision is not lower than the revision"));
        }
        if info.digest != info.content_digest(path)? {
            return Err(fields.error("digest does not match its uid, IDs, title and part digests"));
        }
        info.manifest = digest(path, &info)?;
        Ok(info)
    }

    fn content_digest(&self, path: &str) -> Result<String, DesignError> {
        digest(
            path,
            &Content {
                design: &self.design,
                parts: &self.parts,
                project: &self.project,
                title: &self.title,
                uid: &self.uid,
            },
        )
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
        let project = fields.id("project")?;
        let uid = fields.string("uid")?;
        let design = fields.id("design")?;
        let sequence = fields.number("sequence")?;
        let revision = fields.number("revision")?;
        let revision_digest = fields.digest("digest")?;
        let manifest = fields.digest("manifest")?;
        let reason = fields.text("reason")?;
        let event = fields.string("event")?;
        let at = fields.when("at")?;
        let (uid, event) = uid
            .filter(|s| valid_uid(s))
            .zip(event.filter(|s| valid_event(s)))
            .ok_or_else(|| fields.error(BAD_IDENTITY))?;
        let mut item = Self {
            project,
            uid,
            design,
            sequence,
            previous,
            revision,
            digest: revision_digest,
            manifest,
            reason,
            event,
            at,
            kind: ACCEPTANCE,
            version: 1,
            record: String::new(),
        };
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
