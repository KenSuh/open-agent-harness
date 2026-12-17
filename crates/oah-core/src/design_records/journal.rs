use super::store::{check_part, pointer_path, project_record_path, read_texts};
use super::wire::{Fields, decimal, digest, record_text, valid_event};
use super::{
    AcceptanceInfo, DesignError, DesignRecord, HistoryBudget, Pointer, ProjectRecord, RecordSource,
    RevisionInfo, check_id, check_size, load_design, load_project,
};
use crate::Coded;
use crate::fsx::Fingerprint;
use crate::intent::python_space;
use base64::Engine;
use base64::engine::general_purpose::{GeneralPurpose, PAD, STANDARD};
use num_bigint::BigUint;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{json, value::RawValue};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

const JOURNAL: &str = "design-journal.json";
const VERSION_ERROR: &str = "not a version-1 design journal";
// Python accepts unused trailing bits with strict base64 padding.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    PAD.with_decode_allow_trailing_bits(true),
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum JournalKind {
    Registered,
    Renamed,
    Created,
    Saved,
    Accepted,
}

#[derive(Debug)]
pub enum JournalFile {
    Manifest {
        revision: BigUint,
        data: Vec<u8>,
    },
    Part {
        revision: BigUint,
        part: String,
        data: Vec<u8>,
    },
    Acceptance {
        sequence: BigUint,
        data: Vec<u8>,
    },
}

impl Serialize for JournalFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Number<'a>(#[serde(serialize_with = "decimal")] &'a BigUint);

        let mut map = serializer.serialize_map(None)?;
        match self {
            Self::Manifest { revision, data } => {
                map.serialize_entry("data", &STANDARD.encode(data))?;
                map.serialize_entry("revision", &Number(revision))?;
                map.serialize_entry("role", "manifest")?;
            }
            Self::Part {
                revision,
                part,
                data,
            } => {
                map.serialize_entry("data", &STANDARD.encode(data))?;
                map.serialize_entry("part", part)?;
                map.serialize_entry("revision", &Number(revision))?;
                map.serialize_entry("role", "part")?;
            }
            Self::Acceptance { sequence, data } => {
                map.serialize_entry("data", &STANDARD.encode(data))?;
                map.serialize_entry("role", "acceptance")?;
                map.serialize_entry("sequence", &Number(sequence))?;
            }
        }
        map.end()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum JournalPointerRole {
    Project,
    Design,
}

#[derive(Debug, Serialize)]
pub struct JournalPointer {
    #[serde(serialize_with = "base64_text")]
    pub after: Vec<u8>,
    /// Lowercase SHA-256 of the previous pointer's raw bytes, or absence at creation.
    pub before: Option<String>,
    pub role: JournalPointerRole,
}

#[derive(Debug, Serialize)]
pub struct JournalLog {
    pub body: String,
    pub date: String,
    pub key: String,
    pub title: String,
}

#[derive(Debug, Serialize)]
pub struct JournalPage {
    pub design: Option<String>,
    pub sha256: String,
}

#[derive(Debug, Serialize)]
#[serde(remote = "Self")]
pub struct DesignJournal {
    pub branch: String,
    pub common_dir: String,
    /// Advisory metadata. The Python loader does not require either field.
    pub created_at: Option<String>,
    pub design: Option<String>,
    pub event: String,
    pub files: Vec<JournalFile>,
    pub kind: JournalKind,
    pub log: JournalLog,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<JournalPage>,
    pub pointer: JournalPointer,
    pub project: String,
    #[serde(skip_serializing)]
    pub root: String,
    #[serde(skip_serializing)]
    pub wiki_dir: Option<String>,
}

/// The exact intended bytes and validated, repository-relative paths for recovery preflight.
#[derive(Debug)]
pub struct RebuiltJournal<'a> {
    pub files: BTreeMap<String, &'a [u8]>,
    pub pointer_path: String,
    pub pointer_before: Option<Fingerprint>,
    pub pointer_after: &'a [u8],
}

