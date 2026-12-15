mod input;

use super::*;
use crate::design_records::{
    AcceptanceInfo, BuiltRevision, DesignChange, DesignRecord, JournalFile, JournalLog,
    JournalPage, JournalPointer, JournalPointerRole, RevisionInfo, SaveRevision, check_id,
    check_part, entry_number, event_key, load_project, pointer_path,
};
use chrono::SecondsFormat;
use num_bigint::{BigInt, BigUint};
use std::collections::BTreeMap;
use std::fmt::Write;

type Parts = BTreeMap<String, Vec<u8>>;

pub enum DesignRevisionCommand<'a> {
    New {
        title: &'a str,
        file: &'a str,
        parts: Vec<&'a str>,
    },
    Save {
        revision: &'a BigInt,
        digest: &'a str,
        from_wiki: bool,
        file: Option<&'a str>,
        parts: Vec<&'a str>,
        drop: Vec<&'a str>,
        title: Option<&'a str>,
    },
    Accept {
        revision: &'a BigInt,
        digest: &'a str,
    },
}

pub struct DesignRevisionRequest<'a> {
    pub project: &'a str,
    pub design: &'a str,
    pub reason: &'a str,
    pub event: Option<&'a str>,
    pub command: DesignRevisionCommand<'a>,
}

struct SaveEdit<'a> {
    revision: BigUint,
    digest: &'a str,
    from_wiki: bool,
    parts: Parts,
    drop: Vec<&'a str>,
    title: Option<&'a str>,
    explicit_event: bool,
}

