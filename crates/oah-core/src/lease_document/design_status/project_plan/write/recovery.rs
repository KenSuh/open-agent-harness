use super::*;
use crate::design_records::load_project;
use chrono::SecondsFormat;
use serde::Serialize;
use serde_json::json;
use std::fmt::Write;

pub fn recover_design(env: &Env, repository: &Project, resolved: bool) -> PlanResult<String> {
    let wiki = Wiki::open(env)?;
    let session = wiki.design_session()?;
    let path = session.state_path(JOURNAL);
    let bytes = read_file(&path)?;
    let journal = DesignJournal::decode(bytes.as_deref())
        .map_err(|error| journal_decode_error(&path, error))?;
    let (Some(journal), Some(bytes)) = (journal, bytes) else {
        return Ok("OAH_DESIGN_RECOVER_NOTHING nothing to recover\n".into());
    };

    let Some(target) = journal_worktree(env, repository, &path, &journal, resolved)? else {
        return keep_journal(&session, &journal, &bytes, "missing");
    };
    let wiki = Wiki::open_from(env, &target.root).map_err(|error| {
        if error.code() == "OAH_CONFIG_INVALID" {
            conflict(format!("{}: {error}", target.root.display()))
        } else {
            error.into()
        }
    })?;
    if path.parent() != Some(wiki.checked_state()?.as_path()) {
        return Err(conflict("the journal worktree uses different wiki state"));
    }
    let wiki_dir = wiki.relative_dir();
    validate_wiki_dir(wiki_dir)?;
    check_layout_paths(&target.root, wiki.directory(), wiki_dir)?;
    for name in ["index.md", "log.md"] {
        let path = wiki.directory().join(name);
        if !path.is_file() {
            return Err(missing_page(&path));
        }
    }
    let reader = WorktreeReader::new(&target.root, Some(wiki_dir))?;
    let write = ProjectWrite {
        env,
        root: &target.root,
        wiki_dir,
        reader: &reader,
        session: &session,
    };
    if resolved {
        if let Err(error) = verify_live_records(&reader, &journal)
            && error.code() != "OAH_DESIGN_NOT_FOUND"
        {
            return Err(conflict(format!(
                "the records still do not verify: {error}. Fix them by hand, then run `oah design recover --resolved` again",
            )));
        }
        write.verify_branch(&journal)?;
        return keep_journal(&session, &journal, &bytes, "present");
    }
    write.replay(&wiki, &journal, &path, &bytes)
}

fn journal_worktree(
    env: &Env,
    caller: &Project,
    path: &Path,
    journal: &DesignJournal,
    resolved: bool,
) -> PlanResult<Option<Project>> {
    let root = Path::new(&journal.root);
    let recorded_common = Path::new(&journal.common_dir);
    let refused_worktree = |problem: String| {
        conflict(format!(
            "{problem}. Nothing was changed; {} keeps the bytes. When the write is no longer wanted, run `oah design recover --resolved`",
            path.display(),
        ))
    };
    if !root.is_absolute() || !recorded_common.is_absolute() {
        return Err(refused_worktree(
            "the journal must name absolute worktree and Git paths".into(),
        ));
    }
    let missing = || refused_worktree(format!("the worktree {} no longer exists", root.display()));
    match fs::symlink_metadata(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && resolved => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(missing()),
        Err(error) => return Err(storage(root, error)),
        Ok(_) => (),
    }
    let target = paths::locate_project(env, root).map_err(|error| {
        refused_worktree(format!(
            "{} cannot be opened as a worktree ({error})",
            root.display()
        ))
    })?;
    let ProjectKind::Git { common_dir } = &target.kind else {
        return Err(missing());
    };
    if paths::canonical_folder(root).ok().as_ref() != Some(&target.root) {
        return Err(refused_worktree(format!(
            "{} is no longer a worktree root",
            root.display()
        )));
    }
    let ProjectKind::Git {
        common_dir: caller_common,
    } = &caller.kind
    else {
        return Err(refused_worktree(
            "the caller is outside a Git repository".into(),
        ));
    };
    let common =
        paths::canonical_folder(common_dir).map_err(|error| refused_worktree(error.to_string()))?;
    if paths::canonical_folder(recorded_common).ok().as_ref() != Some(&common)
        || paths::canonical_folder(caller_common).ok().as_ref() != Some(&common)
    {
        return Err(refused_worktree(format!(
            "{} belongs to another clone",
            root.display()
        )));
    }
    let current = head(env, &target.root)?;
    if current.as_deref() != Some(&journal.branch) {
        return Err(refused_worktree(format!(
            "{} is now on {}, not {}; check that branch out there, then run `oah design recover` again",
            root.display(),
            current.as_deref().unwrap_or("a detached HEAD"),
            journal.branch,
        )));
    }
    Ok(Some(target))
}