/// Live pointer classification after the proposed records and any matching baseline verify.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "the live pointer may conflict with the journal"]
pub enum PointerState {
    Baseline,
    Applied,
    Conflict,
}

#[derive(Debug)]
pub enum JournalError<E = DesignError> {
    Invalid(DesignError),
    Read(E),
}

impl<E> From<DesignError> for JournalError<E> {
    fn from(error: DesignError) -> Self {
        Self::Invalid(error)
    }
}

impl<E: Coded> Coded for JournalError<E> {
    fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "OAH_DESIGN_JOURNAL_CORRUPT",
            Self::Read(error) => error.code(),
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Invalid(error) if error.path.is_empty() => error.problem.clone(),
            Self::Invalid(error) => format!("{}: {}", error.path, error.problem),
            Self::Read(error) => error.message(),
        }
    }
}

impl<E: Coded> fmt::Display for JournalError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl<E: Coded + fmt::Debug> std::error::Error for JournalError<E> {}

impl DesignJournal {
    /// Parse an optional UTF-8 journal and validate its standalone structure.
    pub fn decode(data: Option<&[u8]>) -> Result<Option<Self>, JournalError> {
        let Some(data) = data else { return Ok(None) };
        let text = record_text(data, JOURNAL)?;
        if text.trim_matches([' ', '\n', '\r', '\t']) == "null" {
            return Ok(None);
        }
        let fields = Fields::parse(&text, JOURNAL, || VERSION_ERROR.into())?;
        if !fields.version_one() {
            return Err(invalid(VERSION_ERROR).into());
        }
        let pointer = fields.object("pointer")?;
        let log = fields.object("log")?;
        let journal = Self {
            kind: fields.required("kind")?,
            root: fields.required("root")?,
            common_dir: fields.required("common_dir")?,
            branch: fields.required("branch")?,
            created_at: fields.get("created_at"),
            wiki_dir: fields.get("wiki_dir"),
            project: fields.id("project")?,
            design: optional_string(&fields, "design")?,
            event: fields.required("event")?,
            files: decode_files(&fields)?,
            pointer: JournalPointer {
                role: pointer.required("role")?,
                before: optional_string(&pointer, "before")?,
                after: decode_base64(&pointer, "after")?,
            },
            log: JournalLog {
                key: log.required("key")?,
                title: log.required("title")?,
                body: log.required("body")?,
                date: log.required("date")?,
            },
            page: fields
                .optional("page")?
                .map(|page| {
                    Ok::<_, DesignError>(JournalPage {
                        design: optional_string(&page, "design")?,
                        sha256: page.required("sha256")?,
                    })
                })
                .transpose()?,
        };
        journal.rebuild()?;
        Ok(Some(journal))
    }