enum Change<'a> {
    New { title: &'a str, parts: Parts },
    Save(SaveEdit<'a>),
    Accept { revision: BigUint, digest: &'a str },
}

pub fn write_design_revision(
    env: &Env,
    repository: &Project,
    request: DesignRevisionRequest<'_>,
    stdin: impl Read,
) -> PlanResult<String> {
    let ProjectKind::Git { common_dir } = &repository.kind else {
        return Err(environment(
            "OAH_NOT_A_REPO",
            format!("{} is not inside a git repository", env.cwd().display()),
        ));
    };
    let wiki = Wiki::open(env);
    if let Err(error) = &wiki
        && error.code() == "OAH_CONFIG_INVALID"
    {
        return Err(DesignProjectPlanError::new(
            error.code(),
            error.message(),
            error.exit_code(),
        ));
    }
    let DesignRevisionRequest {
        project,
        design,
        reason,
        event,
        command,
    } = request;
    let (change, reason) = match command {
        DesignRevisionCommand::New { title, file, parts } => {
            let parts = input::read_parts(Some(file), parts, stdin)?;
            check_id(project, "project")?;
            check_id(design, "design")?;
            let title = input::line(title, "title")?;
            let reason = input::line(reason, "reason")?;
            let parts = input::normalize_parts(parts)?;
            input::validate_parts(&parts, None)?;
            (Change::New { title, parts }, reason)
        }
        DesignRevisionCommand::Save {
            revision,
            digest,
            from_wiki,
            file,
            parts,
            drop,
            title,
        } => {
            let parts = input::read_parts(file, parts, stdin)?;
            check_id(project, "project")?;
            check_id(design, "design")?;
            let revision = input::revision(revision, "expected revision")?;
            input::digest(digest, "expected digest")?;
            let reason = input::line(reason, "reason")?;
            let title = title.map(|value| input::line(value, "title")).transpose()?;
            let parts = input::normalize_parts(parts)?;
            for name in &drop {
                check_part(name)?;
            }
            if from_wiki && (!parts.is_empty() || !drop.is_empty()) {
                return Err(input_error(
                    "--from-wiki takes every part from the wiki page; give no parts",
                ));
            }
            if !from_wiki && parts.is_empty() && drop.is_empty() && title.is_none() {
                return Err(input_error(
                    "nothing to save: give --file, --part, --drop-part, --title or --from-wiki",
                ));
            }
            if drop.contains(&"design") {
                return Err(input_error("the design part cannot be dropped"));
            }
            (
                Change::Save(SaveEdit {
                    revision,
                    digest,
                    from_wiki,
                    parts,
                    drop,
                    title,
                    explicit_event: event.is_some(),
                }),
                reason,
            )
        }
        DesignRevisionCommand::Accept { revision, digest } => {
            check_id(project, "project")?;
            check_id(design, "design")?;
            let revision = input::revision(revision, "revision")?;
            input::digest(digest, "digest")?;
            (
                Change::Accept { revision, digest },
                input::line(reason, "reason")?,
            )
        }
    };
    let event = input::event(event)?;
    let wiki = wiki?;
    let root = &repository.root;
    let wiki_dir = wiki.relative_dir();
    validate_wiki_dir(wiki_dir)?;
    check_layout_paths(root, wiki.directory(), wiki_dir)?;
    let session = projection_session(&wiki)?;
    let reader = WorktreeReader::new(root, Some(wiki_dir))?;
    let record = load_project(&reader, project)?;
    let branch = head(env, root)?;
    super::super::require_authority(branch.as_deref(), &record)?;
    let at = utc_stamp();
    let writer = RevisionWrite {
        write: ProjectWrite {
            env,
            root,
            wiki_dir,
            reader: &reader,
            session: &session,
        },
        wiki: &wiki,
        common_dir,
        project: &record,
        design,
        page: wiki_path(
            wiki_dir,
            &format!("designs/{project}/{project}--{design}.md"),
        ),
        change: DesignChange {
            reason,
            event: &event,
            at: &at,
        },
    };
    match change {
        Change::New { title, parts } => writer.new_design(title, parts),
        Change::Save(edit) => writer.save(edit),
        Change::Accept { revision, digest } => writer.accept(&revision, digest),
    }
}

struct RevisionWrite<'a> {
    write: ProjectWrite<'a>,
    wiki: &'a Wiki,
    common_dir: &'a Path,
    project: &'a ProjectRecord,
    design: &'a str,
    page: String,
    change: DesignChange<'a>,
}

impl RevisionWrite<'_> {
    fn new_design(&self, title: &str, parts: Parts) -> PlanResult<String> {
        let project = &self.project.id;
        let design = self.design;
        if self
            .write
            .reader
            .read(&pointer_path(project, design))?
            .is_some()
        {
            let record = load_design(self.write.reader, self.project, design)?;
            let first = record.chain().last().expect("verified first revision");
            if first.digest
                == RevisionInfo::normalized_content_digest(self.project, design, title, &parts)?
            {
                return Ok(self.output("APPLIED", first, "", &[]));
            }
            return Err(refused(
                "OAH_DESIGN_EXISTS",
                format!(
                    "design {project}/{design} already exists; change it with `oah design save`, or pick another design ID"
                ),
            ));
        }
        let dir = format!(".oah/designs/{project}/{design}/revisions");
        let next = self
            .write
            .reader
            .list_dir(&dir)?
            .iter()
            .filter_map(|entry| entry.strip_prefix('r').and_then(entry_number))
            .max()
            .unwrap_or_default()
            + 1u8;
        let built =
            RevisionInfo::build_new(self.project, design, next, title, &parts, self.change())?;
        self.publish_revision(built, None, None)
    }

    fn save(&self, edit: SaveEdit<'_>) -> PlanResult<String> {
        let project = &self.project.id;
        let design = self.design;
        let reader = self.write.reader;
        let record = load_design(reader, self.project, design)?;
        let current = record.current();
        let base = record.revision(&edit.revision).ok_or_else(|| conflict(format!(
            "revision {} is not in the history of {project}/{design}; read the design again, then retry", edit.revision
        )))?;
        if base.revision == current.revision && edit.digest != base.digest {
            return Err(stale(format!(
                "revision {} of {project}/{design} has digest {}, not {}: the text you read is not this revision; read it again, then retry",
                base.revision, base.digest, edit.digest
            )));
        }
        let mut budget = HistoryBudget::new();
        let current_texts = read_texts(reader, current, &mut budget)?;
        let base_texts = if base.revision == current.revision {
            current_texts
        } else {
            read_texts(reader, base, &mut budget)?
        };
        let bytes = reader.read_page(&self.page)?;
        let page = self.classify_page(&record, bytes.as_deref())?;
        let force = if edit.from_wiki {
            bytes.as_deref().map(fsx::Fingerprint::of)
        } else {
            None
        };
        let parts = if edit.from_wiki {
            input::wiki_parts(&self.page, bytes.as_deref(), page.state, &record)?
        } else {
            self.protect_edit(&page)?;
            let mut parts: Parts = base_texts
                .iter()
                .map(|(name, text)| (name.clone(), text.as_bytes().into()))
                .collect();
            parts.extend(edit.parts);
            for name in edit.drop {
                if parts.remove(name).is_none() {
                    return Err(refused(
                        "OAH_DESIGN_NOT_FOUND",
                        format!("revision {} has no {name} part to drop", base.revision),
                    ));
                }
            }
            parts
        };
        let previous_request = base_texts.get("request").map(String::as_str);
        input::validate_parts(&parts, previous_request)?;
        let title = edit.title.unwrap_or(&base.title);
        let digest = RevisionInfo::normalized_content_digest(self.project, design, title, &parts)?;
        let child_of_base = |info: &RevisionInfo| {
            info.parent.as_ref().is_some_and(|parent| {
                parent.revision == base.revision && parent.manifest == base.manifest
            })
        };
        let event = self.change.event;
        let matched = if edit.explicit_event {
            let matched = record.chain().iter().find(|info| info.event == event);
            if let Some(info) = matched
                && (info.digest != digest
                    || (info.revision != base.revision && !child_of_base(info)))
            {
                return Err(conflict(format!(
                    "event {event} already recorded revision {} with other content; use a new event ID",
                    info.revision
                )));
            }
            matched
        } else {
            record
                .chain()
                .iter()
                .find(|info| child_of_base(info) && info.digest == digest)
        };
        if let Some(info) = matched {
            read_texts(reader, info, &mut budget)?;
            if edit.digest != base.digest {
                return Err(stale(format!(
                    "revision {} of {project}/{design} has digest {}, not {}; read the design again, then retry",
                    base.revision, base.digest, edit.digest
                )));
            }
            let suffix = if info.revision == current.revision {
                String::new()
            } else {
                format!(" (the design is now at revision {})", current.revision)
            };
            return Ok(self.output("APPLIED", info, &suffix, &[]));
        }
        if edit.revision != current.revision {
            return Err(conflict(format!(
                "you expected revision {}, but {project}/{design} is at revision {}; read it again with `oah design show`, merge your change, then retry",
                edit.revision, current.revision
            )));
        }
        if digest == current.digest {
            let diagnostics = if edit.from_wiki && page.state != "clean" {
                self.refresh_page(force)?
            } else {
                Vec::new()
            };
            return Ok(self.output("UNCHANGED", current, "", &diagnostics));
        }
        let revision = record.numbers.last().unwrap_or(&current.revision) + 1u8;
        let built = RevisionInfo::build_saved(
            &record,
            SaveRevision {
                expected: &record.pointer.current,
                revision,
                title: edit.title,
                parts: &parts,
                previous_request,
                origin: if edit.from_wiki { "wiki-edit" } else { "save" },
                change: self.change(),
            },
        )?
        .ok_or_else(|| conflict("the proposed revision has no content change"))?;
        self.publish_revision(built, Some(&record.pointer_bytes), force)
    }

    fn accept(&self, revision: &BigUint, digest: &str) -> PlanResult<String> {
        let record = load_design(self.write.reader, self.project, self.design)?;
        let name = format!("{}/{}", self.project.id, self.design);
        let info = record.revision(revision).ok_or_else(|| {
            refused(
                "OAH_DESIGN_NOT_FOUND",
                format!("revision {revision} is not in the history of {name}"),
            )
        })?;
        if info.digest != digest {
            return Err(stale(format!(
                "revision {revision} of {name} has digest {}, not {digest}: what was approved is not this revision",
                info.digest
            )));
        }
        read_texts(self.write.reader, info, &mut HistoryBudget::new())?;
        if let Some(latest) = record.accepted() {
            if latest.revision == *revision {
                return Ok(self.output("ACCEPTED", info, " (already accepted)", &[]));
            }
            if latest.revision > *revision {
                return Err(conflict(format!(
                    "revision {} is already accepted, and acceptance only moves forward; to go back, save the older text as a new revision and accept that",
                    latest.revision
                )));
            }
        }
        self.protect_edit(
            &self.classify_page(&record, self.write.reader.read_page(&self.page)?.as_deref())?,
        )?;
        let event = self.change.event;
        if record.acceptances().iter().any(|item| item.event == event) {
            return Err(conflict(format!(
                "event {event} already recorded another acceptance; use a new event ID"
            )));
        }
        let sequence = record.sequences.last().cloned().unwrap_or_default() + 1u8;
        let built = AcceptanceInfo::build(&record, revision, digest, sequence, self.change())?
            .expect("the revision is not already accepted");
        let kind = JournalKind::Accepted;
        let diagnostics = self.publish(
            kind,
            vec![JournalFile::Acceptance {
                sequence: built.info.sequence,
                data: built.record_bytes,
            }],
            pointer(Some(&record.pointer_bytes), built.pointer_bytes),
            self.log(kind, info)?,
            None,
        )?;
        Ok(self.output("ACCEPTED", info, "", &diagnostics))
    }

    fn classify_page(
        &self,
        record: &DesignRecord<'_>,
        bytes: Option<&[u8]>,
    ) -> PlanResult<design_context::Page> {
        design_context::classify_page(self.page.clone(), bytes, Some(record), |info, name| {
            part_text(self.write.reader, info, name)
        })
    }

    fn protect_edit(&self, page: &design_context::Page) -> PlanResult<()> {
        if matches!(page.state, "edited" | "foreign") {
            let item = public_read::page_diagnostic(&self.project.id, self.design, page)
                .expect("edited page diagnostic");
            return Err(refused(item.code, item.message));
        }
        Ok(())
    }

    fn refresh_page(&self, force: Option<fsx::Fingerprint>) -> PlanResult<Vec<DesignDiagnostic>> {
        let reader = self.write.reader;
        let project_page = wiki_path(
            self.write.wiki_dir,
            &format!("designs/{}.md", self.project.id),
        );
        let mut plan = super::super::noop(
            DesignProjectAction::Unchanged,
            project_page,
            self.change.event.into(),
        );
        match self
            .write
            .design_page(self.project, self.design, force, &mut plan.edits)
        {
            Ok(Some(item)) => plan.diagnostics.push(item),
            Ok(None) => (),
            Err(error) => plan.diagnostics.push(DesignDiagnostic::warning(
                error.code(),
                error.message(),
                None,
            )),
        }
        reader.write_path(&plan.page, true)?;
        let page = reader.read_page(&plan.page)?;
        let index = wiki_path(self.write.wiki_dir, "index.md");
        let bytes = self.write.read_wiki_input(&index)?;
        projection::plan(
            &mut plan,
            reader,
            self.project,
            page.as_deref(),
            (index, &bytes),
            self.wiki.index_line_limit(),
            projection::Mode::Recovery,
        )?;
        self.write.session.verify_lock()?;
        super::head(self.write.env, self.write.root)
            .and_then(|head| super::super::require_authority(head.as_deref(), self.project))?;
        self.write.apply_edits(&plan.edits, &mut plan.diagnostics)?;
        Ok(plan.diagnostics)
    }

    fn change(&self) -> DesignChange<'_> {
        DesignChange {
            reason: self.change.reason,
            event: self.change.event,
            at: self.change.at,
        }
    }

    fn log(&self, kind: JournalKind, info: &RevisionInfo) -> PlanResult<JournalLog> {
        let word = match kind {
            JournalKind::Created => "created",
            JournalKind::Saved => "saved",
            JournalKind::Accepted => "accepted",
            _ => unreachable!(),
        };
        let project = &self.project.id;
        let design = self.design;
        let revision = &info.revision;
        let digest = &info.digest;
        let title = pages::clean(&info.title, design);
        let reason = pages::clean(self.change.reason, "");
        let action = if kind == JournalKind::Accepted {
            ", is accepted"
        } else {
            ""
        };
        Ok(JournalLog {
            key: event_key(kind, self.project, design, revision, digest)?,
            title: format!("Design {project}/{design} r{revision} {word}"),
            body: format!(
                "Revision {revision} of [[{project}--{design}|{title}]], {digest}{action}: {reason}"
            ),
            date: self.wiki.today().to_string(),
        })
    }

    fn publish_revision(
        &self,
        built: BuiltRevision,
        before: Option<&[u8]>,
        page: Option<fsx::Fingerprint>,
    ) -> PlanResult<String> {
        let (kind, code) = if before.is_some() {
            (JournalKind::Saved, "SAVED")
        } else {
            (JournalKind::Created, "CREATED")
        };
        let revision = &built.info.revision;
        let mut files = vec![JournalFile::Manifest {
            revision: revision.clone(),
            data: built.manifest_bytes,
        }];
        files.extend(
            built
                .part_files
                .into_iter()
                .map(|(part, data)| JournalFile::Part {
                    revision: revision.clone(),
                    part,
                    data,
                }),
        );
        let diagnostics = self.publish(
            kind,
            files,
            pointer(before, built.pointer_bytes),
            self.log(kind, &built.info)?,
            page,
        )?;
        Ok(self.output(code, &built.info, "", &diagnostics))
    }

    fn publish(
        &self,
        kind: JournalKind,
        files: Vec<JournalFile>,
        pointer: JournalPointer,
        log: JournalLog,
        force: Option<fsx::Fingerprint>,
    ) -> PlanResult<Vec<DesignDiagnostic>> {
        let journal = DesignJournal {
            kind,
            root: path_text(self.write.root)?,
            common_dir: path_text(self.common_dir)?,
            branch: self.project.authority.clone(),
            created_at: Some(utc_stamp()),
            wiki_dir: Some(self.write.wiki_dir.into()),
            project: self.project.id.clone(),
            design: Some(self.design.into()),
            event: self.change.event.into(),
            files,
            pointer,
            log,
            page: force.map(|sha| JournalPage {
                design: Some(self.design.into()),
                sha256: sha.to_hex(),
            }),
        };
        self.write.publish_revision(self.wiki, &journal)
    }

    fn output(
        &self,
        code: &str,
        info: &RevisionInfo,
        suffix: &str,
        diagnostics: &[DesignDiagnostic],
    ) -> String {
        let mut output = format!(
            "OAH_DESIGN_{code} {}/{} r{} {}{suffix}\nOAH_DESIGN_PAGE {}\n",
            self.project.id, self.design, info.revision, info.digest, self.page
        );
        for item in diagnostics {
            writeln!(output, "warning {}: {}", item.code, item.message).expect("writing to String");
        }
        output
    }
}

