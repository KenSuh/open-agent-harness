use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;

use num_bigint::{BigInt, BigUint};
use serde::Serialize;
use serde_json::Value;

use super::design_context::{Page, read_consistently, read_resolved, verify_page};
use super::{DOCUMENT_LIMIT, optional};
use crate::Coded;
use crate::design_coverage::{self, CoverageError, CoverageRecord};
use crate::design_records::{
    AcceptanceInfo, DesignFreshness, DesignReadError, HistoryBudget, ProjectRecord, ResolvedDesign,
    ResolvedProject, RevisionInfo, WorktreeReader, decimal, resolve_project, valid_digest,
    validate_ids, validate_part,
};
use crate::intent::python_repr;
use crate::paths::Env;

type Texts = BTreeMap<String, String>;

pub struct DesignContext<'a, 'record> {
    pub resolved: &'a ResolvedDesign<'record>,
    pub page: String,
    pub page_state: &'static str,
    pub diagnostics: Vec<DesignDiagnostic>,
    current_texts: Texts,
    accepted_texts: Option<Texts>,
    recovery: Recovery,
}

#[derive(Serialize)]
pub struct DesignDiagnostic {
    pub code: &'static str,
    pub message: String,
    pub path: Option<String>,
    pub level: &'static str,
}

impl DesignDiagnostic {
    pub(super) fn warning(code: &'static str, message: String, path: Option<String>) -> Self {
        Self {
            code,
            message,
            path,
            level: "warning",
        }
    }
}

#[derive(Default, Serialize)]
pub(super) struct Recovery {
    pub(super) pending: bool,
    this_design: bool,
    kind: Value,
    project: Value,
    design: Value,
}

impl Recovery {
    pub(super) fn read(state: &Path, project: &str, design: &str) -> Self {
        let bytes = match optional(state, "wiki/design-journal.json", DOCUMENT_LIMIT) {
            Ok(None) => return Self::default(),
            Ok(Some(bytes)) => serde_json::from_slice::<Value>(&bytes).ok(),
            Err(()) => None,
        };
        match bytes {
            Some(Value::Null) => Self::default(),
            Some(Value::Object(mut data)) => {
                let jp = data.remove("project").unwrap_or_default();
                let jd = data.remove("design").unwrap_or_default();
                Self {
                    pending: true,
                    this_design: jp == project && (jd.is_null() || jd == design),
                    kind: data.remove("kind").unwrap_or_default(),
                    project: jp,
                    design: jd,
                }
            }
            _ => Self {
                pending: true,
                this_design: true,
                kind: "unreadable".into(),
                ..Self::default()
            },
        }
    }
}

pub fn read_design_context<T>(
    env: &Env,
    root: &Path,
    state: &Path,
    project: &str,
    design: &str,
    consume: impl FnOnce(DesignContext<'_, '_>) -> T,
) -> Result<T, DesignReadError> {
    validate_ids(project, design)?;
    read_context(env, root, state, (project, None), design, consume)
}

pub fn read_skill_design_coverage(
    env: &Env,
    root: &Path,
    state: &Path,
    project: &str,
    design: &str,
) -> Result<Result<CoverageRecord, CoverageError>, DesignReadError> {
    Ok(
        read_skill_design_snapshot(env, root, state, project, design)?
            .map(|snapshot| snapshot.coverage),
    )
}

#[derive(Serialize)]
pub(crate) struct SkillDesignSnapshot {
    project: String,
    design: String,
    #[serde(serialize_with = "decimal")]
    revision: BigUint,
    digest: String,
    #[serde(skip)]
    pub(crate) coverage: CoverageRecord,
}

pub(crate) fn read_skill_design_snapshot(
    env: &Env,
    root: &Path,
    state: &Path,
    project: &str,
    design: &str,
) -> Result<Result<SkillDesignSnapshot, CoverageError>, DesignReadError> {
    validate_ids(project, design)?;
    let wiki = crate::wiki::design_read_dir(root).map_err(|error| DesignReadError::Resolution {
        code: error.code(),
        message: error.message(),
        exit_code: error.exit_code(),
    })?;
    let reader = WorktreeReader::new(root, wiki.as_deref())?;
    read_resolved(
        env,
        &reader,
        (project, None),
        design,
        |resolved| {
            let (current, _) = verified_texts(resolved)?;
            if let Some(wiki) = &wiki {
                verify_page(resolved, &reader, wiki)?;
                rollover_pending(state)?;
            }
            Ok(current)
        },
        |resolved, texts| {
            let current = resolved.record.current();
            Ok(SkillDesignSnapshot {
                project: project.into(),
                design: design.into(),
                revision: current.revision.clone(),
                digest: current.digest.clone(),
                coverage: design_coverage::read(&texts, "en")?,
            })
        },
    )
}