    /// Build version-1 journal bytes from caller-supplied metadata and payloads without writing.
    pub fn encode(&self) -> Result<Vec<u8>, JournalError> {
        #[derive(Serialize)]
        struct Envelope<'a> {
            #[serde(flatten, with = "DesignJournal")]
            journal: &'a DesignJournal,
            root: &'a str,
            version: u8,
            wiki_dir: Option<&'a str>,
        }
        self.rebuild()?;
        let mut bytes = serde_json::to_vec_pretty(&Envelope {
            journal: self,
            root: &self.root,
            version: 1,
            wiki_dir: self.wiki_dir.as_deref(),
        })
        .map_err(|error| invalid(format!("cannot encode journal ({error})")))?;
        bytes.push(b'\n');
        record_text(&bytes, JOURNAL)?;
        Ok(bytes)
    }

    /// Validate standalone fields and embedded record shapes, without consulting live state.
    pub fn rebuild(&self) -> Result<RebuiltJournal<'_>, JournalError> {
        Ok(self.rebuild_records()?)
    }

    fn rebuild_records(&self) -> Result<RebuiltJournal<'_>, DesignError> {
        check_id(&self.project, "project")?;
        if let Some(design) = &self.design {
            check_id(design, "design")?;
        }
        let mut files = BTreeMap::new();
        for file in &self.files {
            let design = self
                .design
                .as_deref()
                .ok_or_else(|| invalid("a project journal names design files"))?;
            let (path, data) = match file {
                JournalFile::Manifest { revision, data } => {
                    check_number(revision)?;
                    let path = revision_path(&self.project, design, revision, "revision.json");
                    RevisionInfo::decode(data, &path)?;
                    (path, data)
                }
                JournalFile::Part {
                    revision,
                    part,
                    data,
                } => {
                    check_number(revision)?;
                    check_part(part)?;
                    let path =
                        revision_path(&self.project, design, revision, &format!("{part}.md"));
                    check_size(&path, data.len())?;
                    (path, data)
                }
                JournalFile::Acceptance { sequence, data } => {
                    check_number(sequence)?;
                    let path = acceptance_path(&self.project, design, sequence);
                    AcceptanceInfo::decode(data, &path)?;
                    (path, data)
                }
            };
            if files.insert(path.clone(), data.as_slice()).is_some() {
                return Err(invalid(format!("the journal names {path} more than once")));
            }
        }
        let pointer_after = &self.pointer.after;
        let pointer_before = self
            .pointer
            .before
            .as_deref()
            .map(|hex| {
                Fingerprint::from_hex(hex)
                    .ok_or_else(|| invalid("the pointer's before digest is malformed"))
            })
            .transpose()?;
        let pointer_path = match (self.pointer.role, &self.design) {
            (JournalPointerRole::Project, _) => {
                let path = project_record_path(&self.project);
                ProjectRecord::decode(pointer_after, &path, &self.project)?;
                path
            }
            (JournalPointerRole::Design, Some(design)) => {
                let path = pointer_path(&self.project, design);
                let pointer = Pointer::decode(pointer_after, &path)?;
                if pointer.project != self.project || pointer.design != *design {
                    return Err(invalid("the pointer names another design"));
                }
                path
            }
            (JournalPointerRole::Design, None) => {
                return Err(invalid("the journal pointer role is unknown"));
            }
        };
        if Fingerprint::from_hex(&self.log.key).is_none()
            || crate::wiki::parse_date(&self.log.date).is_none()
        {
            return Err(invalid("the log entry is malformed"));
        }
        if self.page.as_ref().is_some_and(|page| {
            page.design != self.design || Fingerprint::from_hex(&page.sha256).is_none()
        }) {
            return Err(invalid("the page entry is malformed"));
        }
        Ok(RebuiltJournal {
            files,
            pointer_path,
            pointer_before,
            pointer_after,
        })
    }

    /// Overlay the proposed bytes on a typed source, verify the change, and classify the live pointer.
    /// A recovery caller still needs to check worktree/branch and wiki inputs, then compare every
    /// planned immutable file with its live bytes (absent or exact match) before publishing.
    pub fn verify_change<S: RecordSource>(
        &self,
        source: &S,
    ) -> Result<PointerState, JournalError<S::Error>> {
        use JournalKind::*;
        let plan = self.rebuild_records()?;
        let proposed = plan.overlay(source);
        let project = load_project(&proposed, &self.project)?;
        if project.authority != self.branch {
            return Err(invalid("the project names another authority branch").into());
        }
        if !valid_event(&self.event) {
            return Err(invalid("the journal event is malformed").into());
        }
        let starts = plan.pointer_before.is_none();
        let is_project = matches!(self.kind, Registered | Renamed);
        let (number, content_digest, record) = if is_project {
            if self.design.is_some()
                || !plan.files.is_empty()
                || self.pointer.role != JournalPointerRole::Project
            {
                return Err(invalid("a project change contains design records").into());
            }
            if (self.kind == Registered) != starts {
                return Err(
                    invalid("the project pointer baseline disagrees with the change kind").into(),
                );
            }
            if self.kind == Registered
                && (project.event != self.event || project.title_revision != 1u8.into())
            {
                return Err(
                    invalid("the registration event or title revision is inconsistent").into(),
                );
            }
            (
                project.title_revision.clone(),
                digest(JOURNAL, &json!({"title": project.title}))?,
                None,
            )
        } else {
            let design = self
                .design
                .as_deref()
                .filter(|_| self.pointer.role == JournalPointerRole::Design)
                .ok_or_else(|| invalid("a design change has no design pointer"))?;
            let record = load_design(&proposed, &project, design)?;
            let mut budget = HistoryBudget::new();
            if let Some(accepted) = record
                .accepted()
                .filter(|a| a.revision != record.current().revision)
            {
                let info = record
                    .revision(&accepted.revision)
                    .expect("validated acceptance revision");
                read_texts(&proposed, info, &mut budget)?;
            }
            let current = record.current();
            let texts = read_texts(&proposed, current, &mut budget)?;
            let (expected, number, content_digest, event) = if self.kind == Accepted {
                let accepted = record.accepted().filter(|_| !starts).ok_or_else(|| {
                    invalid("the acceptance change has no acceptance or prior pointer")
                })?;
                (
                    BTreeSet::from([acceptance_path(&self.project, design, &accepted.sequence)]),
                    &accepted.revision,
                    &accepted.digest,
                    &accepted.event,
                )
            } else {
                let creates = self.kind == Created;
                if creates != starts || creates != current.parent.is_none() {
                    return Err(invalid(
                        "the revision parent or pointer baseline disagrees with the change kind",
                    )
                    .into());
                }
                for (name, text) in &texts {
                    validate_new_part(name, text)?;
                }
                let expected = current
                    .parts
                    .keys()
                    .map(|part| format!("{part}.md"))
                    .chain(["revision.json".into()])
                    .map(|name| revision_path(&self.project, design, &current.revision, &name))
                    .collect();
                (expected, &current.revision, &current.digest, &current.event)
            };
            if !expected.iter().eq(plan.files.keys()) || *event != self.event {
                return Err(invalid(
                    "the proposed files or event do not match the pointer's change",
                )
                .into());
            }
            (number.clone(), content_digest.clone(), Some(record))
        };
        let existing = source
            .read(&plan.pointer_path)
            .map_err(JournalError::Read)?;
        if let Some(bytes) = &existing {
            check_size(&plan.pointer_path, bytes.len())?;
        }
        let baseline = match (plan.pointer_before, existing.as_deref()) {
            (None, None) => true,
            (Some(before), Some(bytes)) if Fingerprint::of(bytes) == before => {
                self.verify_baseline(&plan.pointer_path, bytes, &project, record.as_ref())?;
                true
            }
            _ => false,
        };
        let key = event_key(
            self.kind,
            &project,
            self.design.as_deref().unwrap_or(""),
            &number,
            &content_digest,
        )?;
        if self.log.key != key {
            return Err(invalid("the log key does not identify this change").into());
        }
        Ok(if existing.as_deref() == Some(plan.pointer_after) {
            PointerState::Applied
        } else if baseline {
            PointerState::Baseline
        } else {
            PointerState::Conflict
        })
    }

    fn verify_baseline(
        &self,
        path: &str,
        bytes: &[u8],
        project: &ProjectRecord,
        record: Option<&DesignRecord<'_>>,
    ) -> Result<(), DesignError> {
        if self.kind == JournalKind::Renamed {
            let previous = ProjectRecord::decode(bytes, path, &project.id)?;
            if project.uid != previous.uid
                || project.authority != previous.authority
                || project.created_at != previous.created_at
                || project.event != previous.event
                || project.title_revision != previous.title_revision + 1u8
                || !project
                    .former_titles
                    .iter()
                    .eq(previous.former_titles.iter().chain([&previous.title]))
            {
                return Err(invalid(
                    "the rename does not extend the previous project record",
                ));
            }
        } else if let Some(record) = record {
            let previous = Pointer::decode(bytes, path)?;
            let next = &record.pointer;
            if previous.project != next.project
                || previous.uid != next.uid
                || previous.design != next.design
                || previous.created_at != next.created_at
            {
                return Err(invalid("the design pointer changes identity"));
            }
            if self.kind == JournalKind::Saved {
                let parent = record
                    .current()
                    .parent
                    .as_ref()
                    .map(|p| (&p.revision, &p.manifest));
                if parent != Some((&previous.current.revision, &previous.current.manifest))
                    || next.accepted != previous.accepted
                {
                    return Err(invalid(
                        "the save drops its previous revision or acceptance",
                    ));
                }
            } else {
                let accepted = record.accepted().expect("validated proposed acceptance");
                let prior = previous.accepted.as_ref().map(|a| (&a.sequence, &a.record));
                let link = accepted.previous.as_ref().map(|p| (&p.sequence, &p.record));
                if next.current != previous.current || link != prior {
                    return Err(invalid(
                        "the acceptance changes current or drops previous acceptance evidence",
                    ));
                }
            }
        }
        Ok(())
    }
}

