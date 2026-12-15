use std::cell::OnceCell;
use std::path::Path;

use caseless::default_case_fold_str as casefold;
use num_bigint::BigUint;
use serde::{Serialize, Serializer};
use serde_json::{Value, json, value::RawValue};

use super::{
    DOCUMENT_LIMIT, Task, canonical_digest, design_context, design_events, digest, optional,
};
use crate::design_records::{
    AcceptanceInfo, DesignReadError, DesignRecord, DesignSource, RecordSource, RevisionInfo,
    WorktreeError, WorktreeReader, load_design, load_project, pages,
};
use crate::fsx::Fingerprint;
use crate::intent::read::read_only_env;
use crate::lease_document::{
    DesignField, LeaseDocumentV1, LeaseRecordV1, LeaseWriteError,
    renew::{StoredLease, utf8},
    start::baseline::Git,
    validation,
};
use crate::paths::Env;
use crate::{Coded, wiki};

const REGISTRY: &str = ".oah/designs/";
const README: &str = ".oah/designs/README.md";
const TEMPLATE: &[u8] =
    include_bytes!("../../../../../src/oah/templates/design/registry-readme.md");
const DESIGN_ERROR: &str = "does not verify (DesignError)";
const GIT_ERROR: &str = "does not verify (ValueError)";
const NO_PAGE_BASELINE: &str = "no reliable start baseline or not an oah project page";

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct DesignOutputReport {
    pub version: u8,
    pub verified: Vec<VerifiedDesignOutput>,
    pub ordinary: Vec<OrdinaryDesignOutput>,
    pub baseline_digest: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct VerifiedDesignOutput {
    pub path: String,
    pub sha256: String,
    pub bytes: usize,
    pub kind: &'static str,
    pub project_uid: String,
    #[serde(serialize_with = "revision_json")]
    pub revision: Option<BigUint>,
    pub proof_digest: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct OrdinaryDesignOutput {
    pub path: String,
    pub reason: &'static str,
}

fn revision_json<S: Serializer>(
    revision: &Option<BigUint>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    revision
        .as_ref()
        .map(|n| RawValue::from_string(n.to_string()))
        .transpose()
        .map_err(serde::ser::Error::custom)?
        .serialize(serializer)
}

/// Recompute finish's Design output report from a captured lease and its registered worktree.
/// The caller verifies worktree identity and Design freshness separately. This takes no locks
/// and can also run with the finish transaction's lock already held. Unbound leases return None.
pub fn lease_design_outputs(
    env: &Env,
    state: &Path,
    document: &LeaseDocumentV1<'_>,
    lease: &LeaseRecordV1<'_>,
    changed: &[String],
) -> Result<Option<DesignOutputReport>, LeaseWriteError> {
    let invalid = || {
        LeaseWriteError::new(
            "OAH_DESIGN_RECORD_INVALID",
            "the Design binding cannot be read from the captured lease",
        )
    };
    if !document
        .records
        .iter()
        .any(|record| std::ptr::eq(record, lease))
    {
        return Err(invalid());
    }
    match lease.design {
        DesignField::Absent => return Ok(None),
        DesignField::Invalid(_) => return Err(invalid()),
        DesignField::Valid { .. } => {}
    }
    let lease = StoredLease {
        record: lease,
        raw: utf8(document.raw.ok_or_else(invalid)?)?,
    };
    let task: Task =
        serde_json::from_str(lease.value("design").ok_or_else(invalid)?).map_err(|_| invalid())?;
    let worktree = lease.text("worktree");
    let root = Path::new(utf8(&worktree)?);
    if !root.is_absolute() {
        return Err(LeaseWriteError::new(
            "OAH_LEASE_WORKTREE_INVALID",
            "the recorded worktree is not absolute",
        ));
    }
    let raw = optional(root, ".oah/config.toml", DOCUMENT_LIMIT).map_err(|_| {
        LeaseWriteError::new(
            "OAH_CONFIG_INVALID",
            "the repository wiki settings cannot be read",
        )
    })?;
    let wiki = wiki::configured_dir(root, raw.unwrap_or_default())
        .map_err(|err| LeaseWriteError::new(err.code(), err.message()))?;
    let reader = WorktreeReader::new(root, Some(&wiki))
        .map_err(|err| LeaseWriteError::new(err.code(), err.message()))?;

    let id = lease.text("id");
    let history = design_events::read(state, &lease.record.task).ok();
    let baseline = history
        .as_ref()
        .filter(|history| {
            history.problem.is_none()
                && history
                    .epoch
                    .as_ref()
                    .and_then(Value::as_str)
                    .map(str::as_bytes)
                    == Some(id.as_ref())
        })
        .and_then(|history| history.output_baseline.as_ref())
        .filter(|baseline| {
            baseline
                .as_object()
                .is_some_and(|fields| !fields.is_empty())
        });
    let start_head: Option<String> =
        serde_json::from_str(lease.value("head_at_start").unwrap_or("null"))
            .map_err(|_| invalid())?;
    let binding = &task.binding;
    let bound_baseline = baseline.filter(|baseline| {
        baseline["version"].as_u64() == Some(1)
            && baseline["project"] == binding.project
            && baseline["design"] == binding.design
            && baseline["project_uid"] == binding.uid
            && baseline["wiki_dir"] == wiki
            && baseline
                .get("head_at_start")
                .is_some_and(|head| start_head.as_ref().map_or(head.is_null(), |id| head == id))
    });
    let mut report = DesignOutputReport {
        version: 1,
        verified: Vec::new(),
        ordinary: Vec::new(),
        baseline_digest: baseline.cloned().map(canonical_digest),
    };

    let project = &binding.project;
    let design = &binding.design;
    let prefix = format!("{REGISTRY}{project}/{design}/");
    let project_json = format!("{REGISTRY}{project}/project.json");
    let wiki_prefix = if wiki == "." {
        String::new()
    } else {
        format!("{wiki}/")
    };
    let pages_prefix = format!("{wiki_prefix}designs/");
    let project_page = format!("{pages_prefix}{project}.md");
    let design_page = format!("{pages_prefix}{project}/{project}--{design}.md");
    let folded_pages = casefold(&pages_prefix);
    let wiki_index = casefold(&format!("{wiki_prefix}index.md"));
    let wiki_log = casefold(&format!("{wiki_prefix}log.md"));
    let loaded_project = OnceCell::new();
    let loaded_record = OnceCell::new();
    let chain = || -> Verified<&DesignRecord<'_>> {
        loaded_record
            .get_or_init(|| {
                let project = loaded_project
                    .get_or_init(|| load_project(&reader, project).map_err(worktree_error))
                    .as_ref()
                    .map_err(|reason| *reason)?;
                if project.uid != binding.uid {
                    return Err(DESIGN_ERROR);
                }
                load_design(&reader, project, design).map_err(worktree_error)
            })
            .as_ref()
            .map_err(|reason| *reason)
    };
    let git_env = read_only_env(env);
    let git = OnceCell::new();

    for path in changed {
        let folded = casefold(&path.replace('\\', "/"));
        if !folded.starts_with(REGISTRY)
            && !folded.starts_with(&folded_pages)
            && folded != wiki_index
            && folded != wiki_log
        {
            continue;
        }
        let in_registry = path.starts_with(REGISTRY);
        let in_pages = path.starts_with(&pages_prefix);
        if !in_registry && !in_pages && (path.ends_with("/index.md") || path.ends_with("/log.md")) {
            continue;
        }
        let data = if in_pages && (!in_registry || path == &project_page || path == &design_page) {
            reader.read_page(path).ok().flatten()
        } else if in_registry {
            reader.read(path).ok().flatten()
        } else {
            optional(root, path, crate::design_records::MAX_RECORD_BYTES)
                .ok()
                .flatten()
        };
        let result = (|| {
            let data = data.as_deref().ok_or("deleted or not a regular file")?;
            let classification = match path.as_str() {
                README if crlf_as_lf(data).eq(crlf_as_lf(TEMPLATE)) => ("registry-readme", None),
                README => return Err("not A's template"),
                value if value == project_json => {
                    return Err("project.json always needs explicit scope");
                }
                value if value.starts_with(&prefix) => {
                    let record = chain()?;
                    let name = &path[prefix.len()..];
                    let (kind, revision) = verify_record(&reader, record, path, name, data)?;
                    if kind != "pointer" {
                        if bound_baseline.is_none() {
                            return Err(GIT_ERROR);
                        }
                        if let Some(head) = start_head.as_deref() {
                            let git = git
                                .get_or_init(|| Git::new(&git_env))
                                .as_ref()
                                .map_err(|_| GIT_ERROR)?;
                            verify_history(git, root, head, path, data)?;
                        }
                    }
                    (kind, revision)
                }
                value if value == design_page => (
                    "design-page",
                    Some(verify_design_page(&reader, chain()?, data)?),
                ),
                value if value == project_page => {
                    verify_project_page(&reader, chain()?, bound_baseline, data)?;
                    ("project-page", None)
                }
                _ => return Err("an output of another project or design"),
            };
            Ok((classification, data))
        })();
        match result {
            Ok(((kind, revision), data)) => {
                let sha256 = Fingerprint::of(data).to_hex();
                let proof_digest = canonical_digest(json!({
                    "path": path, "kind": kind, "sha256": sha256, "binding": binding
                }));
                report.verified.push(VerifiedDesignOutput {
                    path: path.clone(),
                    sha256,
                    bytes: data.len(),
                    kind,
                    project_uid: binding.uid.clone(),
                    revision,
                    proof_digest,
                });
            }
            Err(reason) => report.ordinary.push(OrdinaryDesignOutput {
                path: path.clone(),
                reason,
            }),
        }
    }
    Ok(Some(report))
}

type Verified<T> = Result<T, &'static str>;

fn crlf_as_lf(data: &[u8]) -> impl Iterator<Item = u8> {
    data.iter()
        .enumerate()
        .filter_map(|(i, &byte)| (byte != b'\r' || data.get(i + 1) != Some(&b'\n')).then_some(byte))
}

fn worktree_error(error: WorktreeError) -> &'static str {
    match error {
        WorktreeError::Busy(_) => "does not verify (WikiError)",
        _ => DESIGN_ERROR,
    }
}