fn verified_texts(
    resolved: &ResolvedDesign<'_>,
) -> Result<(Texts, Option<Texts>), DesignReadError> {
    let record = &resolved.record;
    let current = record.current();
    let mut budget = HistoryBudget::new();
    let accepted_texts = record
        .accepted()
        .filter(|item| item.revision != current.revision)
        .map(|item| {
            resolved.source.read_texts(
                record
                    .revision(&item.revision)
                    .expect("verified acceptance"),
                &mut budget,
            )
        })
        .transpose()?;
    let current_texts = resolved.source.read_texts(current, &mut budget)?;
    Ok((current_texts, accepted_texts))
}

pub(super) fn read_context<T>(
    env: &Env,
    root: &Path,
    state: &Path,
    project: (&str, Option<&ResolvedProject<'_>>),
    design: &str,
    consume: impl FnOnce(DesignContext<'_, '_>) -> T,
) -> Result<T, DesignReadError> {
    read_consistently(
        env,
        root,
        project,
        design,
        |resolved, reader, wiki| {
            let (current_texts, accepted_texts) = verified_texts(resolved)?;
            let page = verify_page(resolved, reader, wiki)?;
            let recovery = Recovery::read(state, project.0, design);
            let rollover = rollover_pending(state)?;
            Ok((current_texts, accepted_texts, page, recovery, rollover))
        },
        |resolved, _, _, (current_texts, accepted_texts, page, recovery, rollover)| {
            let diagnostics = diagnostics(resolved, &page, &recovery, rollover);
            consume(DesignContext {
                resolved,
                page: page.path,
                page_state: page.state,
                diagnostics,
                current_texts,
                accepted_texts,
                recovery,
            })
        },
    )
}

pub(super) fn rollover_pending(state: &Path) -> Result<bool, DesignReadError> {
    optional(state, "wiki/rollover-journal.json", DOCUMENT_LIMIT)
        .map(|bytes| bytes.is_some())
        .map_err(|()| DesignReadError::unknown("the wiki rollover journal cannot be read".into()))
}

pub(super) fn rollover_diagnostic() -> DesignDiagnostic {
    DesignDiagnostic::warning("OAH_WIKI_RECOVERY_PENDING",
        "an interrupted log rollover is pending; design pages read fine, and design writes wait until `oah wiki recover`".into(), None)
}

fn diagnostics(
    resolved: &ResolvedDesign<'_>,
    page: &Page,
    recovery: &Recovery,
    rollover: bool,
) -> Vec<DesignDiagnostic> {
    let mut rows: Vec<_> = resolved
        .diagnostics
        .iter()
        .map(|item| DesignDiagnostic {
            code: item.code,
            message: item.message.clone(),
            path: None,
            level: item.level,
        })
        .collect();
    let info = resolved.record.current();
    if let Some(item) = page_diagnostic(&info.project, &info.design, page) {
        rows.push(item);
    }
    if let Some(local) = resolved.local_record() {
        for path in &local.orphans {
            rows.push(DesignDiagnostic::warning("OAH_DESIGN_ORPHAN_RECORD",
                format!("{path} is not part of the history (left by an interrupted write); oah ignores it and never reuses its number"),
                Some(path.clone())));
        }
    }
    if recovery.pending {
        let scope = if recovery.this_design {
            "this design".into()
        } else {
            format!(
                "{}/{}",
                recovery.project.as_str().unwrap_or("None"),
                recovery.design.as_str().unwrap_or("-")
            )
        };
        let kind = recovery.kind.as_str().unwrap_or("None");
        rows.push(DesignDiagnostic::warning(
            "OAH_DESIGN_RECOVERY_PENDING",
            format!(
                "an interrupted design write ({kind}, {scope}) is pending; run `oah design recover`"
            ),
            None,
        ));
    }
    if rollover {
        rows.push(rollover_diagnostic());
    }
    rows
}

pub(super) fn page_diagnostic(
    project: &str,
    design: &str,
    page: &Page,
) -> Option<DesignDiagnostic> {
    let path = &page.path;
    let revision = page.revision.as_ref();
    let (code, message) = match page.state {
        "missing" => Some((
            "OAH_DESIGN_PAGE_MISSING",
            format!("{path} is missing; `oah design reconcile` writes it again"),
        )),
        "foreign" => Some((
            "OAH_DESIGN_PAGE_FOREIGN",
            format!(
                "{path} has no `oah: design-page` mark, so oah leaves it alone; move it away, then run `oah design reconcile`"
            ),
        )),
        "edited" => {
            let based = revision.map_or_else(
                || " its revision".into(),
                |number| format!(" revision {number}"),
            );
            Some((
                "OAH_DESIGN_UNREGISTERED_EDIT",
                format!(
                    "{path} differs from what oah wrote for{based}; register the edit with `oah design save {project} {design} --from-wiki --expect-revision <N> --expect-digest <digest> --reason <why>`, or delete the page to discard it"
                ),
            ))
        }
        "stale" => Some((
            "OAH_DESIGN_PAGE_STALE",
            format!(
                "{path} shows revision {} or an older project title; `oah design reconcile` rewrites it",
                revision.expect("stale page has a revision")
            ),
        )),
        _ => None,
    }?;
    Some(DesignDiagnostic::warning(code, message, Some(path.clone())))
}

pub fn read_design_revision(
    env: &Env,
    root: &Path,
    project: &str,
    design: &str,
    revision: &BigInt,
    part: &str,
) -> Result<String, DesignReadError> {
    validate_ids(project, design)?;
    let reader = WorktreeReader::new(root, None)?;
    let registration = resolve_project(env, &reader, project)?;
    let resolved = registration.resolve_design(design)?;
    let number = revision_number(revision)?;
    let info = resolved.record.revision(&number).ok_or_else(|| DesignReadError::refusal("OAH_DESIGN_NOT_FOUND",
        format!("revision {revision} is not in the history of {project}/{design}; `oah design status {project} {design}` lists it")))?;
    let mut texts = resolved
        .source
        .read_texts(info, &mut HistoryBudget::new())?;
    validate_part(part)?;
    texts
        .remove(part)
        .ok_or_else(|| missing_part(info, part, &texts))
}

fn revision_number(revision: &BigInt) -> Result<BigUint, DesignReadError> {
    revision
        .to_biguint()
        .filter(|value| value > &BigUint::ZERO && value <= &999_999_999u32.into())
        .ok_or_else(|| {
            DesignReadError::refusal(
                "OAH_DESIGN_ID_INVALID",
                format!("revision {revision}: use a whole number from 1"),
            )
        })
}

fn missing_part(info: &RevisionInfo, part: &str, texts: &Texts) -> DesignReadError {
    let names = texts.keys().cloned().collect::<Vec<_>>().join(", ");
    DesignReadError::refusal(
        "OAH_DESIGN_NOT_FOUND",
        format!(
            "revision {} of {}/{} has no {part} part; it has {names}",
            info.revision, info.project, info.design
        ),
    )
}

impl DesignContext<'_, '_> {
    pub fn recovery_pending(&self) -> bool {
        self.recovery.pending
    }

    pub fn current_snapshot(&self) -> (&RevisionInfo, &Texts) {
        (self.resolved.record.current(), &self.current_texts)
    }

    pub fn accepted_snapshot(&self) -> Result<(&RevisionInfo, &Texts), DesignReadError> {
        let record = &self.resolved.record;
        let current = record.current();
        let item = record.accepted().ok_or_else(|| {
            DesignReadError::refusal(
                "OAH_DESIGN_NOT_FOUND",
                format!(
                    "{}/{} has no accepted revision yet",
                    current.project, current.design
                ),
            )
        })?;
        let info = record
            .revision(&item.revision)
            .expect("verified acceptance");
        Ok((
            info,
            self.accepted_texts.as_ref().unwrap_or(&self.current_texts),
        ))
    }

    pub fn revision_snapshot(
        &self,
        revision: &BigInt,
    ) -> Result<(&RevisionInfo, Cow<'_, Texts>), DesignReadError> {
        let record = &self.resolved.record;
        let current = record.current();
        let number = revision_number(revision)?;
        if current.revision == number {
            return Ok((current, Cow::Borrowed(&self.current_texts)));
        }
        let info = record.revision(&number).ok_or_else(|| {
            let (project, design) = (&current.project, &current.design);
            DesignReadError::refusal("OAH_DESIGN_NOT_FOUND", format!("revision {revision} is not in the history of {project}/{design}; `oah design status {project} {design}` lists it"))
        })?;
        let texts = self
            .resolved
            .source
            .read_texts(info, &mut HistoryBudget::new())?;
        Ok((info, Cow::Owned(texts)))
    }

    pub fn current_part(&self, part: &str) -> Result<&str, DesignReadError> {
        validate_part(part)?;
        self.current_texts
            .get(part)
            .map(String::as_str)
            .ok_or_else(|| missing_part(self.resolved.record.current(), part, &self.current_texts))
    }

    pub fn check(
        &self,
        revision: &BigInt,
        digest: &str,
        accepted: bool,
    ) -> Result<String, DesignReadError> {
        let number = revision_number(revision)?;
        if !valid_digest(digest) {
            return Err(DesignReadError::refusal(
                "OAH_DESIGN_ID_INVALID",
                format!(
                    "digest {}: use the sha256:<64 hex> digest that oah design status or show printed",
                    python_repr(digest)
                ),
            ));
        }
        let record = &self.resolved.record;
        let current = record.current();
        let (project, design) = (&current.project, &current.design);
        let line = format!("DESIGN {project}/{design}@r{revision} {digest}");
        let result = |code, state, reason| {
            DesignReadError::refusal(code, format!("{line} is {state}: {reason}"))
        };
        if self.resolved.freshness == DesignFreshness::Unknown {
            return Err(DesignReadError::unknown(format!(
                "{line} is unknown: the authority copy cannot be read, so whether this is current is unknown"
            )));
        }
        let target = if accepted {
            record.accepted().map(|item| (&item.revision, &item.digest))
        } else {
            Some((&current.revision, &current.digest))
        };
        let known = record
            .revision(&number)
            .is_some_and(|item| item.digest == digest);
        match target {
            Some((target, found)) if target == &number => {
                if found != digest {
                    return Err(result(
                        "OAH_DESIGN_BINDING_INVALID",
                        "invalid",
                        format!(
                            "revision {target} has digest {found} here, not {digest}: its bytes changed under the same revision, or the binding comes from another copy"
                        ),
                    ));
                }
                if matches!(self.page_state, "edited" | "foreign") {
                    return Err(result(
                        "OAH_DESIGN_UNREGISTERED_EDIT",
                        "edited",
                        format!(
                            "{} was edited after oah wrote it (or cannot be checked); the human copy may say something else than the record",
                            self.page
                        ),
                    ));
                }
                Ok(format!(
                    "OAH_DESIGN_CURRENT {project}/{design} r{revision} {digest}"
                ))
            }
            _ if !known => Err(result(
                "OAH_DESIGN_BINDING_INVALID",
                "invalid",
                format!("revision {revision} with that digest is not in the history"),
            )),
            _ => Err(result(
                "OAH_DESIGN_CONTEXT_STALE",
                "stale",
                target.map_or_else(
                    || "no revision is accepted".into(),
                    |(target, _)| {
                        format!("the design moved from revision {revision} to revision {target}")
                    },
                ),
            )),
        }
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        let record = &self.resolved.record;
        let current = record.current();
        let snapshot = |info, texts| RevisionJson::new(info, SnapshotParts::new(info, texts));
        let accepted = record.accepted().map(|item| {
            let info = record
                .revision(&item.revision)
                .expect("verified acceptance");
            snapshot(
                info,
                self.accepted_texts.as_ref().unwrap_or(&self.current_texts),
            )
        });
        serde_json::to_string_pretty(&ContextJson {
            version: 1,
            project: record.project.into(),
            design: DesignJson {
                id: &current.design,
                title: &current.title,
                status: record.status(),
                page: &self.page,
                page_state: self.page_state,
            },
            source: self.resolved.source.as_str(),
            freshness: self.resolved.freshness.as_str(),
            recovery_pending: &self.recovery,
            current: snapshot(current, &self.current_texts),
            accepted,
            acceptances: record
                .acceptances()
                .iter()
                .map(AcceptanceJson::from)
                .collect(),
            revisions: record
                .chain()
                .iter()
                .map(|info| RevisionJson::new(info, &info.parts))
                .collect(),
            diagnostics: &self.diagnostics,
        })
    }
}

#[derive(Serialize)]
struct ContextJson<'a> {
    version: u8,
    project: ProjectJson<&'a str>,
    design: DesignJson<'a>,
    source: &'static str,
    freshness: &'static str,
    recovery_pending: &'a Recovery,
    current: RevisionJson<'a, SnapshotParts<'a>>,
    accepted: Option<RevisionJson<'a, SnapshotParts<'a>>>,
    acceptances: Vec<AcceptanceJson<'a>>,
    revisions: Vec<RevisionJson<'a, &'a BTreeMap<String, String>>>,
    diagnostics: &'a [DesignDiagnostic],
}