fn invalid(problem: impl Into<String>) -> DesignError {
    DesignError::corrupt(JOURNAL, problem)
}

fn optional_string(fields: &Fields<'_>, key: &str) -> Result<Option<String>, DesignError> {
    match fields.raw(key) {
        None | Some("null") => Ok(None),
        _ => fields.required(key).map(Some),
    }
}

fn decode_files(fields: &Fields<'_>) -> Result<Vec<JournalFile>, DesignError> {
    // The released loader treats falsey values as an empty file list.
    match fields.raw("files") {
        None | Some("null" | "false" | "\"\"") => return Ok(Vec::new()),
        Some(raw) if raw.starts_with('{') && raw[1..raw.len() - 1].trim().is_empty() => {
            return Ok(Vec::new());
        }
        _ if fields.get::<f64>("files") == Some(0.0) => return Ok(Vec::new()),
        _ => {}
    }
    fields
        .required::<Vec<&RawValue>>("files")?
        .into_iter()
        .map(|entry| {
            let file = Fields::parse(entry.get(), JOURNAL, || {
                "a journal file entry is not an object".into()
            })?;
            let data = decode_base64(&file, "data")?;
            match file.get::<String>("role").as_deref() {
                Some("manifest") => Ok(JournalFile::Manifest {
                    revision: file.number("revision")?,
                    data,
                }),
                Some("part") => Ok(JournalFile::Part {
                    revision: file.number("revision")?,
                    part: file.required("part")?,
                    data,
                }),
                Some("acceptance") => Ok(JournalFile::Acceptance {
                    sequence: file.number("sequence")?,
                    data,
                }),
                _ => Err(invalid("unknown journal file role")),
            }
        })
        .collect()
}

