use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use super::super::{
    DesignField, FinishIntentReport, LeaseStatusEntry, check_finish_design, check_finish_intent,
    design_status::FinishDesignHistory,
    finish_changes::lease_changed_files_with_untracked,
    json, lease_design_outputs, mutation, read_lease_document, read_lease_snapshot,
    renew::{Event, StoredLease, utf8},
    transaction,
};
use super::{CheckedLeaseFinish, FinishWikiReport, FinishedLease, LeaseFinish, LeaseWriteError};
use crate::Coded;
use crate::fsx::LockOptions;
use crate::gates::{guard, tools::ToolError};
use crate::paths::{Env, Project, ProjectKind};
use crate::wiki::{
    FinishWikiRead, LeaseWikiMaintenance, WikiError, check_lease_wiki_with_inventory,
};

mod evidence;
mod transport;

pub(super) use transport::FinishTransportReport;

pub struct FinishCommand<'a> {
    pub task: &'a str,
    pub agent: &'a str,
    pub summary: &'a str,
    pub return_file: Option<&'a str>,
    pub allow_out_of_scope: bool,
    pub allow_structural: bool,
    pub allow_missing_wiki_maintenance: bool,
}

#[derive(Debug)]
pub struct FinishCommandResult {
    pub lease: FinishedLease,
    pub root: PathBuf,
    pub state: PathBuf,
    pub changed_count: usize,
    pub gates: guard::GuardReport,
    pub wiki_override: bool,
    pub intent: Option<FinishIntentReport>,
}

#[derive(Debug)]
pub enum FinishCommandError {
    Lease(LeaseWriteError),
    Gates(ToolError),
    Wiki(WikiError),
    Compatibility(LeaseWriteError),
    LegacyGates(ToolError),
}

impl fmt::Display for FinishCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lease(error) | Self::Compatibility(error) => error.fmt(f),
            Self::Gates(error) | Self::LegacyGates(error) => error.fmt(f),
            Self::Wiki(error) => error.fmt(f),
        }
    }
}

impl From<LeaseWriteError> for FinishCommandError {
    fn from(error: LeaseWriteError) -> Self {
        Self::Lease(error)
    }
}

impl From<transaction::Error> for FinishCommandError {
    fn from(error: transaction::Error) -> Self {
        Self::Lease(error.into())
    }
}

impl From<ToolError> for FinishCommandError {
    fn from(error: ToolError) -> Self {
        Self::Gates(error)
    }
}

impl From<WikiError> for FinishCommandError {
    fn from(error: WikiError) -> Self {
        Self::Wiki(error)
    }
}