#[derive(Serialize)]
pub(super) struct ProjectJson<T> {
    pub(super) id: T,
    uid: T,
    pub(super) title: T,
    pub(super) authority: T,
}

impl<'a> From<&'a ProjectRecord> for ProjectJson<&'a str> {
    fn from(project: &'a ProjectRecord) -> Self {
        Self {
            id: &project.id,
            uid: &project.uid,
            title: &project.title,
            authority: &project.authority,
        }
    }
}

impl ProjectJson<&str> {
    pub(super) fn into_owned(self) -> ProjectJson<String> {
        ProjectJson {
            id: self.id.into(),
            uid: self.uid.into(),
            title: self.title.into(),
            authority: self.authority.into(),
        }
    }
}

#[derive(Serialize)]
struct DesignJson<'a> {
    id: &'a str,
    title: &'a str,
    status: &'static str,
    page: &'a str,
    page_state: &'static str,
}

#[derive(Serialize)]
struct LinkJson<'a> {
    #[serde(serialize_with = "decimal")]
    revision: &'a BigUint,
    manifest: &'a str,
}

#[derive(Serialize)]
struct RevisionJson<'a, P> {
    project: &'a str,
    uid: &'a str,
    design: &'a str,
    #[serde(serialize_with = "decimal")]
    revision: &'a BigUint,
    parent: Option<LinkJson<'a>>,
    digest: &'a str,
    title: &'a str,
    parts: P,
    reason: &'a str,
    origin: &'a str,
    event: &'a str,
    at: &'a str,
    manifest: &'a str,
}

