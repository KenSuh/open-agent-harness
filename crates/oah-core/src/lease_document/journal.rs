use std::fmt;
use std::ops::Range;

use crate::Coded;

use super::{DOCUMENT_LIMIT, json, validation};

pub const JOURNAL_LIMIT: usize = DOCUMENT_LIMIT + 1024 * 1024;

#[derive(Debug)]
pub struct LeaseJournalV1<'a> {
    pub raw: &'a [u8],
    /// Half-open byte range of the opaque state value in `raw`.
    pub state_span: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseJournalError {
    TooLarge { bytes: usize },
    InvalidUtf8,
    Envelope,
}

impl Coded for LeaseJournalError {
    fn code(&self) -> &'static str {
        "OAH_STATE_CORRUPT"
    }

    fn message(&self) -> String {
        match self {
            Self::TooLarge { bytes } => {
                format!("{bytes} bytes exceeds the {JOURNAL_LIMIT}-byte lease transaction limit")
            }
            Self::InvalidUtf8 => "the lease transaction is not UTF-8".into(),
            Self::Envelope => "malformed lease transaction".into(),
        }
    }
}

impl fmt::Display for LeaseJournalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for LeaseJournalError {}

/// Read optional version-1 lease transaction bytes. A present envelope represents
/// `OAH_STATE_PENDING` to a read-only status consumer. The scanner locates the
/// state value's lexical bounds. Lease document validation is a separate step.
pub fn read_lease_journal(
    raw: Option<&[u8]>,
) -> Result<Option<LeaseJournalV1<'_>>, LeaseJournalError> {
    use LeaseJournalError as Error;

    let Some(bytes) = raw else {
        return Ok(None);
    };
    if bytes.len() > JOURNAL_LIMIT {
        return Err(Error::TooLarge { bytes: bytes.len() });
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::InvalidUtf8)?;
    let outer = json::object(text).map_err(|_| Error::Envelope)?;
    let state = outer
        .members
        .iter()
        .find(|member| member.name.as_ref() == b"state")
        .ok_or(Error::Envelope)?;
    if !json::strict_members(&outer, Some("state"))
        || !validation::version_is(outer.get("version"), 1)
    {
        return Err(Error::Envelope);
    }

    let transaction_id = outer
        .string("transaction_id")
        .filter(|id| !id.is_empty())
        .ok_or(Error::Envelope)?;
    let event =
        json::object(outer.get("event").ok_or(Error::Envelope)?).map_err(|_| Error::Envelope)?;
    if event.string("transaction_id").as_deref() != Some(transaction_id.as_ref()) {
        return Err(Error::Envelope);
    }

    Ok(Some(LeaseJournalV1 {
        raw: bytes,
        state_span: state.value.span.clone(),
    }))
}
