//! Staleness projection for the read-only status path.

use std::borrow::Cow;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::value::RawValue;

use super::{DesignField, LeaseDocumentV1, LeaseExpiryError, LeaseRecordV1, json, lease_expired};
use crate::intent::{Binding, explain_binding};
use crate::paths::{Env, PathsError, PathsErrorKind, ProjectKind, locate_project};

#[derive(Debug)]
pub struct LeaseStatusEntry<'document, 'raw> {
    pub record: &'document LeaseRecordV1<'raw>,
    pub stale: bool,
    raw: &'raw str,
}

/// Project a document from [super::read_lease_document] in its original record order.
///
/// Expiries at or before `now` are stale. Missing and empty documents have no
/// comparisons. A comparison error stops the projection.
pub fn project_lease_status<'document, 'raw>(
    document: &'document LeaseDocumentV1<'raw>,
    now: &[u8],
) -> Result<Vec<LeaseStatusEntry<'document, 'raw>>, LeaseExpiryError> {
    let raw = document.raw.and_then(|raw| std::str::from_utf8(raw).ok());
    document
        .records
        .iter()
        .map(|record| {
            let mut entry = LeaseStatusEntry {
                record,
                stale: false,
                raw: raw.ok_or(LeaseExpiryError::ExpiryTimestamp)?,
            };
            let expiry = entry
                .core_field("expires_at")
                .and_then(json::string)
                .ok_or(LeaseExpiryError::ExpiryTimestamp)?;
            entry.stale = lease_expired(&expiry, now)?;
            Ok(entry)
        })
        .collect()
}

pub fn empty_lease_status_text() -> String {
    status_stdout_line(String::from("no leases"))
}

impl<'raw> LeaseStatusEntry<'_, 'raw> {
    pub fn core_field(&self, name: &str) -> Option<&'raw str> {
        let member = self
            .record
            .core
            .iter()
            .find(|member| member.name == name.as_bytes())?;
        self.raw.get(member.value_span.clone())
    }

    pub fn worktree(&self) -> Cow<'raw, [u8]> {
        self.text_field("worktree")
    }

    /// Read and compare the stored binding in this record's worktree. `None` means the
    /// record contains a path or revision outside the native reader's supported profile.
    #[doc(hidden)]
    pub fn intent_judgment(&self) -> Option<(&'static str, String)> {
        let Some(value) = self.non_null_field("intent") else {
            return explain_binding(None, Path::new("."));
        };
        let value = json::object(value).ok()?;
        let source = value.string("source")?;
        let id = value.string("id")?;
        let digest = value.string("digest")?;
        let worktree = self.worktree();
        let acs = value.get("acs")?;
        let acs = json::array(acs)
            .ok()?
            .map(|span| String::from_utf8(json::string(&acs[span.ok()?])?.into_owned()).ok())
            .collect::<Option<Vec<_>>>()?;
        explain_binding(
            Some(Binding {
                source: std::str::from_utf8(&source).ok()?,
                id: std::str::from_utf8(&id).ok()?,
                digest: std::str::from_utf8(&digest).ok()?,
                revision_decimal: value.get("revision")?,
                acs: &acs,
            }),
            Path::new(std::str::from_utf8(&worktree).ok()?),
        )
    }

    pub fn text(&self, intent_state: &str, design_state: &str) -> String {
        let state = if self.stale { "STALE" } else { "active" };
        let mut line = format!("{state:6}  task=");
        push_text(&mut line, &self.record.task);
        line.push_str(" agent=");
        push_text(&mut line, &self.text_field("agent"));
        line.push_str(" scope=");
        let scope = self.field("scope");
        for (index, span) in json::array(scope)
            .expect("validated scope array")
            .enumerate()
        {
            if index > 0 {
                line.push(',');
            }
            let item = &scope[span.expect("validated scope element")];
            push_text(
                &mut line,
                &json::string(item).expect("validated scope path"),
            );
        }
        line.push_str(" expires=");
        push_text(&mut line, &self.text_field("expires_at"));
        write!(line, "  intent={intent_state}").unwrap();
        if design_state != "unbound" {
            write!(line, "  design={design_state}").unwrap();
        }
        line.push_str("  worktree=");
        push_text(&mut line, &self.worktree());
        status_stdout_line(line)
    }

    pub fn json<'a>(
        &'a self,
        (intent_state, intent_reason): (&'a str, &'a str),
        (design_state, design_reason): (&'a str, &'a str),
    ) -> impl Serialize + 'a {
        let core = |name| raw_value(self.field(name));
        let design = match &self.record.design {
            DesignField::Valid { span } => Some(raw_value(&self.raw[span.clone()])),
            _ => None,
        };
        LeaseStatusJson {
            id: core("id"),
            task: core("task"),
            agent: core("agent"),
            scope: core("scope"),
            note: core("note"),
            worktree: core("worktree"),
            branch: raw_value(self.core_field("branch").unwrap_or("null")),
            head_at_start: raw_value(self.core_field("head_at_start").unwrap_or("null")),
            created_at: core("created_at"),
            expires_at: core("expires_at"),
            gates: raw_value(self.non_null_field("gates").unwrap_or("[]")),
            intent: self.non_null_field("intent").map(raw_value),
            design,
            stale: self.stale,
            intent_state,
            intent_reason,
            design_state,
            design_reason,
        }
    }

    fn field(&self, name: &str) -> &'raw str {
        self.core_field(name)
            .expect("validated required lease field")
    }

    fn non_null_field(&self, name: &str) -> Option<&'raw str> {
        self.core_field(name).filter(|value| *value != "null")
    }

    fn text_field(&self, name: &str) -> Cow<'raw, [u8]> {
        json::string(self.field(name)).expect("validated lease string")
    }
}