fn read_error(error: DesignReadError) -> &'static str {
    match error {
        DesignReadError::Worktree(error) => worktree_error(error),
        _ => DESIGN_ERROR,
    }
}

fn number(text: &str, prefix: char) -> Option<BigUint> {
    let digits = text.strip_prefix(prefix)?;
    if digits.starts_with('0') || digits.len() > 4300 || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    BigUint::parse_bytes(digits.as_bytes(), 10)
}

fn verify_record(
    reader: &WorktreeReader,
    record: &DesignRecord<'_>,
    path: &str,
    name: &str,
    data: &[u8],
) -> Verified<(&'static str, Option<BigUint>)> {
    if name == "design.json" {
        return (data == record.pointer_bytes)
            .then_some(("pointer", None))
            .ok_or(DESIGN_ERROR);
    }
    let parts: Vec<_> = name.split('/').collect();
    match parts.as_slice() {
        ["revisions", folder, file] if let Some(revision) = number(folder, 'r') => {
            let info = record
                .revision(&revision)
                .ok_or("a revision that is not on the verified chain")?;
            let kind = if *file == "revision.json" {
                let candidate = RevisionInfo::decode(data, path).map_err(|_| DESIGN_ERROR)?;
                if candidate.manifest != info.manifest {
                    return Err(DESIGN_ERROR);
                }
                "manifest"
            } else if let Some(part) = file
                .strip_suffix(".md")
                .filter(|part| info.parts.contains_key(*part))
            {
                if !pages::normal(data)
                    .is_some_and(|text| digest(text.as_bytes()) == info.parts[part])
                {
                    return Err(DESIGN_ERROR);
                }
                for name in pages::part_order(info).filter(|name| *name != part) {
                    design_context::part_text(DesignSource::Worktree(reader), info, name)
                        .map_err(read_error)?;
                }
                "part"
            } else {
                return Err("a file the revision does not name");
            };
            Ok((kind, Some(revision)))
        }
        ["acceptances", file]
            if let Some(sequence) = file
                .strip_suffix(".json")
                .and_then(|stem| number(stem, 'a')) =>
        {
            let index = record
                .acceptances()
                .binary_search_by(|item| item.sequence.cmp(&sequence))
                .map_err(|_| "an acceptance that is not on the verified chain")?;
            let candidate = AcceptanceInfo::decode(data, path).map_err(|_| DESIGN_ERROR)?;
            if candidate.record != record.acceptances()[index].record {
                return Err(DESIGN_ERROR);
            }
            Ok(("acceptance", None))
        }
        _ => Err("an unknown design record name"),
    }
}

