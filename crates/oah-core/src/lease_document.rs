//! Bounded, byte-preserving reads and guarded mutations for version-1 lease documents.

mod design_status;
#[cfg(windows)]
pub use design_status::WindowsDesignBlobRoot;
#[cfg(any(target_os = "macos", windows))]
pub use design_status::read_task_design_blob;
pub use design_status::{
    DesignCarryRequest, DesignContext, DesignDiagnostic, DesignOutputReport, DesignProjectAction,
    DesignProjectEdit, DesignProjectOperation, DesignProjectPlan, DesignProjectPlanError,
    DesignProjectRequest, DesignRevisionCommand, DesignRevisionRequest, FinishDesignCheck,
    FinishDesignReport, OrdinaryDesignOutput, PacketDesignUpdate, VerifiedDesignOutput,
    carry_design, check_finish_design, choose_packet_design, lease_design_outputs,
    plan_design_project, publish_packet_link, read_design_context, read_design_revision,
    read_design_status, read_skill_design_coverage, read_task_design, read_task_design_run,
    reconcile_design, recover_design, rewrite_packet_design, write_design_project,
    write_design_revision,
};
pub(crate) use design_status::{
    SkillDesignSnapshot, gate_design_keys, gate_design_record, intent_design_line,
    read_skill_design_snapshot,
};
mod finish;
mod finish_changes;
mod finish_intent;
mod journal;
mod json;
pub(crate) use design_status::dispatch_design;
pub(crate) use design_status::selection_design;
pub(crate) use json::core_decode_reason;
pub(crate) use json::source_decode_reason;
pub(crate) use json::{
    ordered_wtf8_members, sort_object_keys, string as source_string, tokens as json_tokens,
};
mod log;
mod mutation;
mod release;
mod renew;
mod snapshot;
mod start;
mod status_projection;
pub(crate) mod status_render;
pub(crate) use status_render::write_float as write_python_json_float;
mod timestamp;
pub(crate) use timestamp::{aware_timestamp, iso_aware_timestamp, isoformat_range_error, utc_date};
mod transaction;
pub(crate) use renew::paths::{
    posix as path_to_posix, relative_to as relative_path, resolve as resolve_with_missing,
    scope as normalize_lease_scope,
};
pub(crate) use timestamp::benchmark_time;
pub(crate) use transaction::{
    Error as StateLockError, StateLock, append_skill_telemetry, check_pending,
    open_single_state_file,
};
mod validation;

pub use finish::{
    CheckedLeaseFinish, FinishCommand, FinishCommandError, FinishCommandResult, FinishWikiReport,
    FinishedLease, LeaseFinish, finish_lease, run_finish,
};
pub use finish_changes::{lease_changed_files, lease_path_existed_at_start};
pub use finish_intent::{FinishIntentReport, check_finish_intent};
pub use journal::{JOURNAL_LIMIT, LeaseJournalError, LeaseJournalV1, read_lease_journal};
pub use log::{LeaseLogError, append_lease_note};
pub use mutation::LeaseWriteError;
pub use release::release_lease;
#[cfg(any(target_os = "macos", windows))]
pub(crate) use release::release_owned_lease;
pub use renew::{LeaseRenewal, RenewedLease, renew_lease};
#[cfg(any(target_os = "macos", windows))]
pub(crate) use snapshot::with_desktop_lease_entries;
#[doc(hidden)]
pub use snapshot::with_lease_status_entries;
pub use snapshot::{
    LeaseSnapshot, LeaseSnapshotError, LeaseStatusSnapshot, LeaseStatusSnapshotEntry,
    LeaseStatusSnapshotError, read_lease_snapshot, read_lease_status_snapshot,
};
pub use start::{LeaseStart, StartedLease, start_lease};
pub use status_projection::{LeaseStatusEntry, empty_lease_status_text, project_lease_status};
#[doc(hidden)]
pub use status_projection::{LeaseStatusOutput, lease_status_call, lease_status_state_dir};
pub use timestamp::{LeaseExpiryError, lease_expired};

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::ops::Range;

use crate::Coded;
use crate::fsx::Fingerprint;
use json::{Member, ValueSpan};

pub const DOCUMENT_LIMIT: usize = 8 * 1024 * 1024;
const DESIGN_SPAN_LIMIT: usize = 64 * 1024;
const DESIGN_DEPTH_LIMIT: usize = 32;
const DESIGN_DIGITS_LIMIT: usize = 20;

#[derive(Debug)]
pub struct LeaseDocumentV1<'a> {
    pub raw: Option<&'a [u8]>,
    pub sha256: Option<String>,
    pub records: Vec<LeaseRecordV1<'a>>,
}