impl ProjectWrite<'_> {
    fn replay(
        &self,
        wiki: &Wiki,
        journal: &DesignJournal,
        path: &Path,
        bytes: &[u8],
    ) -> PlanResult<String> {
        let index_path = wiki_path(self.wiki_dir, "index.md");
        let index = self.read_wiki_input(&index_path)?;
        projection::read_index(&index)?;
        let log_path = wiki_path(self.wiki_dir, "log.md");
        let log_before = self.read_wiki_input(&log_path)?;
        let marker = log_marker(journal);
        let date = wiki::parse_date(&journal.log.date).expect("decoded journal has a log date");
        let log_after = self.session.plan_marked_log(
            wiki.directory(),
            &log_before,
            &marker,
            &journal.log.title,
            &journal.log.body,
            date,
        )?;

        let rebuilt = journal.rebuild().map_err(corrupt)?;
        let pointer_state = journal.verify_change(self.reader).map_err(|error| {
            environment("OAH_DESIGN_JOURNAL_CORRUPT", format!(
                "{}: the proposed change does not verify ({}). Nothing was written; keep the journal and repair its records by hand",
                path.display(), error.message(),
            ))
        })?;
        let mut conflicts = Vec::new();
        for (rel, intended) in &rebuilt.files {
            self.reader.write_path(rel, false)?;
            if self
                .reader
                .read(rel)?
                .as_deref()
                .is_some_and(|current| current != *intended)
            {
                conflicts.push(rel.as_str());
            }
        }
        self.reader.write_path(&rebuilt.pointer_path, false)?;
        let before = self.reader.read(&rebuilt.pointer_path)?;
        if pointer_state == PointerState::Conflict
            || (before.as_deref() != Some(rebuilt.pointer_after)
                && before.as_deref().map(fsx::Fingerprint::of) != rebuilt.pointer_before)
        {
            conflicts.push(&rebuilt.pointer_path);
        }
        if !conflicts.is_empty() {
            return Err(conflict(format!(
                "{} no longer match the journal; nothing was changed. {} keeps the bytes oah meant to write (base64). Reconcile the files by hand, then run `oah design recover --resolved`",
                conflicts.join(", "),
                path.display(),
            )));
        }
        self.verify_branch(journal)?;
        self.session.verify_state_file(JOURNAL, bytes)?;
        if journal.kind == JournalKind::Registered {
            self.reader.write_path(README, false)?;
        }
        for (rel, intended) in &rebuilt.files {
            match self.reader.read(rel)?.as_deref() {
                Some(current) if current == *intended => (),
                None if replace(&self.reader.write_path(rel, false)?, None, intended)? => (),
                _ => return Err(late_conflict(rel)),
            }
        }
        self.verify_branch(journal)?;
        if before.as_deref() != Some(rebuilt.pointer_after)
            && !replace(
                &self.reader.write_path(&rebuilt.pointer_path, false)?,
                before.as_deref(),
                rebuilt.pointer_after,
            )?
        {
            return Err(late_conflict(&rebuilt.pointer_path));
        }
        self.check_published(journal, &rebuilt)?;
        let mut plan = self.design_projection(
            wiki,
            journal,
            self.reader,
            (index_path, &index),
            projection::Mode::Recovery,
        )?;
        let log = log_after.map(|after| DesignProjectEdit {
            path: log_path,
            before: Some(log_before),
            after,
        });
        let written = self.finish(journal, &plan.edits, log.as_ref(), &mut plan.diagnostics)? + 1;
        self.verify_branch(journal)?;
        self.check_published(journal, &rebuilt)?;
        self.session.clear_state_file(JOURNAL, bytes)?;

        let design = journal.design.as_deref().unwrap_or("-");
        let kind = kind_name(journal.kind);
        let mut output = format!(
            "OAH_DESIGN_RECOVERED {kind} {}/{design}: {} record files and the pointer are published, {written} wiki files written\n",
            journal.project,
            rebuilt.files.len(),
        );
        if journal.wiki_dir.as_deref() != Some(self.wiki_dir) {
            writeln!(
                output,
                "  the wiki moved from {} to {}; pages and the log entry went to the new place",
                journal.wiki_dir.as_deref().unwrap_or("None"),
                self.wiki_dir
            )
            .expect("writing to String");
        }
        for item in plan.diagnostics {
            writeln!(output, "warning {}: {}", item.code, item.message).expect("writing to String");
        }
        Ok(output)
    }

    pub(super) fn read_wiki_input(&self, rel: &str) -> PlanResult<Vec<u8>> {
        let path = self.root.join(rel);
        read_file(&path)?.ok_or_else(|| missing_page(&path))
    }

    pub(super) fn check_published(
        &self,
        journal: &DesignJournal,
        rebuilt: &crate::design_records::RebuiltJournal<'_>,
    ) -> PlanResult<()> {
        if journal
            .verify_change(self.reader)
            .map_err(verification_error)?
            != PointerState::Applied
        {
            return Err(late_conflict(&rebuilt.pointer_path));
        }
        for (rel, intended) in &rebuilt.files {
            if self.reader.read(rel)?.as_deref() != Some(*intended) {
                return Err(late_conflict(rel));
            }
        }
        Ok(())
    }

    pub(super) fn design_projection<S: RecordSource>(
        &self,
        wiki: &Wiki,
        journal: &DesignJournal,
        source: &S,
        index: (String, &[u8]),
        mode: projection::Mode,
    ) -> PlanResult<super::super::DesignProjectPlan>
    where
        DesignProjectPlanError: From<S::Error>,
    {
        let project = load_project(source, &journal.project)?;
        let page = wiki_path(self.wiki_dir, &format!("designs/{}.md", journal.project));
        let mut plan =
            super::super::noop(DesignProjectAction::Unchanged, page, journal.event.clone());
        let designs = match journal.kind {
            JournalKind::Renamed => projection::design_names(source, &project.id)?,
            JournalKind::Created | JournalKind::Saved => journal.design.iter().cloned().collect(),
            _ => Vec::new(),
        };
        for design in designs {
            let force = journal
                .page
                .as_ref()
                .filter(|page| page.design.as_deref() == Some(&design))
                .and_then(|page| fsx::Fingerprint::from_hex(&page.sha256));
            match self.design_page_from(source, &project, &design, force, &mut plan.edits) {
                Ok(Some(item)) if mode == projection::Mode::Strict => {
                    return Err(refused(item.code, item.message));
                }
                Ok(Some(item)) => plan.diagnostics.push(item),
                Ok(None) => (),
                Err(error) if mode == projection::Mode::Strict => return Err(error),
                Err(error) => plan.diagnostics.push(DesignDiagnostic::warning(
                    error.code(),
                    error.message(),
                    None,
                )),
            }
        }
        self.reader.write_path(&plan.page, true)?;
        let current_page = self.reader.read_page(&plan.page)?;
        projection::plan(
            &mut plan,
            source,
            &project,
            current_page.as_deref(),
            index,
            wiki.index_line_limit(),
            mode,
        )?;
        Ok(plan)
    }
}