fn verify_history(git: &Git<'_>, root: &Path, head: &str, path: &str, data: &[u8]) -> Verified<()> {
    let is_oid = |value: &str| {
        matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
    };
    if !is_oid(head) {
        return Err(GIT_ERROR);
    }
    let read = |args: &[&str], limit| {
        let out = git.run(root, args, limit).map_err(|_| GIT_ERROR)?;
        out.status.success().then_some(out.stdout).ok_or(GIT_ERROR)
    };
    let listing = read(
        &["ls-tree", "-z", "--full-tree", head, "--", path][..],
        64 * 1024,
    )?;
    if listing.is_empty() {
        return Ok(());
    }
    let line = std::str::from_utf8(&listing)
        .ok()
        .and_then(|line| line.strip_suffix('\0'))
        .ok_or(GIT_ERROR)?;
    let (header, name) = line.split_once('\t').ok_or(GIT_ERROR)?;
    let (mode, oid) = header.split_once(" blob ").ok_or(GIT_ERROR)?;
    if name != path || !matches!(mode, "100644" | "100755") || !is_oid(oid) {
        return Err(GIT_ERROR);
    }
    let before = read(
        &["cat-file", "blob", oid][..],
        crate::design_records::MAX_RECORD_BYTES,
    )?;
    if before != data {
        return Err("an existing historical record changed");
    }
    Ok(())
}

