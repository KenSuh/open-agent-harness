pub(super) mod baseline;

use std::cmp::Ordering;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use num_bigint::BigUint;
use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::value::RawValue;

use crate::fsx::LockOptions;
use crate::intent::{self, Intent};
use crate::packet_check;
use crate::packet_design::PacketDesign;
use crate::paths::{Env, Project};
use crate::scope;

use super::{
    LeaseDocumentV1, LeaseStatusEntry, LeaseWriteError, design_status, json, mutation,
    read_lease_document, release, renew, status_render, transaction,
};
use baseline::Git;
use renew::{Event, StoredLease, next_generation, paths, raw_value, utf8};
use transaction::Publication;

#[derive(Debug)]
pub struct LeaseStart<'a> {
    pub task: &'a str,
    pub agent: &'a str,
    pub note: &'a str,
    pub ttl_hours: f64,
    pub scope: &'a [String],
    pub gates: &'a [String],
    pub packet: Option<&'a str>,
    pub draft_revision: Option<i64>,
    pub draft_digest: Option<&'a str>,
    pub draft_reason: Option<&'a str>,
    pub json: bool,
}

#[derive(Debug)]
pub struct StartedLease {
    pub root: PathBuf,
    pub output: String,
    pub warnings: Vec<String>,
}

pub fn start_lease(env: &Env, request: LeaseStart<'_>) -> Result<StartedLease, LeaseWriteError> {
    let env = intent::read::read_only_env(env);
    let project = mutation::locate_writer_project(&env)?;
    let packet = request.packet.filter(|path| !path.is_empty());
    if request.scope.is_empty() && packet.is_none() {
        return Err(LeaseWriteError::new(
            "OAH_USAGE",
            "oah start needs --scope PATH (repeat for more, or 'repo') or --packet PATH",
        ));
    }
    let git = Git::new(&env)?;
    let head = git.head(&project.root)?;
    let branch = git.branch(&project.root)?;
    let gates = paths::gates(&project.root, env.cwd(), request.gates)?;
    let draft_given = request.draft_revision.is_some()
        || request.draft_digest.is_some()
        || request.draft_reason.is_some();
    if packet.is_none() && draft_given {
        return Err(LeaseWriteError::new(
            "OAH_USAGE",
            "--draft-revision, --draft-digest and --draft-reason need --packet",
        ));
    }
    let mut warnings = Vec::new();
    let mut scopes = Vec::new();
    let bound = packet
        .map(|path| {
            BoundPacket::read(
                path,
                &request,
                &project,
                env.cwd(),
                &mut scopes,
                &mut warnings,
            )
        })
        .transpose()?;
    scopes.extend_from_slice(request.scope);
    let scope = paths::scope(&project.root, &scopes)?;
    let draft = design_status::start_draft(&request)?;
    mutation::validate_names(request.task, request.agent)?;
    let ttl = renew::renewal_duration(request.ttl_hours)?;
    if scope.is_empty() {
        return Err(LeaseWriteError::new(
            "OAH_SCOPE_EMPTY",
            "a lease needs at least one scope entry",
        ));
    }

    let context = StartContext {
        project: &project,
        request,
        bound,
        scope,
        gates,
        draft,
        git,
        ttl,
        branch,
        head,
    };
    let mut started = None;
    let mut prune_at = None;
    transaction::transact_steps(
        &project,
        &env,
        LockOptions::default(),
        true,
        None,
        |document| {
            let now = match &prune_at {
                Some(now) => now,
                None => prune_at.insert(mutation::timestamp(SystemTime::now())?),
            };
            if let Some(expired) = prune_one(&document, now)? {
                return Ok::<_, LeaseWriteError>(ControlFlow::Continue(expired));
            }
            let (publication, output) = context.prepare(&env, &document, &mut warnings)?;
            started = Some(output);
            Ok(ControlFlow::Break(Some(publication)))
        },
        |_| Ok(()),
    )?;
    Ok(StartedLease {
        root: project.root,
        output: started.expect("published start"),
        warnings,
    })
}