fn verify_live_records(reader: &WorktreeReader, journal: &DesignJournal) -> PlanResult<()> {
    let project = load_project(reader, &journal.project)?;
    if let Some(design) = &journal.design {
        let record = load_design(reader, &project, design)?;
        verified_texts(reader, &record)?;
    }
    Ok(())
}

fn keep_journal(
    session: &WikiSession<'_>,
    journal: &DesignJournal,
    bytes: &[u8],
    worktree: &str,
) -> PlanResult<String> {
    session.verify_state_file(JOURNAL, bytes)?;
    let moment = Utc::now();
    let name = format!(
        "design-journal-{}.json",
        moment.format("%Y%m%dT%H%M%S.%6fZ")
    );
    let history_path = session.state_path("design-resolutions.jsonl");
    let before = read_file(&history_path)?;
    let mut history = before.clone().unwrap_or_default();
    if history.split_inclusive(|byte| *byte == b'\n').any(|line| {
        !line.ends_with(b"\n")
            || !serde_json::from_slice::<Value>(line).is_ok_and(|value| value.is_object())
    }) {
        return Err(environment(
            "OAH_STATE_CORRUPT",
            format!(
                "{} has a malformed resolution record; repair it by hand",
                history_path.display()
            ),
        ));
    }
    let kept = session.archive_state_file("resolved-records", &name, bytes)?;
    json!({
        "version": 1, "at": moment.to_rfc3339_opts(SecondsFormat::Secs, false),
        "kind": kind_name(journal.kind), "project": journal.project, "design": journal.design,
        "event": journal.event, "worktree": worktree, "log_key": journal.log.key,
        "resolved_journal": kept,
    })
    .serialize(&mut serde_json::Serializer::with_formatter(
        &mut history,
        wiki::JsonLine,
    ))
    .expect("resolution fields serialize to JSON");
    history.push(b'\n');
    session.verify_state_file(JOURNAL, bytes)?;
    if !replace(&history_path, before.as_deref(), &history)? {
        return Err(conflict(
            "resolution history changed while keeping the journal",
        ));
    }
    session.clear_state_file(JOURNAL, bytes)?;
    let missing = if worktree == "missing" {
        "  its worktree is gone, so nothing could be checked or written\n"
    } else {
        ""
    };
    Ok(format!(
        "OAH_DESIGN_RECOVERY_RESOLVED the journal is kept as {}\n{missing}  the log entry {} may be missing; nothing adds it later\n",
        kept.display(),
        log_marker(journal),
    ))
}