#[derive(Serialize)]
struct LeaseStatusJson<'a> {
    id: &'a RawValue,
    task: &'a RawValue,
    agent: &'a RawValue,
    scope: &'a RawValue,
    note: &'a RawValue,
    worktree: &'a RawValue,
    branch: &'a RawValue,
    head_at_start: &'a RawValue,
    created_at: &'a RawValue,
    expires_at: &'a RawValue,
    gates: &'a RawValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    intent: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    design: Option<&'a RawValue>,
    stale: bool,
    intent_state: &'a str,
    intent_reason: &'a str,
    design_state: &'a str,
    design_reason: &'a str,
}

fn raw_value(raw: &str) -> &RawValue {
    serde_json::from_str(raw).expect("validated lease JSON span")
}

fn status_stdout_line(mut text: String) -> String {
    text.push('\n');
    if cfg!(windows) {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

fn push_text(output: &mut String, mut text: &[u8]) {
    while let Err(error) = std::str::from_utf8(text) {
        let (valid, remaining) = text.split_at(error.valid_up_to());
        output.push_str(std::str::from_utf8(valid).unwrap());
        let [0xed, middle @ 0xa0..=0xbf, low @ 0x80..=0xbf, rest @ ..] = remaining else {
            unreachable!("lease text is UTF-8 with escaped surrogates preserved");
        };
        let unit = 0xd000 | (u16::from(middle & 0x3f) << 6) | u16::from(low & 0x3f);
        write!(output, "\\u{unit:04x}").unwrap();
        text = rest;
    }
    output.push_str(std::str::from_utf8(text).unwrap());
}

#[doc(hidden)]
pub fn lease_status_state_dir(env: &Env) -> Result<Option<PathBuf>, PathsError> {
    let project = match locate_project(env, env.cwd()) {
        Err(error) if error.kind() == PathsErrorKind::HomeUnavailable => return Ok(None),
        result => result?,
    };
    let ProjectKind::Git { common_dir } = project.kind else {
        return Ok(None);
    };
    let state = env
        .var("OAH_STATE_DIR")
        .filter(|value| !value.is_empty())
        .map_or_else(|| common_dir.join("oah"), |value| env.cwd().join(value));
    Ok(Some(state))
}