#[derive(Debug)]
pub struct LeaseRecordV1<'a> {
    /// Decoded string bytes with unpaired escaped surrogates preserved in WTF-8.
    pub task: Cow<'a, [u8]>,
    /// Half-open byte range in the document's original bytes.
    pub span: Range<usize>,
    /// The validated members other than `design`, in source order, including extensions.
    pub core: Vec<CoreMember<'a>>,
    pub design: DesignField<'a>,
}

#[derive(Debug)]
pub struct CoreMember<'a> {
    /// Decoded using the same byte representation as `LeaseRecordV1::task`.
    pub name: Cow<'a, [u8]>,
    pub key_start: usize,
    pub value_span: Range<usize>,
}

#[derive(Debug)]
pub enum DesignField<'a> {
    Absent,
    Valid { span: Range<usize> },
    Invalid(InvalidDesignField<'a>),
}

#[derive(Debug)]
pub struct InvalidDesignField<'a> {
    pub code: Cow<'a, [u8]>,
    /// Byte ranges in the current document, including every occurrence of a duplicate value.
    pub spans: Vec<Range<usize>>,
    /// The exact stored envelope, including a malformed envelope when present.
    pub envelope: Option<Range<usize>>,
    /// A recognized envelope names its earlier document. Otherwise use this document's SHA-256.
    pub preserved_document_sha256: Option<Cow<'a, [u8]>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseDocumentError {
    TooLarge { bytes: usize },
    InvalidUtf8,
    Envelope,
    CoreJson,
    Version,
    Record { index: usize },
    DuplicateTask,
}

impl Coded for LeaseDocumentError {
    fn code(&self) -> &'static str {
        "OAH_STATE_CORRUPT"
    }

    fn message(&self) -> String {
        match self {
            Self::TooLarge { bytes } => {
                format!("{bytes} bytes exceeds the {DOCUMENT_LIMIT}-byte limit")
            }
            Self::InvalidUtf8 => "the lease document is not UTF-8".into(),
            Self::Envelope => "the lease document structure is unreadable".into(),
            Self::CoreJson => "the lease document core does not decode as strict JSON".into(),
            Self::Version => "the lease document is not version 1".into(),
            Self::Record { index } => format!("malformed lease record at index {index}"),
            Self::DuplicateTask => "two leases name the same task".into(),
        }
    }
}

impl fmt::Display for LeaseDocumentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for LeaseDocumentError {}

/// Pass `None` for absent state. A present document must be a valid version-1 lease list.
pub fn read_lease_document(raw: Option<&[u8]>) -> Result<LeaseDocumentV1<'_>, LeaseDocumentError> {
    read_document(raw).map_err(|error| error.kind)
}

struct DocumentReadError {
    kind: LeaseDocumentError,
    reason: Option<String>,
}

impl From<LeaseDocumentError> for DocumentReadError {
    fn from(kind: LeaseDocumentError) -> Self {
        Self { kind, reason: None }
    }
}

