//! Staleness projection for the read-only status path.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::value::RawValue;

use super::renew::StoredLease;
use super::status_render::{StatusJson, push_text, status_line};
use super::{
    DesignField, LeaseDocumentV1, LeaseExpiryError, LeaseRecordV1, LeaseStatusSnapshotError,
    LeaseWriteError, json, lease_expired, with_lease_status_entries,
};
use crate::intent::{Binding, explain_binding};
use crate::paths::{Env, PathsError, PathsErrorKind, ProjectKind, locate_project};

#[cfg(test)]
mod tests;

// Count arrays and objects, including the binding object. This conservative native
// limit leaves room for the released reader's recursive copy and its caller frames.
const INTENT_DEPTH_LIMIT: usize = 400;

#[derive(Debug)]
pub struct LeaseStatusEntry<'document, 'raw> {
    pub record: &'document LeaseRecordV1<'raw>,
    pub stale: bool,
    pub(super) raw: &'raw str,
}

pub(crate) struct LeaseIntentBinding<'raw> {
    pub source: String,
    pub id: String,
    pub revision_decimal: &'raw str,
    pub digest: String,
    pub acs: Vec<String>,
}

impl LeaseIntentBinding<'_> {
    pub(super) fn as_binding(&self) -> Binding<'_> {
        Binding {
            source: &self.source,
            id: &self.id,
            revision_decimal: self.revision_decimal,
            digest: &self.digest,
            acs: &self.acs,
        }
    }

    pub(crate) fn judgment(&self, worktree: &Path) -> Option<(&'static str, String)> {
        explain_binding(Some(self.as_binding()), worktree)
    }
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
    status_line(String::from("no leases"), cfg!(windows))
}

