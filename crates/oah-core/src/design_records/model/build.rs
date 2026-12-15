use super::{
    ACCEPTANCE, AcceptanceInfo, Accepted, Content, Current, POINTER, Parent, Pointer, Previous,
    ProjectRecord, REVISION, RevisionInfo, digest,
};
use crate::design_records::store::check_part;
use crate::design_records::{
    DesignError, DesignErrorKind, DesignRecord, MAX_DIGITS, check_id, pages, valid_digest,
    valid_event, valid_uid,
};
use crate::fsx::Fingerprint;
use crate::intent::python_space;
use num_bigint::BigUint;
use serde::Serialize;
use std::collections::BTreeMap;

/// Caller-supplied write metadata. Time uses the version-1 wire format.
pub struct DesignChange<'a> {
    pub reason: &'a str,
    pub event: &'a str,
    pub at: &'a str,
}

/// A complete proposed snapshot and its optimistic precondition. The caller
/// resolves edits, verifies any prior part text and allocates the next number.
pub struct SaveRevision<'a> {
    pub expected: &'a Current,
    pub revision: BigUint,
    /// With no new title, preserve the current title byte for byte.
    pub title: Option<&'a str>,
    pub parts: &'a BTreeMap<String, Vec<u8>>,
    /// Required when the current revision has a request part.
    pub previous_request: Option<&'a str>,
    pub origin: &'a str,
    pub change: DesignChange<'a>,
}

#[derive(Debug)]
pub struct BuiltRevision {
    pub info: RevisionInfo,
    pub pointer: Pointer,
    pub manifest_bytes: Vec<u8>,
    pub pointer_bytes: Vec<u8>,
    /// The design part first, followed by other parts in ID order.
    pub part_files: Vec<(String, Vec<u8>)>,
}

#[derive(Debug)]
pub struct BuiltAcceptance {
    pub info: AcceptanceInfo,
    pub pointer: Pointer,
    pub record_bytes: Vec<u8>,
    pub pointer_bytes: Vec<u8>,
}

impl RevisionInfo {
    pub(crate) fn normalized_content_digest(
        project: &ProjectRecord,
        design: &str,
        title: &str,
        parts: &BTreeMap<String, Vec<u8>>,
    ) -> Result<String, DesignError> {
        let parts = parts
            .iter()
            .map(|(name, text)| (name.clone(), part_digest(text)))
            .collect();
        digest(
            REVISION,
            &Content {
                design,
                parts: &parts,
                project: &project.id,
                title,
                uid: &project.uid,
            },
        )
    }

    /// Build a first revision and pointer for a registered project. The caller
    /// checks that the design does not exist and supplies a free revision number.
    pub fn build_new(
        project: &ProjectRecord,
        design: &str,
        revision: BigUint,
        title: &str,
        parts: &BTreeMap<String, Vec<u8>>,
        change: DesignChange<'_>,
    ) -> Result<BuiltRevision, DesignError> {
        check_id(&project.id, "project")?;
        check_id(design, "design")?;
        if !valid_uid(&project.uid) {
            return Err(DesignError::corrupt(REVISION, "project uid is malformed"));
        }
        check_number(&revision, "revision")?;
        let title = line(title, "title")?;
        let parts = normalize_parts(parts)?;
        let info = Self::draft(
            &project.id,
            &project.uid,
            design,
            revision,
            title,
            &parts,
            change,
        )?;
        info.finish(None, parts)
    }

    /// Build a child of the verified current revision, carrying its latest
    /// acceptance forward. Identical content returns `Ok(None)`.
    pub fn build_saved(
        record: &DesignRecord<'_>,
        request: SaveRevision<'_>,
    ) -> Result<Option<BuiltRevision>, DesignError> {
        let pointer = checked_pointer(record)?;
        let current = record.current();
        check_number(&request.expected.revision, "expected revision")?;
        check_digest(&request.expected.digest)?;
        if request.expected.revision != current.revision {
            return Err(conflict("expected revision is not current"));
        }
        if request.expected != &pointer.current {
            return Err(stale(
                "expected digest or manifest differs from the current revision",
            ));
        }
        if !super::valid_id(request.origin, 32) {
            return Err(invalid_id("origin is not a valid ID"));
        }
        let title = request.title.map(|text| line(text, "title")).transpose()?;
        let parts = normalize_parts(request.parts)?;
        if let Some(digest) = current.parts.get("request") {
            let previous = request
                .previous_request
                .filter(|text| part_digest(text.as_bytes()) == *digest)
                .ok_or_else(|| stale("previous request text differs from the current revision"))?;
            if !parts
                .get("request")
                .is_some_and(|text| text.as_bytes().starts_with(previous.as_bytes()))
            {
                return Err(input(
                    "the request part must start with the previous request text",
                ));
            }
        }
        let mut info = Self::draft(
            &current.project,
            &current.uid,
            &current.design,
            request.revision,
            title.unwrap_or(&current.title),
            &parts,
            request.change,
        )?;
        let same = info.digest == current.digest;
        if record
            .chain()
            .iter()
            .any(|item| item.event == info.event && !(same && item.revision == current.revision))
        {
            return Err(conflict("event already recorded another revision"));
        }
        if same {
            return Ok(None);
        }
        check_number(&info.revision, "revision")?;
        if info.revision <= current.revision
            || record.numbers.last().is_some_and(|n| n >= &info.revision)
        {
            return Err(conflict(
                "new revision number must exceed the known revision numbers",
            ));
        }
        info.origin = request.origin.into();
        info.parent = Some(Parent {
            revision: current.revision.clone(),
            manifest: current.manifest.clone(),
        });
        info.finish(Some(pointer), parts).map(Some)
    }