struct BoundPacket {
    source: String,
    intent: Intent,
    wire: Box<RawValue>,
    design: Option<PacketDesign>,
}

impl BoundPacket {
    fn read(
        raw: &str,
        request: &LeaseStart<'_>,
        project: &Project,
        cwd: &Path,
        scope: &mut Vec<String>,
        warnings: &mut Vec<String>,
    ) -> Result<Self, LeaseWriteError> {
        let (path, source) = packet_source(raw, &project.root, cwd)?;
        let result = packet_check::check_file(&path, Some(request.task), true);
        #[cfg(windows)]
        let result = {
            let mut result = result;
            if let Some(problem) = result.problems.first_mut() {
                let native_path = paths::lexical_path(&path).display().to_string();
                let joined = path.display().to_string();
                problem.message = problem.message.replacen(&joined, &native_path, 1);
            }
            result
        };
        let mut errors = result
            .problems
            .iter()
            .filter(|problem| problem.level == "error");
        if let Some(first) = errors.next() {
            let rest = errors.map(ToString::to_string).collect::<Vec<_>>();
            let more = if rest.is_empty() {
                String::new()
            } else {
                format!(" Also: {}.", rest.join("; "))
            };
            let fix = if first.code == "OAH_INTENT_SOURCE_MISSING" {
                format!("Create it with: oah packet new {}", request.task)
            } else {
                format!(
                    "Fix the packet, run oah packet check {}, then run oah start again.",
                    request.task
                )
            };
            return Err(LeaseWriteError::new(
                first.code,
                format!("{}.{more} {fix}", first.message),
            ));
        }
        if result.scope.is_empty() && !request.scope.iter().any(|item| item == "repo") {
            return Err(LeaseWriteError::new(
                "OAH_SCOPE_EMPTY",
                format!(
                    "the packet's ## Scope lists no paths. List the paths this task may write in {source}, or pass --scope repo to lease the whole repository"
                ),
            ));
        }
        warnings.extend(
            result
                .problems
                .iter()
                .filter(|problem| problem.level == "warning")
                .map(ToString::to_string),
        );
        scope.extend(result.scope);
        let intent = result
            .intent
            .expect("packet without errors has an accepted intent");
        let revision =
            RawValue::from_string(intent.revision.to_string()).expect("decimal intent revision");
        let wire = raw_value(
            &[
                ("source", raw_value(&source)),
                ("id", raw_value(&intent.id)),
                ("revision", revision),
                ("digest", raw_value(&intent.digest)),
                ("acs", raw_value(&intent.acs().collect::<Vec<_>>())),
            ]
            .into_iter()
            .collect::<Event>(),
        );
        Ok(Self {
            source,
            intent,
            wire,
            design: result.design,
        })
    }

    fn action(&self, old: Option<&str>) -> Result<Rebind, LeaseWriteError> {
        let Some(old) = old.filter(|raw| *raw != "null") else {
            return Ok(Rebind::Bound);
        };
        let unavailable = || {
            LeaseWriteError::new(
                "OAH_STATE_UNSUPPORTED",
                "the stored intent cannot be represented",
            )
        };
        let old = LeaseStatusEntry::decode_intent(old).ok_or_else(unavailable)?;
        let proposed = &self.intent;
        if old.id != proposed.id {
            return Err(LeaseWriteError::new(
                "OAH_INTENT_ID_CHANGED",
                format!(
                    "this lease is bound to Intent-ID {}, and the packet says {}. Keep the ID: a changed goal raises Revision of {}",
                    old.id, proposed.id, old.id
                ),
            ));
        }
        let previous = old
            .revision_decimal
            .parse::<BigUint>()
            .map_err(|_| unavailable())?;
        match proposed.revision.cmp(&previous) {
            Ordering::Greater => Ok(Rebind::Rebound),
            Ordering::Less => Err(LeaseWriteError::new(
                "OAH_INTENT_REVISION_INVALID",
                format!(
                    "the packet is revision {}, lower than the bound revision {previous}; revisions only go up",
                    proposed.revision
                ),
            )),
            Ordering::Equal
                if self.source == old.source
                    && proposed.digest == old.digest
                    && proposed.acs().eq(old.acs.iter().map(String::as_str)) =>
            {
                Ok(Rebind::Unchanged)
            }
            Ordering::Equal => Err(LeaseWriteError::new(
                "OAH_INTENT_REVISION_REQUIRED",
                format!(
                    "the intent changed but is still revision {previous}. Set Revision: {}, then Status: accepted again once you approve it",
                    &previous + 1_u32
                ),
            )),
        }
    }