impl<'raw> LeaseStatusEntry<'_, 'raw> {
    pub(crate) fn scope(&self) -> Result<Vec<String>, LeaseWriteError> {
        self.stored().strings("scope")
    }

    pub(crate) fn describe(&self) -> Result<String, LeaseWriteError> {
        self.stored().describe()
    }

    fn stored(&self) -> StoredLease<'_, 'raw> {
        StoredLease {
            record: self.record,
            raw: self.raw,
        }
    }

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
        let Some(binding) = self.intent_binding().ok()? else {
            return explain_binding(None, Path::new("."));
        };
        let worktree = self.worktree();
        binding.judgment(Path::new(std::str::from_utf8(&worktree).ok()?))
    }

    pub(crate) fn intent_binding(&self) -> Result<Option<LeaseIntentBinding<'raw>>, ()> {
        let Some(value) = self.non_null_field("intent") else {
            return Ok(None);
        };
        if intent_exceeds_depth_limit(value) {
            return Err(());
        }
        Self::decode_intent(value).map(Some).ok_or(())
    }

    pub(super) fn decode_intent(value: &'raw str) -> Option<LeaseIntentBinding<'raw>> {
        let value = json::object(value).ok()?;
        let string = |name| String::from_utf8(value.string(name)?.into_owned()).ok();
        let acs = value.get("acs")?;
        let acs = json::array(acs)
            .ok()?
            .map(|span| String::from_utf8(json::string(&acs[span.ok()?])?.into_owned()).ok())
            .collect::<Option<Vec<_>>>()?;
        Some(LeaseIntentBinding {
            source: string("source")?,
            id: string("id")?,
            revision_decimal: value.get("revision")?,
            digest: string("digest")?,
            acs,
        })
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
        status_line(line, cfg!(windows))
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

    pub(super) fn text_field(&self, name: &str) -> Cow<'raw, [u8]> {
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

fn intent_exceeds_depth_limit(raw: &str) -> bool {
    let mut depth = 0;
    for token in json::tokens(raw) {
        match token {
            "[" | "{" => {
                depth += 1;
                if depth > INTENT_DEPTH_LIMIT {
                    return true;
                }
            }
            "]" | "}" => depth -= 1,
            _ => {}
        }
    }
    false
}

#[derive(Debug)]
pub struct LeaseStatusOutput {
    pub code: u8,
    stdout: StatusStdout,
    pub stderr: String,
}

#[derive(Debug)]
enum StatusStdout {
    Text(String),
    Json(StatusJson),
}

impl LeaseStatusOutput {
    fn unavailable(message: String) -> Self {
        Self {
            code: 69,
            stdout: StatusStdout::Text(String::new()),
            stderr: status_line(message, cfg!(windows)),
        }
    }

    /// Write the prepared stdout bytes, including platform line endings, then flush the writer.
    ///
    /// # Errors
    /// Returns the I/O error if writing or flushing fails. The writer may have received a prefix.
    pub fn write_stdout(&self, out: &mut impl Write) -> io::Result<()> {
        match &self.stdout {
            StatusStdout::Text(text) => out.write_all(text.as_bytes())?,
            StatusStdout::Json(json) => json.write(out, cfg!(windows))?,
        }
        out.flush()
    }
}

/// Private read-only adapter. Design judgments belong to the caller. None means a
/// timestamp, binding or projected JSON value is outside the native profile.
/// An over-depth Intent binding returns an unavailable response in both modes.
/// The callback sees the checked Git common directory, authoritative lease state
/// directory and captured document used for the entry.
#[doc(hidden)]
pub fn lease_status_call<T: AsRef<[u8]>>(
    env: &Env,
    now: impl FnOnce() -> T,
    as_json: bool,
    mut design: impl FnMut(
        &Path,
        &Path,
        &LeaseDocumentV1<'_>,
        &LeaseStatusEntry<'_, '_>,
    ) -> (String, String),
) -> Option<LeaseStatusOutput> {
    let (common_dir, state) = match lease_status_location(env) {
        Ok(Some(location)) => location,
        Err(error) if error.kind() == PathsErrorKind::GitMissing => {
            return Some(LeaseStatusOutput::unavailable(
                "OAH_GIT_MISSING: git was not found on PATH".into(),
            ));
        }
        Err(error) if error.kind() != PathsErrorKind::GitProbeFailed => {
            return Some(LeaseStatusOutput::unavailable(error.to_string()));
        }
        _ => {
            return Some(LeaseStatusOutput::unavailable(format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                env.cwd().display()
            )));
        }
    };
    let result = with_lease_status_entries(&state, now, |document, entries| {
        if entries.iter().any(|entry| {
            entry
                .non_null_field("intent")
                .is_some_and(intent_exceeds_depth_limit)
        }) {
            return Some(LeaseStatusOutput::unavailable(format!(
                "OAH_STATE_UNSUPPORTED: lease status supports at most {INTENT_DEPTH_LIMIT} container levels in an Intent binding"
            )));
        }
        let intents = entries
            .iter()
            .map(LeaseStatusEntry::intent_judgment)
            .collect::<Option<Vec<_>>>()?;
        let designs: Vec<_> = entries
            .iter()
            .map(|entry| design(&common_dir, &state, document, entry))
            .collect();
        let rows = entries.iter().zip(&intents).zip(&designs);
        let stdout = if as_json {
            let leases = rows
                .map(|((entry, (intent, reason)), (state, why))| {
                    entry.json((intent, reason), (state, why))
                })
                .collect();
            StatusJson::prepare(leases).map(StatusStdout::Json)
        } else {
            let text = if entries.is_empty() {
                empty_lease_status_text()
            } else {
                rows.map(|((entry, (intent, _)), (state, _))| entry.text(intent, state))
                    .collect()
            };
            Some(StatusStdout::Text(text))
        }?;
        Some(LeaseStatusOutput {
            code: 0,
            stdout,
            stderr: String::new(),
        })
    });
    match result {
        Ok(output) => output,
        Err(LeaseStatusSnapshotError::Storage(error)) => {
            let dir = env.non_empty("OAH_STATE_DIR").map(Path::new);
            Some(LeaseStatusOutput::unavailable(error.status_diagnostic(dir)))
        }
        Err(LeaseStatusSnapshotError::Comparison(_)) => None,
    }
}

#[doc(hidden)]
pub fn lease_status_state_dir(env: &Env) -> Result<Option<PathBuf>, PathsError> {
    Ok(lease_status_location(env)?.map(|(_, state)| state))
}

fn lease_status_location(env: &Env) -> Result<Option<(PathBuf, PathBuf)>, PathsError> {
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
    Ok(Some((common_dir, state)))
}