pub fn run_finish(
    env: &Env,
    options: FinishCommand<'_>,
    stdin: impl FnOnce() -> io::Result<Vec<u8>>,
) -> Result<FinishCommandResult, FinishCommandError> {
    let project = mutation::locate_writer_project(env)?;
    let state = transaction::lease_root(&project)?;
    let mut inspected = None;
    let inspect = transaction::transact_with(
        &project,
        env,
        LockOptions::default(),
        true,
        None,
        |document| {
            if !document
                .records
                .iter()
                .any(|r| r.task == options.task.as_bytes())
            {
                return Err(LeaseWriteError::new(
                    "OAH_LEASE_NOT_FOUND",
                    format!("no lease for task {}", options.task),
                )
                .into());
            }
            if let Err(error) = mutation::check_design_preservation(&document) {
                return Err(FinishCommandError::Compatibility(error));
            }
            inspected = document.raw.map(<[u8]>::to_vec);
            Ok::<Option<transaction::Publication<Event>>, FinishCommandError>(None)
        },
        |_| Ok(()),
    );
    if let Err(FinishCommandError::Lease(error)) = &inspect {
        if matches!(error.code(), "OAH_STATE_CORRUPT" | "OAH_STATE_IO")
            && let Err(diagnostic) = read_lease_snapshot(state)
        {
            let code = diagnostic.code();
            let path = env
                .var("OAH_STATE_DIR")
                .filter(|path| !path.is_empty())
                .map(Path::new);
            let text = diagnostic.status_diagnostic(path);
            let message = text
                .strip_prefix(code)
                .and_then(|s| s.strip_prefix(": "))
                .unwrap_or(&text);
            return Err(LeaseWriteError::new(code, message).into());
        }
        if error.code() == "OAH_STATE_UNSUPPORTED"
            || error.message() == "invalid lease event or incomplete event log"
        {
            return Err(FinishCommandError::Compatibility(LeaseWriteError::new(
                error.code(),
                error.message(),
            )));
        }
    }
    inspect?;
    let document = read_lease_document(inspected.as_deref()).expect("validated inspection");
    let record = document
        .records
        .iter()
        .find(|r| r.task == options.task.as_bytes())
        .expect("inspected lease");
    let raw = std::str::from_utf8(document.raw.expect("stored lease bytes"))
        .expect("validated inspection");
    let stored = StoredLease { record, raw };
    let mut lease = LeaseStatusEntry {
        record,
        raw,
        stale: false,
    };
    let intent = check_finish_intent(&lease, options.return_file, stdin)?;
    lease.stale = matches!(record.design, DesignField::Valid { .. })
        && stored.expired_at(&mutation::timestamp(SystemTime::now())?)?;
    let checked = CheckedLeaseFinish {
        lease: &lease,
        intent,
    };

    let ProjectKind::Git { common_dir } = &project.kind else {
        unreachable!("Git writer project")
    };
    let worktree = lease.worktree();
    let root = env.cwd().join(utf8(&worktree)?);
    let lease_project = Project {
        root,
        ..project.clone()
    };
    let inputs = FinishInputs::new(env, &lease_project, &options, &lease, &stored)?;
    let mut evidence = evidence::Evidence::collect(&inputs, state, &stored);
    let design_history = FinishDesignHistory::read(state, options.task);
    let transport_history = transport::FinishTransportHistory::read(state)?;
    let design = check_finish_design(env, common_dir, state, &document, &lease)?;
    let transport = transport::check_finish_transport(
        &inputs,
        state,
        &stored,
        design.as_ref(),
        &transport_history,
    )?;
    if !transport.watched_paths.is_empty() {
        evidence = evidence.and_then(|mut evidence| {
            evidence.watch_transport(&transport.watched_paths)?;
            Ok(evidence)
        });
    }
    let wiki = if let Ok(observed) = &mut evidence {
        let (wiki, outputs) = observed.verify_wiki(&inputs);
        if let Err(error) = outputs {
            evidence = Err(error);
        }
        wiki?
    } else {
        inputs.wiki(None)?
    };
    let mut changed = inputs.changes(
        &wiki,
        evidence
            .as_ref()
            .ok()
            .map(|evidence| evidence.inventory().untracked),
    )?;
    if !transport.exempt.is_empty() {
        let retained: BTreeSet<_> = transport.exempt.iter().map(String::as_str).collect();
        changed.retain(|path| !retained.contains(path.as_str()));
    }
    let outputs = if design.is_some() {
        evidence = evidence.and_then(|mut evidence| {
            evidence.watch_design_outputs(&lease_project.root, &changed)?;
            Ok(evidence)
        });
        lease_design_outputs(env, state, &document, record, &changed)?
    } else {
        None
    };
    let mut scoped = changed.clone();
    if let Some(report) = &outputs {
        let exempt: BTreeSet<_> = report
            .verified
            .iter()
            .map(|item| item.path.as_str())
            .collect();
        scoped.retain(|path| !exempt.contains(path.as_str()));
    }
    let gates = inputs.gates(evidence.as_ref().ok().map(evidence::Evidence::inventory));
    let mut evidence = evidence.map_err(|error| unverified_evidence(options.task, &error));
    let gates = match gates {
        Ok(gates) => gates,
        Err(error) => {
            if let Ok(evidence) = &mut evidence {
                evidence.ready(&inputs)?;
                evidence.check_before_lock(options.task)?;
            }
            return Err(if error.legacy_finish_binding {
                evidence?;
                FinishCommandError::LegacyGates(error)
            } else {
                FinishCommandError::Gates(error)
            });
        }
    };
    let mut evidence = evidence?;
    evidence.ready(&inputs)?;
    let wiki_event = WikiEvent::new(wiki.report.as_ref());
    let design_report = design
        .as_ref()
        .map(|design| design.prepared_report(outputs));
    let finished = super::finish_in_project(
        env,
        &project,
        LeaseFinish {
            checked: &checked,
            agent: options.agent,
            summary: options.summary,
            changed: &scoped,
            allow_out_of_scope: options.allow_out_of_scope,
            gate_report: Some(&gates),
            wiki_report: wiki_event.as_report(),
        },
        |_, live| {
            if !transport_history.unchanged(state)? {
                return Err(changed_during_finish(
                    options.task,
                    "Design transport history",
                ));
            }
            if !design_history.unchanged(state, options.task) {
                return Err(changed_during_finish(options.task, "Design binding"));
            }
            evidence.check(options.task)?;
            transport.recheck_acknowledged(&lease_project.root, options.task)?;
            if let Some(design) = &design {
                design.validate_live(live)?;
            }
            Ok((design_report, transport.report))
        },
    )?;
    Ok(FinishCommandResult {
        lease: finished,
        root: lease_project.root,
        state: state.to_owned(),
        changed_count: scoped.len(),
        gates,
        wiki_override: matches!(wiki_event, WikiEvent::Override(_)),
        intent: checked.intent,
    })
}