fn decode_base64(fields: &Fields<'_>, key: &str) -> Result<Vec<u8>, DesignError> {
    let text: String = fields.required(key)?;
    BASE64
        .decode(text)
        .map_err(|error| invalid(format!("{key} is not valid base64 ({error})")))
}

fn base64_text<S: Serializer>(data: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&STANDARD.encode(data))
}

fn check_number(number: &BigUint) -> Result<(), DesignError> {
    if number == &0u8.into() || number.to_string().len() > super::MAX_DIGITS {
        return Err(invalid(
            "revision or sequence is not a supported positive integer",
        ));
    }
    Ok(())
}

fn revision_path(project: &str, design: &str, revision: &BigUint, name: &str) -> String {
    format!(".oah/designs/{project}/{design}/revisions/r{revision}/{name}")
}

fn acceptance_path(project: &str, design: &str, sequence: &BigUint) -> String {
    format!(".oah/designs/{project}/{design}/acceptances/a{sequence}.json")
}

fn validate_new_part(name: &str, text: &str) -> Result<(), DesignError> {
    if text.contains('\0')
        || text.trim_matches(python_space).is_empty()
        || text.len() >= 1024 * 1024
    {
        return Err(invalid(format!(
            "the {name} part is empty, contains a NUL, or reaches the 1 MiB limit"
        )));
    }
    if text.split('\n').any(|line| {
        caseless::default_case_fold_str(line.trim_start_matches(python_space))
            .starts_with("<!-- oah")
    }) {
        return Err(invalid(format!(
            "the {name} part contains a reserved oah marker"
        )));
    }
    Ok(())
}