impl<'a, P> RevisionJson<'a, P> {
    fn new(info: &'a RevisionInfo, parts: P) -> Self {
        Self {
            project: &info.project,
            uid: &info.uid,
            design: &info.design,
            revision: &info.revision,
            parent: info.parent.as_ref().map(|parent| LinkJson {
                revision: &parent.revision,
                manifest: &parent.manifest,
            }),
            digest: &info.digest,
            title: &info.title,
            parts,
            reason: &info.reason,
            origin: &info.origin,
            event: &info.event,
            at: &info.at,
            manifest: &info.manifest,
        }
    }
}

#[derive(Serialize)]
struct PartJson<'a> {
    digest: &'a str,
    text: &'a str,
}

#[derive(Serialize)]
struct SnapshotParts<'a> {
    design: PartJson<'a>,
    #[serde(flatten)]
    other: BTreeMap<&'a str, PartJson<'a>>,
}

impl<'a> SnapshotParts<'a> {
    fn new(info: &'a RevisionInfo, texts: &'a Texts) -> Self {
        let part = |name| PartJson {
            digest: &info.parts[name],
            text: &texts[name],
        };
        let other = texts
            .keys()
            .map(String::as_str)
            .filter(|name| *name != "design")
            .map(|name| (name, part(name)))
            .collect();
        Self {
            design: part("design"),
            other,
        }
    }
}

