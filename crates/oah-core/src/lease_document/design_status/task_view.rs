use std::fmt::Write as _;
use std::path::Path;

use chrono::Utc;
use serde::Serialize;
use serde_json::{Value, json};

use super::start::readout::{binding_line, render_view};
use super::{
    Judgment, Task, basis_digest, design_context, design_events, judge, plain_path, repo_identity,
    required, unknown,
};
use crate::intent::{explain_binding, python_repr, read_source};
use crate::lease_document::{
    DesignField, LeaseDocumentV1, LeaseStatusEntry, LeaseStatusSnapshotError, start::baseline::Git,
    validation, with_lease_status_entries,
};
use crate::paths::{Env, Project, ProjectKind, verify_lease_worktree};

mod json_output;

type ReadResult = Result<(u8, String), (u8, String)>;

pub fn read_task_design(
    env: &Env,
    project: &Project,
    name: &str,
    json: bool,
    check: bool,
) -> ReadResult {
    let ProjectKind::Git { common_dir } = &project.kind else {
        return Err((
            69,
            format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                env.cwd().display()
            ),
        ));
    };
    crate::wiki::design_read_dir(&project.root)
        .map_err(|error| (error.exit_code(), error.to_string()))?;
    if !validation::task_id(name.as_bytes()) {
        return Err((
            1,
            format!(
                "OAH_TASK_INVALID: {}: use letters, digits, '.', '_' or '-' (max 64)",
                python_repr(name)
            ),
        ));
    }
    let state = project.state_dir.parent().expect("versioned state path");
    let query = Query {
        env,
        root: &project.root,
        common_dir,
        state,
        name,
        json,
        check,
    };
    with_lease_status_entries(
        state,
        || Utc::now().to_rfc3339(),
        |document, leases| {
            let lease = leases
                .iter()
                .find(|entry| entry.record.task == name.as_bytes());
            query.read(document, lease)
        },
    )
    .map_err(|error| {
        let message = match error {
            LeaseStatusSnapshotError::Storage(error) => {
                error.status_diagnostic(env.non_empty("OAH_STATE_DIR").map(Path::new))
            }
            error => error.to_string(),
        };
        (69, message)
    })?
}

struct Query<'a> {
    env: &'a Env,
    root: &'a Path,
    common_dir: &'a Path,
    state: &'a Path,
    name: &'a str,
    json: bool,
    check: bool,
}

