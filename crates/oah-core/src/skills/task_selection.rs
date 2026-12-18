pub(crate) mod context;

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::task_needs::{INVALID_CODE, NEEDS_BYTES, NeedsInvalid, TaskBasis, TaskSkillNeedV1};
use crate::design_records::valid_digest;
use crate::fsx::{
    FileLock, FsxErrorKind, LockOptions, RegularOpenError, links, open_regular, publish_new,
    write_atomic,
};
use crate::lease_document::source_decode_reason;
use crate::paths::{Env, Project};
use crate::review::json::{canonical, record_bytes, sha256_hex};
use crate::review::{license::EligibilityStatus, record::ReviewStatus, store::Store};

const RECORD_LIMIT: usize = 1 << 20;
const REVIEWS_LIMIT: usize = 16;

#[derive(Debug)]
pub struct SelectionError {
    environment: bool,
    diagnostic: String,
}

impl SelectionError {
    pub fn is_environment(&self) -> bool {
        self.environment
    }

    pub(super) fn refused(diagnostic: impl Into<String>) -> Self {
        Self {
            environment: false,
            diagnostic: diagnostic.into(),
        }
    }

    pub(super) fn environment(diagnostic: impl fmt::Display) -> Self {
        Self {
            environment: true,
            diagnostic: diagnostic.to_string(),
        }
    }

    pub(super) fn invalid(reason: &str, detail: impl fmt::Display) -> Self {
        Self::refused(format!("{INVALID_CODE}({reason}): {detail}"))
    }

    fn usage(detail: impl fmt::Display) -> Self {
        Self::refused(format!("OAH_SKILLS_USAGE: {detail}"))
    }

    fn io(error: impl fmt::Display) -> Self {
        Self::environment(format!(
            "OAH_SKILLS_IO: {error}. Check permissions and free disk space, then retry."
        ))
    }

    fn corrupt(path: &Path, detail: &str) -> Self {
        Self::environment(format!(
            "OAH_SKILL_STATE_CORRUPT: {}: {detail}",
            path.display()
        ))
    }
}

impl fmt::Display for SelectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.diagnostic)
    }
}