pub(crate) fn project_event_key(
    kind: JournalKind,
    project: &ProjectRecord,
) -> Result<String, DesignError> {
    let title = digest(JOURNAL, &json!({"title": project.title}))?;
    event_key(kind, project, "", &project.title_revision, &title)
}

pub(crate) fn event_key(
    kind: JournalKind,
    project: &ProjectRecord,
    design: &str,
    revision: &BigUint,
    content_digest: &str,
) -> Result<String, DesignError> {
    #[derive(Serialize)]
    struct Event<'a> {
        design: &'a str,
        digest: &'a str,
        kind: JournalKind,
        project: &'a str,
        #[serde(serialize_with = "decimal")]
        revision: &'a BigUint,
        uid: &'a str,
    }
    let bytes = serde_json::to_vec(&Event {
        design,
        digest: content_digest,
        kind,
        project: &project.id,
        revision,
        uid: &project.uid,
    })
    .map_err(|error| invalid(format!("cannot encode event ({error})")))?;
    Ok(Fingerprint::of(&bytes).to_hex())
}

impl RebuiltJournal<'_> {
    pub(crate) fn overlay<'a, S: RecordSource>(
        &'a self,
        source: &'a S,
    ) -> impl RecordSource<Error = JournalError<S::Error>> + 'a {
        Overlay { source, plan: self }
    }
}

struct Overlay<'a, S> {
    source: &'a S,
    plan: &'a RebuiltJournal<'a>,
}

impl<S> Overlay<'_, S> {
    fn bytes(&self, path: &str) -> Option<&[u8]> {
        if path == self.plan.pointer_path {
            Some(self.plan.pointer_after)
        } else {
            self.plan.files.get(path).copied()
        }
    }
}

impl<S: RecordSource> RecordSource for Overlay<'_, S> {
    type Error = JournalError<S::Error>;

    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, Self::Error> {
        match self.bytes(path) {
            Some(bytes) => Ok(Some(bytes.to_vec())),
            None => self.source.read(path).map_err(JournalError::Read),
        }
    }

    fn list_dir(&self, path: &str) -> Result<Vec<String>, Self::Error> {
        let mut names =
            BTreeSet::from_iter(self.source.list_dir(path).map_err(JournalError::Read)?);
        let prefix = format!("{path}/");
        for file in self.plan.files.keys().chain([&self.plan.pointer_path]) {
            if let Some(tail) = file.strip_prefix(&prefix) {
                names.insert(tail.split('/').next().unwrap_or_default().into());
            }
        }
        Ok(names.into_iter().collect())
    }

    fn preflight_batch(&self, paths: &[String]) -> Result<(), Self::Error> {
        let paths: Vec<_> = paths
            .iter()
            .filter(|path| self.bytes(path).is_none())
            .cloned()
            .collect();
        if !paths.is_empty() {
            self.source
                .preflight_batch(&paths)
                .map_err(JournalError::Read)?;
        }
        Ok(())
    }

    fn read_history(
        &self,
        paths: &[String],
        budget: &mut HistoryBudget,
    ) -> Result<Vec<Option<Vec<u8>>>, Self::Error> {
        let missing: Vec<_> = paths
            .iter()
            .filter(|path| self.bytes(path).is_none())
            .cloned()
            .collect();
        let mut base = if missing.is_empty() {
            Vec::new()
        } else {
            self.source
                .read_history(&missing, budget)
                .map_err(JournalError::Read)?
        }
        .into_iter();
        paths
            .iter()
            .map(|path| match self.bytes(path) {
                Some(bytes) => {
                    budget.count_read(path)?;
                    budget.charge(path, bytes.len())?;
                    Ok(Some(bytes.to_vec()))
                }
                None => base.next().ok_or_else(|| {
                    invalid("the source returned an incomplete history batch").into()
                }),
            })
            .collect()
    }
}