impl Query<'_> {
    fn read(
        &self,
        document: &LeaseDocumentV1<'_>,
        lease: Option<&LeaseStatusEntry<'_, '_>>,
    ) -> ReadResult {
        let history = design_events::read(self.state, self.name.as_bytes());
        let held = if lease.is_some() {
            "open".into()
        } else {
            history
                .as_ref()
                .ok()
                .and_then(|history| history.closed)
                .map_or_else(|| "none".into(), |status| format!("closed ({status})"))
        };
        let agent = lease
            .and_then(|entry| entry.core_field("agent"))
            .and_then(|raw| serde_json::from_str::<String>(raw).ok());
        let view = Output {
            query: self,
            held,
            agent: agent.as_deref().unwrap_or("<you>"),
        };
        let packet = format!(".oah/tasks/{}/PACKET.md", self.name);
        let history = match history {
            Ok(history) => history,
            Err(kind) => {
                if lease.is_none()
                    && let Some(origin) = self.packet_origin(self.root, &packet)
                {
                    return view.write(origin, None, &Value::Null, None);
                }
                return view.write(unknown(format!("whether this task follows a design is unknown: the event log cannot be read ({kind})")),
                    Some("OAH_DESIGN_ORIGIN_UNKNOWN"), &Value::Null, None);
            }
        };
        let epoch = history
            .finished_inputs
            .as_ref()
            .unwrap_or(&history.epoch_inputs);
        let worktree = lease.map(LeaseStatusEntry::worktree);
        let root = self.select_root(match &worktree {
            Some(path) => std::str::from_utf8(path).ok(),
            None => epoch["worktree"].as_str(),
        });
        let mut record = match lease.map(|entry| &entry.record.design) {
            Some(DesignField::Invalid(field)) => {
                let code = String::from_utf8_lossy(&field.code);
                let hash = field
                    .preserved_document_sha256
                    .as_deref()
                    .map(String::from_utf8_lossy)
                    .or_else(|| document.sha256.as_deref().map(Into::into))
                    .expect("captured document");
                let spans: Vec<_> = field.spans.iter().map(|s| (s.start, s.len())).collect();
                return view.write(
                    ("invalid", format!("{code} document {hash} spans {spans:?}")),
                    Some("OAH_DESIGN_RECORD_INVALID"),
                    &Value::Null,
                    None,
                );
            }
            Some(DesignField::Valid { span }) => {
                let Some(record) = document
                    .raw
                    .and_then(|raw| raw.get(span.clone()))
                    .and_then(|raw| serde_json::from_slice(raw).ok())
                else {
                    return view.write(
                        unknown("the design binding cannot be decoded"),
                        None,
                        &Value::Null,
                        None,
                    );
                };
                record
            }
            Some(DesignField::Absent) => Value::Null,
            None => history.current_record.unwrap_or(Value::Null),
        };
        if let Some(problem) = history
            .problem
            .filter(|_| lease.is_some() || record.is_null())
        {
            return view.write(
                required(&problem),
                Some("OAH_DESIGN_ORIGIN_INVALID"),
                &Value::Null,
                None,
            );
        }
        let Ok(root) = root else {
            return view.write(
                unknown("the recorded worktree cannot be verified against this repository"),
                None,
                &record,
                None,
            );
        };
        if record.is_null() {
            let intent = lease.and_then(|entry| entry.intent_binding().ok().flatten());
            let source = intent
                .as_ref()
                .map_or(packet.as_str(), |binding| &binding.source);
            let origin = self.packet_origin(root, source).or_else(|| {
                (!history.origins.is_empty()).then(|| {
                    required(&format!(
                        "its events record a design ({})",
                        history.origins.join(", ")
                    ))
                })
            });
            let judgment = match origin {
                Some(origin) => origin,
                None if lease.is_some() || history.epoch.is_some() => {
                    ("unbound", "no design is bound to this task".into())
                }
                None => {
                    return Err((
                        1,
                        format!(
                            "OAH_LEASE_NOT_FOUND: task {} has never been leased and follows no design; link a design with oah packet new {} --design <project>/<design>",
                            self.name, self.name
                        ),
                    ));
                }
            };
            return view.write(judgment, None, &record, None);
        }
        if design_events::record(&mut record).is_err() {
            return view.write(
                unknown("the design binding cannot be decoded"),
                None,
                &Value::Null,
                None,
            );
        }
        if lease.is_some_and(|entry| entry.stale) {
            return view.write(
                (
                    "required",
                    "the task's execution lease expired; resume it before using design authority"
                        .into(),
                ),
                Some("OAH_DESIGN_CHANGED"),
                &record,
                None,
            );
        }
        let task: Task = serde_json::from_value(record.clone()).expect("validated design binding");
        if task.task_identity.task_id != self.name {
            return view.write(
                unknown("the design record names another task"),
                None,
                &record,
                None,
            );
        }
        if repo_identity(self.common_dir).as_deref()
            != Some(&task.task_identity.repo_common_identity)
        {
            return view.write(
                unknown("the design record cannot be verified against this repository"),
                None,
                &record,
                None,
            );
        }
        let inputs = if let Some(lease) = lease {
            let intent = lease.intent_binding().ok();
            let judgment = match intent {
                Some(Some(ref binding)) if plain_path(root, Path::new(&binding.source)) => {
                    binding.judgment(root)
                }
                Some(Some(_)) => {
                    return view.write(
                        unknown("the bound intent source is not a verified worktree path"),
                        None,
                        &record,
                        None,
                    );
                }
                Some(None) => explain_binding(None, root),
                None => None,
            };
            match judgment {
                Some(("current", _)) => (),
                Some((state, reason)) => {
                    return view.write(
                        (
                            "stale",
                            format!("the actual task intent is {state}: {reason}"),
                        ),
                        Some(INPUTS_CHANGED),
                        &record,
                        None,
                    );
                }
                None => {
                    return view.write(
                        unknown("the actual task intent cannot be checked (ValueError)"),
                        None,
                        &record,
                        None,
                    );
                }
            }
            let field = |name| {
                lease
                    .core_field(name)
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            };
            json!({"intent": field("intent"), "scope": field("scope"), "gates": field("gates")})
        } else {
            epoch.clone()
        };
        let basis = basis_digest(
            &task,
            inputs
                .get("intent")
                .filter(|item| !item.is_null())
                .unwrap_or(&json!({})),
            &inputs["scope"],
            &inputs["gates"],
        );
        let binding = &task.binding;
        match design_context::with_observed_context(
            self.env,
            root,
            self.state,
            &binding.project,
            &binding.design,
            |resolved, _, page, recovery, _| {
                let mut judgment = if recovery {
                    unknown("an interrupted design write is pending; run oah design recover")
                } else {
                    judge(
                        &task,
                        resolved,
                        matches!(page.state, "edited" | "foreign").then_some(page.path),
                    )
                };
                let mut code = recovery.then_some("OAH_DESIGN_RECOVERY_PENDING");
                if matches!(judgment.0, "current" | "needs-review")
                    && basis.as_ref() != Some(&task.basis)
                {
                    judgment = ("stale", "the task's intent, scope or gates are not the ones its design binding was made for".into());
                    code = Some(INPUTS_CHANGED);
                }
                view.write(judgment, code, &record, Some((resolved, page.state)))
            },
        ) {
            Ok(result) => result,
            Err(judgment) => view.write(judgment, None, &record, None),
        }
    }

    fn select_root<'a>(&'a self, worktree: Option<&'a str>) -> Result<&'a Path, ()> {
        let root = worktree
            .map(Path::new)
            .filter(|path| path.is_dir())
            .unwrap_or(self.root);
        if root != self.root
            && (!root.is_absolute()
                || verify_lease_worktree(self.env, root, self.common_dir).is_err())
        {
            return Err(());
        }
        Ok(root)
    }

    fn packet_origin(&self, root: &Path, source: &str) -> Option<Judgment> {
        if !plain_path(root, Path::new(source)) {
            return None;
        }
        if read_source(&root.join(source)).is_ok_and(|text| super::has_design_section(&text)) {
            return Some(required("its packet has a ## Design section"));
        }
        let object = format!("HEAD:{source}");
        let out = Git::new(self.env)
            .and_then(|git| git.run(root, &["cat-file", "blob", &object], 8 * 1024 * 1024))
            .ok()?;
        (out.status.success() && super::has_design_section(&String::from_utf8_lossy(&out.stdout)))
            .then(|| {
                required(&format!(
                    "the packet committed at HEAD ({source}) has a ## Design section"
                ))
            })
    }
}