impl From<NeedsInvalid> for SelectionError {
    fn from(error: NeedsInvalid) -> Self {
        Self::refused(error.to_string())
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Lease {
    id: String,
    generation: u64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSkillSelectionV1 {
    version: u8,
    need_id: String,
    packet_digest: String,
    intent_digest: String,
    lease: Lease,
    review_ids: Vec<String>,
    selected_by: String,
    policy_digest: String,
    id: String,
}

impl TaskSkillSelectionV1 {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn need_id(&self) -> &str {
        &self.need_id
    }

    pub fn review_ids(&self) -> &[String] {
        &self.review_ids
    }

    pub fn write_output(&self, state: &Path, path: &Path) -> Result<(), SelectionError> {
        let directory =
            crate::lease_document::resolve_with_missing(state).map_err(SelectionError::io)?;
        let destination =
            crate::lease_document::resolve_with_missing(path).map_err(SelectionError::io)?;
        if crate::lease_document::relative_path(&destination, &directory).is_some() {
            return Err(SelectionError::usage(
                "--out must be outside the OAH state directory",
            ));
        }
        let mut bytes = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
        self.serialize(&mut serde_json::Serializer::with_formatter(
            &mut bytes, formatter,
        ))
        .expect("selection is serializable");
        bytes.push(b'\n');
        create_parent(path)?;
        write_atomic(path, &bytes).map_err(SelectionError::io)?;
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SelectionStatus {
    Stored,
    Unchanged,
}

pub fn design_bound(basis: &TaskBasis<'_>, item: &TaskSkillNeedV1) -> bool {
    basis.bound || basis.design.is_some() || !item.as_value()["design"].is_null()
}

pub fn select(
    state: &Path,
    item: &TaskSkillNeedV1,
    review_ids: &[String],
    basis: &TaskBasis<'_>,
) -> Result<(SelectionStatus, TaskSkillSelectionV1), SelectionError> {
    if design_bound(basis, item) {
        return Err(SelectionError::invalid(
            "design-bound",
            "this task follows its accepted design: link the skill in the design's coverage and accept it; a task selection never stands in for design acceptance",
        ));
    }
    let item = item.as_value();
    if item["task"] != basis.task
        || item["packet"]["source_digest"] != basis.source_digest()
        || item["packet"]["intent"] != *basis.intent
    {
        return Err(SelectionError::invalid(
            "stale",
            "the need was verified against different task inputs",
        ));
    }
    if !unique_reviews(review_ids) {
        return Err(SelectionError::invalid(
            "malformed",
            format!("select 1 to {REVIEWS_LIMIT} different reviews"),
        ));
    }
    let skills = state.join("skills");
    let reviews = Store::new(&skills);
    for id in review_ids {
        let review = reviews
            .clone_review(id)
            .map_err(SelectionError::environment)?
            .filter(|review| review.status == ReviewStatus::Reviewed)
            .ok_or_else(|| {
                SelectionError::invalid(
                    "malformed",
                    format!("{id} is not a stored, reviewed skill"),
                )
            })?;
        let refusal = if review.license.eligibility != EligibilityStatus::Eligible {
            Some((
                "license",
                "its license is not eligible under the policy; it cannot be selected",
            ))
        } else if review.frontmatter.model_invocable == Some(false) {
            Some((
                "user-only",
                "the skill is for explicit use only and is never delivered",
            ))
        } else if review.screening.marker_collision {
            Some(("marker", "its text has a line starting with <!-- oah"))
        } else {
            None
        };
        if let Some((reason, detail)) = refusal {
            return Err(SelectionError::refused(format!(
                "OAH_SKILL_NOT_DELIVERABLE({reason}): {id}: {detail}"
            )));
        }
    }

    let mut record = TaskSkillSelectionV1 {
        version: 1,
        need_id: field(item, "id").into(),
        packet_digest: field(&item["packet"], "source_digest").into(),
        intent_digest: field(basis.intent, "digest").into(),
        lease: Lease {
            id: basis.lease.0.into(),
            generation: basis.lease.1,
        },
        review_ids: review_ids.to_vec(),
        selected_by: "lead".into(),
        policy_digest: field(item, "policy_digest").into(),
        id: String::new(),
    };
    let mut data = serde_json::to_value(&record).expect("selection is serializable");
    record.id = content_id(&mut data).expect("selection is an object");
    data["id"] = json!(record.id);

    let folder = folder(state)?;
    let index_path = folder.join("index.json");
    create_parent(&index_path)?;
    let _lock =
        FileLock::acquire(&index_path, LockOptions::default()).map_err(SelectionError::io)?;
    let mut index = index(&folder)?;
    let path = record_path(&folder, &record.id);
    let stored = match publish_new(&path, record_bytes(&data).as_bytes()) {
        Ok(_) => true,
        Err(error) if error.kind() == FsxErrorKind::Exists => {
            if load_record(&folder, &record.id)?.is_none() {
                return Err(SelectionError::corrupt(
                    &path,
                    "the selection disappeared; retry",
                ));
            }
            false
        }
        Err(error) => return Err(SelectionError::io(error)),
    };
    if index.get(record.need_id()) != Some(&record.id) {
        index.insert(record.need_id.clone(), record.id.clone());
        let bytes = record_bytes(&json!({"version": 1, "needs": index}));
        if bytes.len() > RECORD_LIMIT {
            return Err(SelectionError::corrupt(
                &index_path,
                "the selection index exceeds its size limit",
            ));
        }
        write_atomic(&index_path, bytes.as_bytes()).map_err(SelectionError::io)?;
    }
    let status = if stored {
        SelectionStatus::Stored
    } else {
        SelectionStatus::Unchanged
    };
    Ok((status, record))
}

pub fn selection_for(
    state: &Path,
    item: &TaskSkillNeedV1,
    lease_id: &str,
) -> Result<Option<TaskSkillSelectionV1>, SelectionError> {
    let item = item.as_value();
    Ok(indexed_record(state, field(item, "id"))?.filter(|record| {
        item["packet"]["source_digest"] == record.packet_digest
            && item["packet"]["intent"]["digest"] == record.intent_digest
            && item["policy_digest"] == record.policy_digest
            && record.lease.id == lease_id
    }))
}

pub fn still_selected(
    state: &Path,
    need_id: &str,
    review_id: &str,
    lease_id: &str,
) -> Result<bool, SelectionError> {
    Ok(indexed_record(state, need_id)?.is_some_and(|record| {
        record.lease.id == lease_id && record.review_ids.iter().any(|id| id == review_id)
    }))
}

fn indexed_record(
    state: &Path,
    need_id: &str,
) -> Result<Option<TaskSkillSelectionV1>, SelectionError> {
    let folder = folder(state)?;
    let Some(id) = index(&folder)?.remove(need_id) else {
        return Ok(None);
    };
    Ok(load_record(&folder, &id)?.filter(|record| record.need_id == need_id))
}

pub(crate) fn has_indexed_selections(state: &Path) -> Result<bool, SelectionError> {
    Ok(!index(&folder(state)?)?.is_empty())
}

pub(crate) fn has_matching_selection(
    state: &Path,
    packet_digest: &str,
    intent_digest: &str,
    policy_digest: &str,
    lease_id: &str,
) -> Result<bool, SelectionError> {
    let folder = folder(state)?;
    for id in index(&folder)?.values() {
        if load_record(&folder, id)?.is_some_and(|record| {
            record.packet_digest == packet_digest
                && record.intent_digest == intent_digest
                && record.policy_digest == policy_digest
                && record.lease.id == lease_id
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn field<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().expect("field of a verified need")
}

fn unique_reviews(ids: &[String]) -> bool {
    (1..=REVIEWS_LIMIT).contains(&ids.len())
        && ids.iter().collect::<HashSet<_>>().len() == ids.len()
}

fn folder(state: &Path) -> Result<PathBuf, SelectionError> {
    let skills = state.join("skills");
    let selections = skills.join("task-selections");
    for path in [&skills, &selections] {
        match links::inspect(path) {
            Ok(links::Entry::Missing | links::Entry::Directory) => {}
            Ok(_) => {
                return Err(SelectionError::corrupt(
                    path,
                    "is not an ordinary directory",
                ));
            }
            Err(error) => return Err(SelectionError::io(error)),
        }
    }
    Ok(selections)
}

fn index(folder: &Path) -> Result<BTreeMap<String, String>, SelectionError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Index {
        version: u8,
        needs: BTreeMap<String, String>,
    }
    let path = folder.join("index.json");
    let Some(value) = stored_json(&path)? else {
        return Ok(BTreeMap::new());
    };
    let record: Index = serde_json::from_value(value)
        .ok()
        .filter(|record: &Index| record.version == 1)
        .ok_or_else(|| SelectionError::corrupt(&path, "is not a version 1 task need index"))?;
    if record
        .needs
        .iter()
        .any(|(need, id)| !valid_digest(need) || !valid_digest(id))
    {
        return Err(SelectionError::corrupt(
            &path,
            "task need index entries must be need and record digests",
        ));
    }
    Ok(record.needs)
}

fn record_path(folder: &Path, id: &str) -> PathBuf {
    folder.join(format!("{}.json", &id[7..]))
}

fn load_record(folder: &Path, id: &str) -> Result<Option<TaskSkillSelectionV1>, SelectionError> {
    let path = record_path(folder, id);
    let Some(mut data) = stored_json(&path)? else {
        return Ok(None);
    };
    if data["id"] != id || content_id(&mut data).as_deref() != Some(id) {
        return Err(SelectionError::corrupt(
            &path,
            "does not match its own digest (changed after it was stored)",
        ));
    }
    data["id"] = json!(id);
    let record: TaskSkillSelectionV1 = serde_json::from_value(data)
        .ok()
        .filter(|record: &TaskSkillSelectionV1| {
            record.version == 1
                && record.selected_by == "lead"
                && !record.lease.id.is_empty()
                && [
                    &record.need_id,
                    &record.packet_digest,
                    &record.intent_digest,
                    &record.policy_digest,
                ]
                .into_iter()
                .chain(&record.review_ids)
                .all(|id| valid_digest(id))
                && unique_reviews(&record.review_ids)
        })
        .ok_or_else(|| SelectionError::corrupt(&path, "is not a version 1 task skill selection"))?;
    Ok(Some(record))
}

fn stored_json(path: &Path) -> Result<Option<Value>, SelectionError> {
    let invalid = |detail| SelectionError::corrupt(path, detail);
    let Some(bytes) = read_regular(path, RECORD_LIMIT).map_err(|error| match error.kind() {
        io::ErrorKind::InvalidData => invalid("is not a bounded regular state file"),
        _ => SelectionError::io(error),
    })?
    else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid("is not UTF-8"))?;
    if let Some(reason) = source_decode_reason(text) {
        return Err(invalid(&reason));
    }
    serde_json::from_str(text)
        .map(Some)
        .map_err(|_| invalid("is not valid JSON"))
}

fn content_id(data: &mut Value) -> Option<String> {
    data.as_object_mut()?.remove("id");
    Some(digest(data))
}

fn digest(data: &Value) -> String {
    format!("sha256:{}", sha256_hex(canonical(data).as_bytes()))
}

fn create_parent(path: &Path) -> Result<(), SelectionError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(SelectionError::io)?;
    }
    Ok(())
}

pub(super) fn read_regular(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} is not a regular file of at most {limit} bytes",
                path.display()
            ),
        )
    };
    let (file, meta) = match open_regular(path) {
        Ok(open) => open,
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error))
            if error.kind() == io::ErrorKind::NotFound =>
        {
            return Ok(None);
        }
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error)) => return Err(error),
    };
    if meta.len() > limit as u64 {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid());
    }
    Ok(Some(bytes))
}