    fn draft(
        project: &str,
        uid: &str,
        design: &str,
        revision: BigUint,
        title: &str,
        parts: &BTreeMap<String, String>,
        change: DesignChange<'_>,
    ) -> Result<Self, DesignError> {
        let reason = change.reason_and_event()?;
        let mut info = Self {
            at: change.at.into(),
            design: design.into(),
            digest: String::new(),
            event: change.event.into(),
            kind: REVISION,
            origin: "new".into(),
            parent: None,
            parts: parts
                .iter()
                .map(|(name, text)| (name.clone(), part_digest(text.as_bytes())))
                .collect(),
            project: project.into(),
            reason: reason.into(),
            revision,
            title: title.into(),
            uid: uid.into(),
            version: 1,
            manifest: String::new(),
        };
        info.digest = info.content_digest(REVISION)?;
        Ok(info)
    }

    fn finish(
        self,
        previous: Option<&Pointer>,
        mut parts: BTreeMap<String, String>,
    ) -> Result<BuiltRevision, DesignError> {
        let manifest_bytes = file_bytes(REVISION, &self)?;
        let info = Self::decode(&manifest_bytes, REVISION)?;
        let pointer = Pointer {
            project: info.project.clone(),
            uid: info.uid.clone(),
            design: info.design.clone(),
            created_at: previous.map_or(&info.at, |p| &p.created_at).clone(),
            current: Current::from(&info),
            accepted: previous.and_then(|p| p.accepted.clone()),
            kind: POINTER,
            version: 1,
        };
        let pointer_bytes = file_bytes(POINTER, &pointer)?;
        let part_files = pages::part_order(&info)
            .map(|name| (name.into(), parts.remove(name).unwrap().into_bytes()))
            .collect();
        Ok(BuiltRevision {
            info,
            pointer,
            manifest_bytes,
            pointer_bytes,
            part_files,
        })
    }
}

impl AcceptanceInfo {
    /// Accept a revision from the verified history. The caller supplies a free
    /// sequence. If the target is already accepted, return `Ok(None)`.
    pub fn build(
        record: &DesignRecord<'_>,
        revision: &BigUint,
        digest: &str,
        sequence: BigUint,
        change: DesignChange<'_>,
    ) -> Result<Option<BuiltAcceptance>, DesignError> {
        let mut pointer = checked_pointer(record)?.clone();
        check_number(revision, "revision")?;
        check_digest(digest)?;
        let reason = change.reason_and_event()?;
        let target = record.revision(revision).ok_or_else(|| {
            DesignError::new(
                DesignErrorKind::NotFound,
                "",
                "revision is not in the design history",
            )
        })?;
        if target.digest != digest {
            return Err(stale("approval digest differs from the requested revision"));
        }
        let latest = record.accepted();
        if latest.is_some_and(|item| &item.revision == revision) {
            return Ok(None);
        }
        if latest.is_some_and(|item| &item.revision > revision) {
            return Err(conflict("acceptance only moves forward"));
        }
        if record
            .acceptances()
            .iter()
            .any(|item| item.event == change.event)
        {
            return Err(conflict("event already recorded another acceptance"));
        }
        check_number(&sequence, "sequence")?;
        if latest.is_some_and(|item| item.sequence >= sequence)
            || record.sequences.last().is_some_and(|n| n >= &sequence)
        {
            return Err(conflict(
                "new sequence must exceed the known acceptance sequences",
            ));
        }
        let info = Self {
            at: change.at.into(),
            design: target.design.clone(),
            digest: target.digest.clone(),
            event: change.event.into(),
            kind: ACCEPTANCE,
            manifest: target.manifest.clone(),
            previous: latest.map(|item| Previous {
                record: item.record.clone(),
                sequence: item.sequence.clone(),
            }),
            project: target.project.clone(),
            reason: reason.into(),
            revision: target.revision.clone(),
            sequence,
            uid: target.uid.clone(),
            version: 1,
            record: String::new(),
        };
        let record_bytes = file_bytes(ACCEPTANCE, &info)?;
        let info = Self::decode(&record_bytes, ACCEPTANCE)?;
        pointer.accepted = Some(Accepted::from(&info));
        let pointer_bytes = file_bytes(POINTER, &pointer)?;
        Ok(Some(BuiltAcceptance {
            info,
            pointer,
            record_bytes,
            pointer_bytes,
        }))
    }
}