    fn label(&self) -> String {
        format!(
            "intent={}@r{} {}",
            self.intent.id, self.intent.revision, self.intent.digest
        )
    }
}

#[derive(Clone, Copy)]
enum Rebind {
    Bound,
    Rebound,
    Unchanged,
}

fn packet_source(raw: &str, root: &Path, cwd: &Path) -> Result<(PathBuf, String), LeaseWriteError> {
    let invalid = || {
        LeaseWriteError::new(
            "OAH_INTENT_SOURCE_INVALID",
            format!(
                "{raw} is outside this repository; keep the packet in the repository, such as .oah/tasks/<task>/PACKET.md (oah packet new <task>)"
            ),
        )
    };
    let path = cwd.join(raw);
    let base = paths::resolve(root).map_err(|_| invalid())?;
    let resolved = paths::resolve(&path).map_err(|_| invalid())?;
    let relative = paths::relative_to(&resolved, &base).ok_or_else(invalid)?;
    let lexical = paths::lexical_path(&path);
    let spelling = [root, base.as_path()]
        .into_iter()
        .find_map(|base| paths::relative_to(&lexical, base))
        .filter(|name| paths::resolve(&root.join(name)).is_ok_and(|actual| actual == resolved))
        .unwrap_or(relative);
    let source = paths::posix(spelling)?;
    let source = if source.is_empty() {
        ".".to_owned()
    } else {
        source
    };
    Ok((path, source))
}

struct StartContext<'a> {
    project: &'a Project,
    request: LeaseStart<'a>,
    bound: Option<BoundPacket>,
    scope: Vec<String>,
    gates: Vec<String>,
    draft: Option<design_status::StartDraft<'a>>,
    git: Git<'a>,
    ttl: Duration,
    branch: Option<String>,
    head: Option<String>,
}