#[derive(Serialize)]
struct PreviousJson<'a> {
    #[serde(serialize_with = "decimal")]
    sequence: &'a BigUint,
    record: &'a str,
}

#[derive(Serialize)]
struct AcceptanceJson<'a> {
    project: &'a str,
    uid: &'a str,
    design: &'a str,
    #[serde(serialize_with = "decimal")]
    sequence: &'a BigUint,
    previous: Option<PreviousJson<'a>>,
    #[serde(serialize_with = "decimal")]
    revision: &'a BigUint,
    digest: &'a str,
    manifest: &'a str,
    reason: &'a str,
    event: &'a str,
    at: &'a str,
    record: &'a str,
}

impl<'a> From<&'a AcceptanceInfo> for AcceptanceJson<'a> {
    fn from(item: &'a AcceptanceInfo) -> Self {
        Self {
            project: &item.project,
            uid: &item.uid,
            design: &item.design,
            sequence: &item.sequence,
            previous: item.previous.as_ref().map(|p| PreviousJson {
                sequence: &p.sequence,
                record: &p.record,
            }),
            revision: &item.revision,
            digest: &item.digest,
            manifest: &item.manifest,
            reason: &item.reason,
            event: &item.event,
            at: &item.at,
            record: &item.record,
        }
    }
}