impl From<&RevisionInfo> for Current {
    fn from(info: &RevisionInfo) -> Self {
        Self {
            digest: info.digest.clone(),
            manifest: info.manifest.clone(),
            revision: info.revision.clone(),
        }
    }
}

impl From<&AcceptanceInfo> for Accepted {
    fn from(info: &AcceptanceInfo) -> Self {
        Self {
            digest: info.digest.clone(),
            record: info.record.clone(),
            revision: info.revision.clone(),
            sequence: info.sequence.clone(),
        }
    }
}

fn checked_pointer<'a>(record: &'a DesignRecord<'_>) -> Result<&'a Pointer, DesignError> {
    let pointer = &record.pointer;
    let current = record.current();
    if pointer != &Pointer::decode(&record.pointer_bytes, POINTER)?
        || pointer.current != Current::from(current)
        || pointer.accepted != record.accepted().map(Accepted::from)
        || pointer.project != record.project.id
        || pointer.uid != record.project.uid
        || pointer.project != current.project
        || pointer.design != current.design
        || pointer.uid != current.uid
    {
        return Err(DesignError::corrupt(
            POINTER,
            "pointer differs from the verified design",
        ));
    }
    Ok(pointer)
}

fn normalize_parts(
    parts: &BTreeMap<String, Vec<u8>>,
) -> Result<BTreeMap<String, String>, DesignError> {
    const MAX_PART_BYTES: usize = 1024 * 1024;
    if !parts.contains_key("design") || parts.len() > super::MAX_PARTS {
        return Err(input(
            "a revision needs its design part and holds at most 16 parts",
        ));
    }
    parts
        .iter()
        .map(|(name, bytes)| {
            check_part(name)?;
            let text = pages::normal(bytes)
                .ok_or_else(|| input(format!("the {name} part is not UTF-8")))?;
            if text.contains('\0')
                || text.trim_matches(python_space).is_empty()
                || text.len() >= MAX_PART_BYTES
                || text.lines().any(|line| {
                    line.trim_start_matches(python_space)
                        .as_bytes()
                        .get(..8)
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"<!-- oah"))
                })
            {
                return Err(input(format!("the {name} part has invalid text")));
            }
            Ok((name.clone(), text))
        })
        .collect()
}

impl DesignChange<'_> {
    fn reason_and_event(&self) -> Result<&str, DesignError> {
        let reason = line(self.reason, "reason")?;
        if !valid_event(self.event) {
            return Err(invalid_id("event ID is malformed"));
        }
        Ok(reason)
    }
}

fn line<'a>(text: &'a str, field: &str) -> Result<&'a str, DesignError> {
    let text = text.trim_matches(python_space);
    if !super::one_line(text) || text.chars().count() > 200 {
        return Err(input(format!(
            "give the {field} as one line of up to 200 characters"
        )));
    }
    Ok(text)
}

fn check_number(number: &BigUint, field: &str) -> Result<(), DesignError> {
    if number.bits() == 0 || number.to_str_radix(10).len() > MAX_DIGITS {
        return Err(invalid_id(format!(
            "{field} is not a supported positive integer"
        )));
    }
    Ok(())
}

fn check_digest(digest: &str) -> Result<(), DesignError> {
    if !valid_digest(digest) {
        return Err(invalid_id("expected digest is not a sha256 digest"));
    }
    Ok(())
}

fn file_bytes(kind: &str, value: &impl Serialize) -> Result<Vec<u8>, DesignError> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| DesignError::corrupt(kind, format!("cannot encode record ({error})")))?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn part_digest(bytes: &[u8]) -> String {
    format!("sha256:{}", Fingerprint::of(bytes).to_hex())
}

fn input(problem: impl Into<String>) -> DesignError {
    DesignError::new(DesignErrorKind::InputInvalid, "", problem)
}

fn invalid_id(problem: impl Into<String>) -> DesignError {
    DesignError::new(DesignErrorKind::InvalidId, "", problem)
}

fn stale(problem: &str) -> DesignError {
    DesignError::new(DesignErrorKind::ContextStale, "", problem)
}

fn conflict(problem: &str) -> DesignError {
    DesignError::new(DesignErrorKind::RevisionConflict, "", problem)
}