fn kind_name(kind: JournalKind) -> &'static str {
    match kind {
        JournalKind::Registered => "registered",
        JournalKind::Renamed => "renamed",
        JournalKind::Created => "created",
        JournalKind::Saved => "saved",
        JournalKind::Accepted => "accepted",
    }
}

fn log_marker(journal: &DesignJournal) -> String {
    format!("<!-- oah-design: {} -->", journal.log.key)
}

fn journal_decode_error(path: &Path, error: JournalError) -> DesignProjectPlanError {
    let code = error.code();
    let reason = match &error {
        JournalError::Invalid(problem) if problem.path == JOURNAL => {
            if let Some(detail) = problem.problem.strip_prefix("is not UTF-8 JSON ") {
                return environment(
                    code,
                    format!(
                        "{} is not valid JSON (OAH_STATE_CORRUPT: {} is not valid UTF-8 JSON {detail}. oah never resets it; repair or remove the file by hand.); oah never resets it. Compare the design files with your last commit, then move the journal away by hand",
                        path.display(),
                        path.display(),
                    ),
                );
            } else if problem.problem == "not a version-1 design journal" {
                format!("{}: it is not a version-1 design journal", path.display())
            } else {
                format!("{}: {}", path.display(), problem.problem)
            }
        }
        _ => format!("{}: {}", path.display(), error.message()),
    };
    environment(
        code,
        format!(
            "{reason}. oah never resets it; compare the design files with your last commit, then move the journal away by hand",
        ),
    )
}

fn missing_page(path: &Path) -> DesignProjectPlanError {
    environment(
        "OAH_WIKI_MISSING",
        format!(
            "{} does not exist; restore it or set [wiki] dir to the wiki folder, then retry",
            path.display(),
        ),
    )
}

fn late_conflict(path: &str) -> DesignProjectPlanError {
    conflict(format!(
        "{path} changed during recovery; the journal still holds the intended bytes"
    ))
}

fn conflict(message: impl Into<String>) -> DesignProjectPlanError {
    environment("OAH_DESIGN_RECOVERY_CONFLICT", message.into())
}