fn changed_during_finish(task: &str, subject: &str) -> FinishCommandError {
    LeaseWriteError::new(
        "OAH_LEASE_CHANGED",
        format!("the {subject} of task {task} changed during finish; the lease stays open. Run oah finish again"),
    ).into()
}

fn unverified_evidence(task: &str, error: &dyn fmt::Display) -> FinishCommandError {
    LeaseWriteError::new(
        "OAH_FINISH_EVIDENCE_UNVERIFIED",
        format!("cannot verify finish evidence for task {task} ({error}); the lease stays open"),
    )
    .into()
}

struct FinishInputs<'a> {
    env: &'a Env,
    project: &'a Project,
    options: &'a FinishCommand<'a>,
    common_dir: &'a Path,
    head: Option<String>,
    dirty: Option<Vec<(String, String)>>,
    scope: Vec<String>,
    declared: Vec<String>,
    artifacts: BTreeSet<String>,
}

impl<'a> FinishInputs<'a> {
    fn new(
        env: &'a Env,
        project: &'a Project,
        options: &'a FinishCommand<'a>,
        lease: &LeaseStatusEntry<'_, '_>,
        stored: &StoredLease<'_, '_>,
    ) -> Result<Self, LeaseWriteError> {
        let ProjectKind::Git { common_dir } = &project.kind else {
            unreachable!("Git writer project")
        };
        let declared = stored.strings("gates")?;
        let mut artifacts: BTreeSet<_> = declared.iter().cloned().collect();
        artifacts.extend(
            ["GATES.md", "GATES.summary.md"]
                .map(|name| format!(".oah/tasks/{}/{name}", options.task)),
        );
        let head = stored
            .value("head_at_start")
            .and_then(json::string)
            .map(|head| utf8(&head).map(str::to_owned))
            .transpose()?;
        let dirty = stored
            .value("dirty_at_start")
            .and_then(|raw| json::object(raw).ok())
            .map(|object| {
                object
                    .members
                    .into_iter()
                    .map(|member| {
                        let digest = json::string(&object.text[member.value.span])
                            .expect("validated baseline");
                        Ok::<_, LeaseWriteError>((
                            utf8(&member.name)?.to_owned(),
                            utf8(&digest)?.to_owned(),
                        ))
                    })
                    .collect()
            })
            .transpose()?;
        if let Some(binding) = lease.intent_binding().map_err(|()| super::unsupported())? {
            artifacts.insert(binding.source);
        }
        Ok(Self {
            env,
            project,
            options,
            common_dir,
            head,
            dirty,
            scope: stored.strings("scope")?,
            declared,
            artifacts,
        })
    }

    fn wiki(
        &self,
        evidence: Option<FinishWikiRead<'_>>,
    ) -> Result<LeaseWikiMaintenance, WikiError> {
        check_lease_wiki_with_inventory(
            self.env,
            &self.project.root,
            self.options.task,
            self.head.as_deref(),
            self.options.allow_missing_wiki_maintenance,
            evidence,
        )
    }

    fn changes(
        &self,
        wiki: &LeaseWikiMaintenance,
        untracked: Option<&[u8]>,
    ) -> Result<Vec<String>, FinishCommandError> {
        let mut changed = lease_changed_files_with_untracked(
            self.env,
            self.common_dir,
            &self.project.root,
            self.head.as_deref(),
            self.dirty.as_deref(),
            &self.scope,
            untracked,
        )?;
        changed.retain(|path| !self.artifacts.contains(path) && !wiki.exempt.contains(path));
        Ok(changed)
    }

    fn gates(
        &self,
        inventory: Option<guard::GitInventory<'_>>,
    ) -> Result<guard::GuardReport, ToolError> {
        let report = guard::evaluate_with_inventory(
            self.env,
            self.project,
            self.options.task,
            &self.declared,
            self.options.allow_structural,
            inventory,
        )?;
        if let Some(summary) = &report.summary_text {
            guard::verify_summary(&self.project.root, self.options.task, summary)?;
        }
        Ok(report)
    }
}

enum WikiEvent {
    None,
    Verified(Vec<(String, String)>),
    Override(Vec<String>),
}

impl WikiEvent {
    fn new(report: Option<&Value>) -> Self {
        let Some(report) = report else {
            return Self::None;
        };
        if report["override"] == true {
            Self::Override(
                serde_json::from_value(report["problems"].clone()).expect("Wiki override report"),
            )
        } else {
            Self::Verified(
                serde_json::from_value(report["exempt"].clone()).expect("Wiki verification report"),
            )
        }
    }

    fn as_report(&self) -> Option<FinishWikiReport<'_>> {
        match self {
            Self::None => None,
            Self::Verified(exempt) => Some(FinishWikiReport::Verified { exempt }),
            Self::Override(problems) => Some(FinishWikiReport::Override { problems }),
        }
    }
}