const INPUTS_CHANGED: &str = "OAH_DESIGN_TASK_INPUTS_CHANGED";

struct Output<'a, 'q> {
    query: &'q Query<'a>,
    held: String,
    agent: &'q str,
}

impl Output<'_, '_> {
    fn write(
        &self,
        (state, reason): Judgment,
        code: Option<&str>,
        record: &Value,
        observed: Option<(&crate::design_records::ResolvedDesign<'_>, &str)>,
    ) -> ReadResult {
        let code = code.or(match state {
            "required" => Some("OAH_DESIGN_BINDING_REQUIRED"),
            "needs-review" => Some("OAH_DESIGN_NEEDS_REVIEW"),
            "stale" => Some("OAH_DESIGN_CONTEXT_STALE"),
            "invalid" => Some("OAH_DESIGN_BINDING_INVALID"),
            "edited" => Some("OAH_DESIGN_UNREGISTERED_EDIT"),
            "unknown" => Some("OAH_DESIGN_FRESHNESS_UNKNOWN"),
            "missing" => Some("OAH_DESIGN_NOT_FOUND"),
            _ => None,
        });
        let name = self.query.name;
        let readout = render_view(name, state, code, &reason, record, observed)
            .map_err(|error| (1, error.to_string()))?;
        let binding = &record["binding"];
        let text = |value: &Value, key| value[key].as_str().unwrap_or_default().to_owned();
        let next = self.next(state, code, binding, &readout.information["working"]);
        let bound = !record.is_null();
        let mut output = String::new();
        if self.query.json {
            #[derive(Serialize)]
            struct Public<'a> {
                task: &'a str,
                lease: &'a str,
                state: &'a str,
                code: Option<&'a str>,
                reason: &'a str,
                next: &'a str,
                instance: &'a Value,
                record: json_output::Ordered<'a>,
                delivered: bool,
                offered: bool,
                block: Option<&'a str>,
                plan: Option<&'a str>,
            }
            output = serde_json::to_string_pretty(&Public {
                task: name,
                lease: &self.held,
                state,
                code,
                reason: &reason,
                next: &next,
                instance: &record["task_identity"]["task_instance_id"],
                record: json_output::Ordered(&readout.information),
                delivered: false,
                offered: readout.block.is_some(),
                block: readout.block.as_deref(),
                plan: readout.plan.as_deref(),
            })
            .expect("serializable task view");
            output.push('\n');
        } else {
            let line = if bound {
                binding_line(binding)
            } else {
                "no design binding".into()
            };
            writeln!(
                output,
                "OAH_DESIGN_TASK task={name} state={state} {line} lease={}",
                self.held
            )
            .unwrap();
            if let Some((resolved, _)) = observed {
                let working = resolved.record.current();
                let accepted = resolved.record.accepted().map_or_else(
                    || "nothing accepted".into(),
                    |row| format!("accepted r{} {}", row.revision, row.digest),
                );
                writeln!(
                    output,
                    "{accepted}; working r{} {}",
                    working.revision, working.digest
                )
                .unwrap();
                if let Some(revision) = binding["revision"].as_u64() {
                    for info in resolved
                        .record
                        .chain()
                        .iter()
                        .rev()
                        .filter(|info| info.revision > revision.into())
                    {
                        writeln!(
                            output,
                            "  since r{revision}: r{} {}: {}",
                            info.revision, info.digest, info.reason
                        )
                        .unwrap();
                    }
                }
            }
            if let Some(carried) = record["carried"].as_array() {
                for item in carried {
                    writeln!(
                        output,
                        "carried r{} -> r{} by {} at {}: {}",
                        item["from"]["revision"],
                        item["to"]["revision"],
                        text(item, "actor"),
                        text(item, "at"),
                        text(item, "reason")
                    )
                    .unwrap();
                }
            }
            let ack = &record["draft_ack"];
            if !ack.is_null() {
                let working = &ack["viewed"]["working"];
                writeln!(
                    output,
                    "draft acknowledged r{} {} by {} at {}: {}",
                    working["revision"],
                    text(working, "digest"),
                    text(ack, "actor"),
                    text(ack, "at"),
                    text(ack, "reason")
                )
                .unwrap();
            }
            writeln!(output, "reason: {reason}").unwrap();
            if !matches!(state, "current" | "unbound") {
                writeln!(output, "next: {next}").unwrap();
            }
            if let Some(block) = readout.block {
                output.push_str(&block);
            } else if bound && let Some(plan) = readout.plan {
                writeln!(output, "OAH_DESIGN_CONTEXT_NOT_DELIVERED: {plan}").unwrap();
            }
        }
        Ok((
            if !self.query.check || matches!(state, "current" | "unbound") {
                0
            } else if state == "unknown" {
                69
            } else {
                1
            },
            output,
        ))
    }