impl StartContext<'_> {
    fn prepare(
        &self,
        env: &Env,
        document: &LeaseDocumentV1<'_>,
        warnings: &mut Vec<String>,
    ) -> Result<(Publication<Event>, String), LeaseWriteError> {
        let scope_words: Vec<_> = self.scope.iter().map(String::as_str).collect();
        let raw = document_text(document);
        for record in &document.records {
            let other = StoredLease { raw, record };
            if record.task == self.request.task.as_bytes() {
                if other.text("agent") != self.request.agent.as_bytes() {
                    return Err(LeaseWriteError::new(
                        "OAH_LEASE_CONFLICT",
                        other.describe()?,
                    ));
                }
                return match &self.bound {
                    Some(bound) => self.rebind(env, document, &other, bound, warnings),
                    None => Err(LeaseWriteError::new(
                        "OAH_LEASE_EXISTS",
                        format!(
                            "task {} already has your lease; use oah renew",
                            self.request.task
                        ),
                    )),
                };
            }
            let other_scope = other.strings("scope")?;
            let other_words: Vec<_> = other_scope.iter().map(String::as_str).collect();
            if scope::overlaps(&scope_words, &other_words) {
                return Err(LeaseWriteError::new(
                    "OAH_LEASE_CONFLICT",
                    format!(
                        "scope {} overlaps {}",
                        self.scope.join(", "),
                        other.describe()?
                    ),
                ));
            }
        }
        self.fresh(env, document, warnings)
    }

    fn design(
        &self,
        env: &Env,
        locked: Option<&StoredLease<'_, '_>>,
        gates: &[String],
    ) -> Result<design_status::StartDesign, LeaseWriteError> {
        let default = format!(".oah/tasks/{}/PACKET.md", self.request.task);
        let source = self
            .bound
            .as_ref()
            .map_or(default.as_str(), |bound| &bound.source);
        let section = self.bound.as_ref().and_then(|bound| bound.design.as_ref());
        let worktree_section = self.bound.is_none()
            && intent::read_source(&self.project.root.join(source))
                .is_ok_and(|packet| design_status::has_design_section(&packet));
        let head_section = section.is_none()
            && self
                .git
                .committed_design(&self.project.root, self.head.as_deref(), source)?;
        design_status::for_start(
            env,
            design_status::StartInputs {
                project: self.project,
                task: self.request.task,
                agent: self.request.agent,
                source,
                section,
                worktree_section,
                head_section,
                locked,
                scope: &self.scope,
                gates,
                intent: self.bound.as_ref().map(|bound| bound.wire.as_ref()),
                draft: self.draft.as_ref(),
                head: self.head.as_deref(),
            },
        )
    }

    fn fresh(
        &self,
        env: &Env,
        document: &LeaseDocumentV1<'_>,
        warnings: &mut Vec<String>,
    ) -> Result<(Publication<Event>, String), LeaseWriteError> {
        let mut design = self.design(env, None, &self.gates)?;
        let dirty = self
            .git
            .baseline(&self.project.root, self.head.as_deref(), &self.scope)?;
        let now = SystemTime::now();
        let expiry = mutation::timestamp(now + self.ttl)?;
        let id = mutation::transaction_id()?[..16].to_owned();
        let root = self.project.root.to_str().ok_or_else(|| {
            LeaseWriteError::new(
                "OAH_STATE_UNSUPPORTED",
                "the worktree path is not Unicode text",
            )
        })?;
        let mut event = event("lease_started", self.request.task, self.request.agent, &id)?;
        event.extend([
            ("scope", raw_value(&self.scope)),
            ("note", raw_value(self.request.note)),
            ("expires_at", raw_value(&expiry)),
            ("worktree", raw_value(root)),
            ("branch", raw_value(&self.branch)),
            ("gates", raw_value(&self.gates)),
            ("generation", raw_value(&1)),
        ]);
        if let Some(bound) = &self.bound {
            event.insert("intent", bound.wire.clone());
        }
        let mut record = event.clone();
        for name in ["ts", "event", "transaction_id", "lease_id"] {
            record.remove(name);
        }
        record.extend([
            ("id", raw_value(&id)),
            ("head_at_start", raw_value(&self.head)),
            ("created_at", raw_value(&mutation::timestamp(now)?)),
            ("dirty_at_start", raw_value(&dirty)),
        ]);
        if let Some(value) = design.record() {
            record.insert("design", value.to_owned());
        }
        design.event(&mut event);
        mutation::check_design_preservation(document)?;
        let state = append_lease(document, raw_value(&record).get());
        let mut line = format!(
            "OAH_LEASE_STARTED task={} agent={} scope={} expires={expiry}",
            self.request.task,
            self.request.agent,
            self.scope.join(",")
        );
        if let Some(bound) = &self.bound {
            line.push(' ');
            line.push_str(&bound.label());
        }
        self.finish(state, event, line, design, warnings)
    }

    fn rebind(
        &self,
        env: &Env,
        document: &LeaseDocumentV1<'_>,
        lease: &StoredLease<'_, '_>,
        bound: &BoundPacket,
        warnings: &mut Vec<String>,
    ) -> Result<(Publication<Event>, String), LeaseWriteError> {
        let now = SystemTime::now();
        if lease.expired_at(&mutation::timestamp(now)?)? {
            return Err(LeaseWriteError::new(
                "OAH_LEASE_EXPIRED",
                format!(
                    "the lease for {} expired at {}; start a new one",
                    self.request.task,
                    utf8(&lease.text("expires_at"))?
                ),
            ));
        }
        let old = lease.value("intent");
        let action = bound.action(old)?;
        renew::check_conflicts(document, lease, &self.scope)?;
        let explicit_gates = !self.request.gates.is_empty();
        let gates = if explicit_gates {
            self.gates.clone()
        } else {
            lease.strings("gates")?
        };
        let mut design = self.design(env, Some(lease), &gates)?;
        mutation::check_design_preservation(document)?;
        let expiry = mutation::timestamp(SystemTime::now() + self.ttl)?;
        let generation = next_generation(lease.value("generation").unwrap_or("0"));
        let mut fields = vec![
            ("expires_at", raw_value(&expiry)),
            ("generation", generation.clone()),
            ("scope", raw_value(&self.scope)),
            ("intent", bound.wire.clone()),
        ];
        if explicit_gates {
            fields.push(("gates", raw_value(&gates)));
        }
        if let Some(value) = design.record() {
            fields.push(("design", value.to_owned()));
        }
        let state = lease.update_fields(fields)?;
        let (name, word) = match action {
            Rebind::Bound => ("intent_bound", "OAH_INTENT_BOUND"),
            Rebind::Rebound => ("intent_rebound", "OAH_INTENT_REBOUND"),
            Rebind::Unchanged => ("lease_renewed", "OAH_INTENT_UNCHANGED"),
        };
        let mut event = event(
            name,
            self.request.task,
            self.request.agent,
            utf8(&lease.text("id"))?,
        )?;
        event.extend([
            ("scope", raw_value(&self.scope)),
            ("expires_at", raw_value(&expiry)),
            ("gates", raw_value(&gates)),
            ("intent", bound.wire.clone()),
            ("generation", generation),
        ]);
        if matches!(action, Rebind::Rebound) {
            let canonical =
                LeaseStatusEntry::decode_intent(old.expect("rebound has an old binding"))
                    .expect("binding checked");
            event.insert(
                "old_intent",
                raw_value(&Event::from([
                    ("source", raw_value(&canonical.source)),
                    ("id", raw_value(&canonical.id)),
                    ("revision", raw_slice(canonical.revision_decimal)),
                    ("digest", raw_value(&canonical.digest)),
                    ("acs", raw_value(&canonical.acs)),
                ])),
            );
        }
        design.event(&mut event);
        let line = format!(
            "{word} task={} {} expires={expiry}",
            self.request.task,
            bound.label()
        );
        self.finish(state, event, line, design, warnings)
    }

    fn finish(
        &self,
        state: Vec<u8>,
        event: Event,
        mut line: String,
        design: design_status::StartDesign,
        warnings: &mut Vec<String>,
    ) -> Result<(Publication<Event>, String), LeaseWriteError> {
        mutation::check_state_size(state.len())?;
        let doc = read_lease_document(Some(&state)).map_err(transaction::Error::Document)?;
        let record = doc
            .records
            .iter()
            .find(|record| record.task == self.request.task.as_bytes())
            .expect("lease in the publication");
        if design.context().is_some() && !matches!(record.design, super::DesignField::Valid { .. })
        {
            return Err(LeaseWriteError::new(
                "OAH_DESIGN_RECORD_INVALID",
                "the prepared design record could not be read back by the lease reader",
            ));
        }
        let output = if self.request.json {
            public_json(
                StoredLease {
                    record,
                    raw: document_text(&doc),
                },
                design.context(),
            )?
        } else {
            design.add_readout(&mut line, self.request.task);
            status_render::status_line(line, cfg!(windows))
        };
        warnings.extend(design.warnings);
        Ok((Publication { state, event }, output))
    }
}