pub fn select_file(
    env: &Env,
    project: &Project,
    state: &Path,
    needs_path: &Path,
    need_id: Option<&str>,
    review_ids: &[String],
    now: &str,
) -> Result<(String, SelectionStatus, TaskSkillSelectionV1), SelectionError> {
    let policy = context::policy(&project.root)?;
    let malformed = || {
        SelectionError::invalid(
            "malformed",
            format!(
                "{} is not a needs file from oah skills find --task",
                needs_path.display()
            ),
        )
    };
    let raw = fs::canonicalize(needs_path)
        .and_then(|path| read_regular(&path, NEEDS_BYTES))
        .ok()
        .flatten()
        .ok_or_else(malformed)?;
    let data: Value = serde_json::from_slice(&raw).map_err(|_| malformed())?;
    let task = data["task"]
        .as_str()
        .ok_or_else(|| SelectionError::invalid("malformed", "the needs file names no task"))?;
    context::with_basis(env, project, state, task, now, |basis| {
        let needs = super::task_needs::parse_needs(&raw, basis, &policy)?;
        let need = if let Some(id) = need_id {
            needs
                .iter()
                .find(|need| need.as_value()["id"] == id)
                .ok_or_else(|| {
                    SelectionError::usage(format!("{id} is not a need in {}", needs_path.display()))
                })?
        } else if let [need] = needs.as_slice() {
            need
        } else {
            return Err(SelectionError::usage(
                "the file holds several needs; name one with --need ID",
            ));
        };
        let (status, record) = select(state, need, review_ids, basis)?;
        if status == SelectionStatus::Stored {
            crate::app::skill_plugin_meta::record_selected_reviews(env, &project.root, review_ids);
        }
        Ok((task.into(), status, record))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::task_needs::{NeedOptions, PLATFORM, need};

    #[test]
    fn readers_follow_current_index_under_the_same_lease() {
        let state = tempfile::tempdir().unwrap();
        let home = state.path();
        let policy = digest(&json!("test policy"));
        let intent = json!({"id": "fixture", "revision": 1, "digest": digest(&json!("fixture"))});
        let axes = BTreeMap::from([("initial", ("implementation", "normal"))]);
        let mut basis = TaskBasis {
            task: "fixture",
            text: "<!-- OAH_INTENT:BEGIN -->\nfixture\n<!-- OAH_INTENT:END -->\n",
            intent: &intent,
            scope: &["src"],
            axes: &axes,
            lease: ("fixture-lease", 3),
            design: None,
            platform: PLATFORM,
            bound: false,
        };
        let item = need(&basis, "initial", &policy, NeedOptions::default()).unwrap();
        let need_id = field(item.as_value(), "id");
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../conformance/v0.4.0/review/record-mit-reviewed/expect.json"
        ))
        .unwrap();
        let keep = |description| {
            let mut review = fixture["ok"].clone();
            review["frontmatter"]["description"] = json!(description);
            let id = content_id(&mut review).unwrap();
            review["id"] = json!(id);
            let path = home.join(format!("skills/reviews/{}/{}.json", &id[7..9], &id[7..]));
            create_parent(&path).unwrap();
            publish_new(&path, record_bytes(&review).as_bytes()).unwrap();
            id
        };
        let first = keep("Example one");
        let second = keep("Example two");
        let ids = std::slice::from_ref(&first);
        assert!(selection_for(home, &item, basis.lease.0).unwrap().is_none());
        let (status, original) = select(home, &item, ids, &basis).unwrap();
        assert_eq!(status, SelectionStatus::Stored);
        assert_eq!(
            select(home, &item, ids, &basis).unwrap().0,
            SelectionStatus::Unchanged
        );
        assert_eq!(
            selection_for(home, &item, basis.lease.0)
                .unwrap()
                .unwrap()
                .id(),
            original.id()
        );
        assert!(still_selected(home, need_id, &first, basis.lease.0).unwrap());
        assert!(!still_selected(home, need_id, &first, "another-lease").unwrap());

        basis.lease.1 += 1;
        assert_eq!(
            selection_for(home, &item, basis.lease.0)
                .unwrap()
                .unwrap()
                .id(),
            original.id()
        );
        let (_, replacement) = select(home, &item, std::slice::from_ref(&second), &basis).unwrap();
        assert_ne!(original.id(), replacement.id());
        assert!(!still_selected(home, need_id, &first, basis.lease.0).unwrap());
        assert!(still_selected(home, need_id, &second, basis.lease.0).unwrap());
        assert!(
            selection_for(home, &item, "another-lease")
                .unwrap()
                .is_none()
        );
        let folder = folder(home).unwrap();
        assert!(record_path(&folder, original.id()).is_file());
        write_atomic(&record_path(&folder, replacement.id()), b"{}\n").unwrap();
        assert!(
            selection_for(home, &item, basis.lease.0)
                .unwrap_err()
                .to_string()
                .starts_with("OAH_SKILL_STATE_CORRUPT:")
        );
    }
}