    fn next(&self, state: &str, code: Option<&str>, binding: &Value, working: &Value) -> String {
        let name = self.query.name;
        let agent = self.agent;
        let start = format!("oah start --task {name} --agent {agent} --packet <packet>");
        match code {
            Some(INPUTS_CHANGED) => {
                return format!(
                    "the task's intent, scope or gates changed since its design was bound; bind them together again with {start} (earlier carries no longer apply)"
                );
            }
            Some("OAH_DESIGN_RECORD_INVALID") => {
                return format!(
                    "the stored design record is invalid evidence (its original bytes are kept); release the lease and start the task again with {start}"
                );
            }
            _ => (),
        }
        match state {
            "required" => format!("restore the packet's ## Design section (oah packet design {name}), commit it and bind it with {start}"),
            "needs-review" | "stale" => {
                let read = if state == "stale" { "the change" } else { "the newer draft" };
                let working = if working.is_null() { "--revision <N> --digest <digest>".into() } else {
                    format!("--revision {} --digest {}", working["revision"], working["digest"].as_str().expect("revision digest"))
                };
                format!("read {read} with oah design task {name}; if it does not change this task, record that with oah design carry {name} --agent {agent} {working} --reason \"<why it does not change {name}>\"; otherwise accept the revision, rewrite the packet's Design section with oah packet design {name}, raise the intent Revision if the requirements changed, commit, then {start}")
            }
            "invalid" => format!("restore the design records from git, or bind the right design with oah packet design {name} and oah start --packet"),
            "edited" => format!("register the page edit with oah design save {} {} --from-wiki --expect-revision <N> --expect-digest <digest> --reason <why> on the authority branch (then accept and carry or rebind), or delete the page and run oah design reconcile to discard it; in another worktree, restore the page with git checkout -- <page>", binding["project"].as_str().unwrap_or("<project>"), binding["design"].as_str().unwrap_or("<design>")),
            "missing" => format!("restore the design, or bind an existing one with oah packet design {name}"),
            "unknown" => "make the authority branch and the state folder readable (or run oah design recover when a write is pending), then retry".into(),
            _ => "nothing to do".into(),
        }
    }
}