fn event(name: &str, task: &str, agent: &str, id: &str) -> Result<Event, LeaseWriteError> {
    Ok(Event::from([
        ("ts", raw_value(&mutation::timestamp(SystemTime::now())?)),
        ("event", raw_value(name)),
        ("task", raw_value(task)),
        ("agent", raw_value(agent)),
        ("lease_id", raw_value(id)),
        ("transaction_id", raw_value(&mutation::transaction_id()?)),
    ]))
}

fn prune_one(
    document: &LeaseDocumentV1<'_>,
    now: &str,
) -> Result<Option<Publication<Event>>, LeaseWriteError> {
    let raw = document_text(document);
    for (index, record) in document.records.iter().enumerate() {
        let lease = StoredLease { record, raw };
        if !lease.expired_at(now)? {
            continue;
        }
        mutation::check_design_preservation(document)?;
        let mut event = event(
            "lease_expired",
            utf8(&record.task)?,
            utf8(&lease.text("agent"))?,
            utf8(&lease.text("id"))?,
        )?;
        event.insert(
            "scope",
            raw_slice(lease.value("scope").expect("validated scope")),
        );
        event.insert(
            "expires_at",
            raw_slice(lease.value("expires_at").expect("validated expiration")),
        );
        lease.record_design(&mut event)?;
        let state = release::without_lease(document, raw.as_bytes(), index);
        mutation::check_state_size(state.len())?;
        return Ok(Some(Publication { state, event }));
    }
    Ok(None)
}