fn verify_design_page(
    reader: &WorktreeReader,
    record: &DesignRecord<'_>,
    data: &[u8],
) -> Verified<BigUint> {
    for info in record.chain() {
        let rendered = pages::render_design_page(record.project, info, |name| {
            design_context::part_text(DesignSource::Worktree(reader), info, name)
        })
        .map_err(read_error)?;
        if rendered.as_bytes() == data {
            return Ok(info.revision.clone());
        }
    }
    Err("not the page oah renders for any verified revision")
}

fn verify_project_page(
    reader: &WorktreeReader,
    record: &DesignRecord<'_>,
    baseline: Option<&Value>,
    data: &[u8],
) -> Verified<()> {
    let (state, tail, eol) = pages::read_project_page(data);
    let before = baseline
        .filter(|baseline| baseline["reliable"] == true && state == "marked")
        .map(|baseline| &baseline["project_page"])
        .ok_or(NO_PAGE_BASELINE)?;
    match before["state"].as_str() {
        Some("missing") if !tail.is_empty() => {
            return Err("a new project page with user text below its end marker");
        }
        Some("missing")
            if before["sha256"].is_null()
                && before["tail_bytes"].as_u64() == Some(0)
                && before["tail_sha256"] == Fingerprint::of(b"").to_hex()
                && before["eol"] == "\n" => {}
        Some("marked")
            if before["sha256"]
                .as_str()
                .and_then(Fingerprint::from_hex)
                .is_some() =>
        {
            if before["tail_sha256"] != Fingerprint::of(tail).to_hex()
                || before["tail_bytes"].as_u64() != Some(tail.len() as u64)
                || before["eol"] != eol
            {
                return Err("the user's notes below the end marker changed");
            }
        }
        _ => return Err(NO_PAGE_BASELINE),
    }
    let project = record.project;
    let mut rows = Vec::new();
    for design in reader
        .list_dir(&format!("{REGISTRY}{}", project.id))
        .map_err(worktree_error)?
    {
        if !validation::design_id(design.as_bytes()) {
            continue;
        }
        let sibling;
        let listed = if design == record.pointer.design {
            record
        } else {
            let path = format!("{REGISTRY}{}/{design}/design.json", project.id);
            if reader.read(&path).map_err(worktree_error)?.is_none() {
                continue;
            }
            sibling = load_design(reader, project, &design).map_err(worktree_error)?;
            &sibling
        };
        let current = listed.current();
        let previous = listed
            .accepted()
            .and_then(|accepted| listed.revision(&accepted.revision))
            .filter(|accepted| accepted.revision != current.revision);
        for info in [current].into_iter().chain(previous) {
            for name in pages::part_order(info) {
                design_context::part_text(DesignSource::Worktree(reader), info, name)
                    .map_err(read_error)?;
            }
        }
        rows.push(pages::list_line(listed));
    }
    (data == pages::render_project_page(project, &rows, tail, eol))
        .then_some(())
        .ok_or("not the list oah builds from the verified records")
}