fn read_document(raw: Option<&[u8]>) -> Result<LeaseDocumentV1<'_>, DocumentReadError> {
    use LeaseDocumentError as Error;

    let Some(bytes) = raw else {
        return Ok(LeaseDocumentV1 {
            raw,
            sha256: None,
            records: Vec::new(),
        });
    };
    if bytes.len() > DOCUMENT_LIMIT {
        return Err(Error::TooLarge { bytes: bytes.len() }.into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::InvalidUtf8)?;
    let envelope = |reason| DocumentReadError {
        kind: Error::Envelope,
        reason: Some(reason),
    };
    let outer = json::object(text).map_err(|error| envelope(error.reason(text, 0)))?;
    let mut lease_members = outer
        .members
        .iter()
        .filter(|member| member.name.as_ref() == b"leases");
    let leases = lease_members
        .next()
        .filter(|_| lease_members.next().is_none())
        .ok_or_else(|| envelope("there must be exactly one leases member".into()))?;
    let start = leases.value.span.start;
    let elements = json::array(&text[leases.value.span.clone()])
        .and_then(|elements| elements.collect::<Result<Vec<_>, _>>())
        .map_err(|error| envelope(error.reason(text, start)))?;
    let mut records = Vec::new();
    for relative in elements {
        let span = (start + relative.start)..(start + relative.end);
        let mut core = json::object(&text[span.clone()])
            .map_err(|error| envelope(error.reason(text, span.start)))?;
        let mut design = Vec::new();
        core.members.retain(|member| {
            if member.name.as_ref() == b"design" {
                let value = &member.value;
                design.push(ValueSpan {
                    span: value.span.clone(),
                    depth: value.depth,
                    digits: value.digits,
                });
                return false;
            }
            true
        });
        records.push((span, core, design));
    }

    // Skipping design values here is equivalent to the source's masked JSON decode.
    if !json::strict_members(&outer, Some("leases"))
        || records
            .iter()
            .any(|(_, core, _)| !json::strict_members(core, None))
    {
        let masked = mask_design_for_diagnostic(text, records.iter().map(|(span, _, _)| span));
        return Err(DocumentReadError {
            kind: Error::CoreJson,
            reason: json::core_decode_reason(&masked).map(|reason| {
                let prefix: String = reason.chars().take(120).collect();
                format!("its core does not decode: {prefix}")
            }),
        });
    }
    if !validation::version_is(outer.get("version"), 1) {
        return Err(Error::Version.into());
    }

    let records = records
        .into_iter()
        .enumerate()
        .map(|(index, (span, core, design))| {
            let task = validation::record(&core).ok_or(Error::Record { index })?;
            let start = span.start;
            Ok(LeaseRecordV1 {
                task,
                span,
                core: core
                    .members
                    .into_iter()
                    .map(|member| core_member(member, start))
                    .collect(),
                design: design_field(core.text, start, &design),
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let mut tasks = HashSet::new();
    if records
        .iter()
        .any(|record| !tasks.insert(record.task.as_ref()))
    {
        return Err(Error::DuplicateTask.into());
    }
    let sha256 = Some(Fingerprint::of(bytes).to_hex());
    Ok(LeaseDocumentV1 {
        raw,
        sha256,
        records,
    })
}

fn mask_design_for_diagnostic<'a>(
    text: &str,
    spans: impl Iterator<Item = &'a Range<usize>>,
) -> String {
    use std::fmt::Write;

    let mut masked = String::with_capacity(text.len());
    let mut cursor = 0;
    for span in spans {
        let record = json::object(&text[span.clone()]).expect("already scanned lease object");
        let mut used: HashSet<_> = record
            .members
            .iter()
            .map(|member| member.name.clone())
            .collect();
        for (index, member) in record
            .members
            .iter()
            .filter(|member| member.name == b"design".as_slice())
            .enumerate()
        {
            let mut placeholder = format!("design#{index}");
            while used.contains(placeholder.as_bytes()) {
                placeholder.push('#');
            }
            masked.push_str(&text[cursor..span.start + member.key_start]);
            write!(masked, "\"{placeholder}\": null").unwrap();
            used.insert(placeholder.into_bytes().into());
            cursor = span.start + member.value.span.end;
        }
    }
    masked.push_str(&text[cursor..]);
    masked
}

fn core_member(member: Member<'_>, start: usize) -> CoreMember<'_> {
    CoreMember {
        name: member.name,
        key_start: start + member.key_start,
        value_span: (start + member.value.span.start)..(start + member.value.span.end),
    }
}

fn design_field<'a>(text: &'a str, offset: usize, values: &[ValueSpan]) -> DesignField<'a> {
    let Some(value) = values.first() else {
        return DesignField::Absent;
    };
    let spans = values
        .iter()
        .map(|value| (offset + value.span.start)..(offset + value.span.end))
        .collect::<Vec<_>>();
    let invalid = |code: &'static [u8], spans| {
        DesignField::Invalid(InvalidDesignField {
            code: Cow::Borrowed(code),
            spans,
            envelope: None,
            preserved_document_sha256: None,
        })
    };
    if values.len() > 1 {
        return invalid(b"duplicate-design-keys", spans);
    }
    if value.span.len() > DESIGN_SPAN_LIMIT {
        return invalid(b"too-large", spans);
    }
    if value.depth > DESIGN_DEPTH_LIMIT {
        return invalid(b"too-deep", spans);
    }
    if value.digits > DESIGN_DIGITS_LIMIT {
        return invalid(b"number-too-long", spans);
    }
    let raw = &text[value.span.clone()];
    if !json::strict(raw) {
        return invalid(b"malformed", spans);
    }
    if raw == "null" {
        return invalid(b"null", spans);
    }
    if let Ok(object) = json::object(raw) {
        if object.get("invalid") == Some("true") {
            let envelope = Some(spans[0].clone());
            let envelope_fields = [
                "version",
                "invalid",
                "code",
                "document_sha256",
                "span",
                "spans",
            ];
            if object.has_only(&envelope_fields)
                && validation::version_is(object.get("version"), 1)
                && let (Some(code), Some(digest)) =
                    (object.string("code"), object.string("document_sha256"))
            {
                return DesignField::Invalid(InvalidDesignField {
                    code,
                    spans,
                    envelope,
                    preserved_document_sha256: Some(digest),
                });
            }
            return DesignField::Invalid(InvalidDesignField {
                code: Cow::Borrowed(b"malformed-envelope"),
                spans,
                envelope,
                preserved_document_sha256: None,
            });
        }
        if validation::task_design(&object) {
            return DesignField::Valid {
                span: spans[0].clone(),
            };
        }
    }
    invalid(b"not-a-task-binding", spans)
}