fn document_text<'raw>(document: &LeaseDocumentV1<'raw>) -> &'raw str {
    std::str::from_utf8(document.raw.unwrap_or_default()).expect("validated lease document")
}

fn append_lease(document: &LeaseDocumentV1<'_>, record: &str) -> Vec<u8> {
    let raw = document_text(document);
    if raw.is_empty() {
        return format!("{{\"leases\": [{record}], \"version\": 1}}\n").into_bytes();
    }
    let mut state = raw.to_owned();
    if let Some(last) = document.records.last() {
        state.insert_str(last.span.end, &format!(",\n    {record}"));
    } else {
        let outer = json::object(raw).expect("validated lease envelope");
        let leases = outer
            .members
            .iter()
            .find(|member| member.name.as_ref() == b"leases")
            .expect("validated leases member");
        state.insert_str(leases.value.span.start + 1, record);
    }
    status_render::status_line(state.trim_ascii().to_owned(), false).into_bytes()
}

fn raw_slice(raw: &str) -> Box<RawValue> {
    RawValue::from_string(raw.to_owned()).expect("validated lease field")
}

fn public_json(
    lease: StoredLease<'_, '_>,
    design_context: Option<&RawValue>,
) -> Result<String, LeaseWriteError> {
    struct PublicLease<'a, 'raw> {
        lease: StoredLease<'a, 'raw>,
        design_context: Option<&'a RawValue>,
    }
    impl Serialize for PublicLease<'_, '_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(None)?;
            for name in [
                "id",
                "task",
                "agent",
                "scope",
                "note",
                "worktree",
                "branch",
                "head_at_start",
                "created_at",
                "expires_at",
                "gates",
                "intent",
                "design",
            ] {
                let field = self.lease.value(name).filter(|value| *value != "null");
                let value = match (name, field) {
                    ("intent" | "design", None) => continue,
                    ("gates", None) => "[]",
                    (_, value) => value.unwrap_or("null"),
                };
                map.serialize_entry(name, &raw_slice(value))?;
            }
            if let Some(context) = self.design_context {
                map.serialize_entry("design_context", context)?;
            }
            map.end()
        }
    }
    let unsupported = || {
        LeaseWriteError::new(
            "OAH_STATE_UNSUPPORTED",
            "the lease cannot be represented as public JSON",
        )
    };
    let json = status_render::StatusJson::from_value(&PublicLease {
        lease,
        design_context,
    })
    .ok_or_else(unsupported)?;
    let mut data = Vec::new();
    json.write(&mut data, cfg!(windows))
        .map_err(|_| unsupported())?;
    String::from_utf8(data).map_err(|_| unsupported())
}