impl ProjectWrite<'_> {
    fn publish_revision(
        &self,
        wiki: &Wiki,
        journal: &DesignJournal,
    ) -> PlanResult<Vec<DesignDiagnostic>> {
        let rebuilt = journal.rebuild().map_err(corrupt)?;
        let pointer = &rebuilt.pointer_path;
        let before = self.reader.read(pointer)?;
        if before.as_deref().map(fsx::Fingerprint::of) != rebuilt.pointer_before
            || journal
                .verify_change(self.reader)
                .map_err(verification_error)?
                != PointerState::Baseline
        {
            return Err(pointer_conflict(pointer));
        }
        self.reader.write_path(pointer, false)?;
        for rel in rebuilt.files.keys() {
            self.reader.write_path(rel, false)?;
        }
        let index = wiki_path(self.wiki_dir, "index.md");
        let source = rebuilt.overlay(self.reader);
        self.design_projection(
            wiki,
            journal,
            &source,
            (index.clone(), &self.read_wiki_input(&index)?),
            projection::Mode::Strict,
        )?;
        let log_path = wiki_path(self.wiki_dir, "log.md");
        let log_before = self.read_wiki_input(&log_path)?;
        let log = self
            .session
            .plan_marked_log(
                wiki.directory(),
                &log_before,
                &format!("<!-- oah-design: {} -->", journal.log.key),
                &journal.log.title,
                &journal.log.body,
                wiki::parse_date(&journal.log.date).expect("journal date"),
            )?
            .map(|after| DesignProjectEdit {
                path: log_path,
                before: Some(log_before),
                after,
            });
        let bytes = journal.encode().map_err(corrupt)?;
        self.verify_branch(journal)?;
        let path = self.session.state_path(JOURNAL);
        if !self.session.publish_state_file(JOURNAL, &bytes)? {
            return Err(pending(&path, &read_file(&path)?.unwrap_or_default()));
        }
        self.verify_branch(journal)?;
        let mut files = rebuilt.files.iter().collect::<Vec<_>>();
        files.sort_by_key(|(rel, _)| match rel.rsplit('/').next() {
            Some("revision.json") => 0,
            Some("design.md") => 1,
            _ => 2,
        });
        for (rel, intended) in files {
            self.session.verify_lock()?;
            let path = self.reader.write_path(rel, false)?;
            if !replace(&path, None, intended)?
                && self.reader.read(rel)?.as_deref() != Some(*intended)
            {
                self.session.clear_state_file(JOURNAL, &bytes)?;
                return Err(conflict(format!(
                    "{rel} appeared while oah was saving; nothing was published as current. Read the design again, then retry"
                )));
            }
        }
        self.verify_branch(journal)?;
        self.session.verify_state_file(JOURNAL, &bytes)?;
        if !replace(
            &self.reader.write_path(pointer, false)?,
            before.as_deref(),
            rebuilt.pointer_after,
        )? {
            self.session.clear_state_file(JOURNAL, &bytes)?;
            return Err(pointer_conflict(pointer));
        }
        self.check_published(journal, &rebuilt)?;
        let index_bytes = self.read_wiki_input(&index)?;
        let mut plan = self.design_projection(
            wiki,
            journal,
            self.reader,
            (index, &index_bytes),
            projection::Mode::Recovery,
        )?;
        self.finish(journal, &plan.edits, log.as_ref(), &mut plan.diagnostics)?;
        self.verify_branch(journal)?;
        self.check_published(journal, &rebuilt)?;
        self.session.clear_state_file(JOURNAL, &bytes)?;
        Ok(plan.diagnostics)
    }
}

impl From<JournalError<WorktreeError>> for DesignProjectPlanError {
    fn from(error: JournalError<WorktreeError>) -> Self {
        verification_error(error)
    }
}

fn pointer(before: Option<&[u8]>, after: Vec<u8>) -> JournalPointer {
    JournalPointer {
        role: JournalPointerRole::Design,
        before: before.map(|bytes| fsx::Fingerprint::of(bytes).to_hex()),
        after,
    }
}

fn utc_stamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false)
}

fn input_error(message: impl Into<String>) -> DesignProjectPlanError {
    refused("OAH_DESIGN_INPUT_INVALID", message)
}

fn stale(message: impl Into<String>) -> DesignProjectPlanError {
    refused("OAH_DESIGN_CONTEXT_STALE", message)
}

fn conflict(message: impl Into<String>) -> DesignProjectPlanError {
    refused("OAH_DESIGN_REVISION_CONFLICT", message)
}
