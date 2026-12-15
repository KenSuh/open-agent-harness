use super::wire::{MAX_DIGITS, quoted, valid_id};
use super::{
    AcceptanceInfo, Accepted, DesignError, DesignErrorKind, HistoryBudget, MAX_DIRECTORY_ENTRIES,
    Pointer, ProjectRecord, RevisionInfo,
};
use num_bigint::BigUint;
use std::collections::{BTreeMap, BTreeSet};

/// One read-only view over repository-relative POSIX paths. Bound acquisition
/// before allocating. Return `None` for absent files and an empty list for
/// absent directories. Preserve other failures in the adapter's error type.
pub trait RecordSource {
    type Error: From<DesignError>;

    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, Self::Error>;
    fn list_dir(&self, path: &str) -> Result<Vec<String>, Self::Error>;

    /// Check the entries of a history group before any of its contents are acquired.
    /// Sources without a separate entry table keep their sequential read behavior.
    fn preflight_batch(&self, _paths: &[String]) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Acquire a preflighted history group, returning one slot per path in input order.
    /// Absent paths count toward the read budget.
    #[doc(hidden)]
    fn read_history(
        &self,
        paths: &[String],
        budget: &mut HistoryBudget,
    ) -> Result<Vec<Option<Vec<u8>>>, Self::Error> {
        paths.iter().map(|path| budget.read(self, path)).collect()
    }
}

#[derive(Debug)]
pub struct DesignRecord<'a> {
    pub project: &'a ProjectRecord,
    pub pointer: Pointer,
    pub pointer_bytes: Vec<u8>,
    chain: Vec<RevisionInfo>,
    acceptances: Vec<AcceptanceInfo>,
    pub orphans: Vec<String>,
    pub numbers: BTreeSet<BigUint>,
    pub sequences: BTreeSet<BigUint>,
}

impl DesignRecord<'_> {
    /// Current first, following parent links, including nonconsecutive revisions.
    pub fn chain(&self) -> &[RevisionInfo] {
        &self.chain
    }

    pub fn current(&self) -> &RevisionInfo {
        &self.chain[0]
    }

    pub fn revision(&self, number: &BigUint) -> Option<&RevisionInfo> {
        let index = self
            .chain
            .binary_search_by(|item| number.cmp(&item.revision))
            .ok()?;
        self.chain.get(index)
    }

    /// Oldest first. The latest acceptance can lag the current draft.
    pub fn acceptances(&self) -> &[AcceptanceInfo] {
        &self.acceptances
    }

    pub fn accepted(&self) -> Option<&AcceptanceInfo> {
        self.acceptances.last()
    }

    pub fn status(&self) -> &'static str {
        if self
            .accepted()
            .is_some_and(|a| a.revision == self.current().revision)
        {
            "accepted"
        } else {
            "draft"
        }
    }
}

pub(super) fn verify_context_parts<S: RecordSource>(
    source: &S,
    record: &DesignRecord<'_>,
) -> Result<(), S::Error> {
    let current = record.current();
    let accepted = record
        .accepted()
        .and_then(|accepted| record.revision(&accepted.revision))
        .filter(|accepted| accepted.revision != current.revision);
    let mut budget = HistoryBudget::new();
    for info in accepted.into_iter().chain([current]) {
        let paths: Vec<_> = info
            .parts
            .keys()
            .map(|part| {
                format!(
                    ".oah/designs/{}/{}/revisions/r{}/{part}.md",
                    info.project, info.design, info.revision
                )
            })
            .collect();
        source.preflight_batch(&paths)?;
        let bytes = source.read_history(&paths, &mut budget)?;
        for ((path, expected), bytes) in paths.iter().zip(info.parts.values()).zip(bytes) {
            let bytes = bytes.ok_or_else(|| {
                DesignError::corrupt(path, "is missing, but its revision names it")
            })?;
            let matches = std::str::from_utf8(&bytes).is_ok_and(|text| {
                let text = text.strip_prefix('\u{feff}').unwrap_or(text);
                *expected == crate::intent::digest_of(text)
            });
            if !matches {
                return Err(DesignError::corrupt(
                    path,
                    "does not match the digest its revision recorded",
                )
                .into());
            }
        }
    }
    Ok(())
}

pub(crate) fn check_id(id: &str, what: &str) -> Result<(), DesignError> {
    check_id_with_limit(id, what, 40)
}

pub(crate) fn check_part(id: &str) -> Result<(), DesignError> {
    check_id_with_limit(id, "part", 32)
}

fn check_id_with_limit(id: &str, what: &str, limit: usize) -> Result<(), DesignError> {
    if !valid_id(id, limit) {
        return Err(DesignError::new(
            DesignErrorKind::InvalidId,
            "",
            format!(
                "{what} ID {}: use lowercase letters and digits joined by single hyphens, up to {limit} \
                 characters, such as academy-booking (not a Windows device name such as con or nul)",
                quoted(id)
            ),
        ));
    }
    Ok(())
}

pub(crate) fn checked_part(
    path: &str,
    bytes: Option<Vec<u8>>,
    expected: &str,
) -> Result<String, DesignError> {
    let bytes =
        bytes.ok_or_else(|| DesignError::corrupt(path, "is missing, but its revision names it"))?;
    super::pages::normal(&bytes)
        .filter(|text| crate::intent::digest_of(text) == expected)
        .ok_or_else(|| {
            DesignError::corrupt(path, "does not match the digest its revision recorded")
        })
}

pub(crate) fn read_texts<S: RecordSource>(
    source: &S,
    info: &RevisionInfo,
    budget: &mut HistoryBudget,
) -> Result<BTreeMap<String, String>, S::Error> {
    let paths: Vec<_> = info
        .parts
        .keys()
        .map(|part| {
            format!(
                ".oah/designs/{}/{}/revisions/r{}/{part}.md",
                info.project, info.design, info.revision
            )
        })
        .collect();
    source.preflight_batch(&paths)?;
    let bytes = source.read_history(&paths, budget)?;
    info.parts
        .iter()
        .zip(paths.iter().zip(bytes))
        .map(|((name, digest), (path, bytes))| {
            Ok((name.clone(), checked_part(path, bytes, digest)?))
        })
        .collect()
}

pub(crate) fn project_record_path(project: &str) -> String {
    format!(".oah/designs/{project}/project.json")
}

pub(crate) fn pointer_path(project: &str, design: &str) -> String {
    format!(".oah/designs/{project}/{design}/design.json")
}

pub fn load_project<S: RecordSource>(source: &S, project: &str) -> Result<ProjectRecord, S::Error> {
    check_id(project, "project")?;
    let path = project_record_path(project);
    let data = source.read(&path)?.ok_or_else(|| {
        DesignError::new(
            DesignErrorKind::NotFound,
            &path,
            format!(
                "there is no design project {project}; register it with `oah design project add \
                 {project} --title <title>`, or list projects with `oah design status`"
            ),
        )
    })?;
    Ok(ProjectRecord::decode(&data, &path, project)?)
}

pub fn load_design<'a, S: RecordSource>(
    source: &S,
    project: &'a ProjectRecord,
    design: &str,
) -> Result<DesignRecord<'a>, S::Error> {
    let pid = &project.id;
    check_id(pid, "project")?;
    check_id(design, "design")?;
    let root = format!(".oah/designs/{pid}/{design}");
    let path = pointer_path(pid, design);
    let mut reads = Reads {
        source,
        budget: HistoryBudget::new(),
    };
    let pointer_bytes = reads.budget.read(source, &path)?.ok_or_else(|| DesignError::new(
        DesignErrorKind::NotFound, &path,
        format!("project {pid} has no design {design}; create it with `oah design new {pid} {design} \
                 --title <title> --file <file>`, or list designs with `oah design status {pid}`"),
    ))?;
    let pointer = Pointer::decode(&pointer_bytes, &path)?;
    if pointer.project != *pid || pointer.design != design {
        return Err(DesignError::corrupt(
            &path,
            format!("it names {}/{}", pointer.project, pointer.design),
        )
        .into());
    }
    if pointer.uid != project.uid {
        return Err(
            DesignError::corrupt(&path, "its project uid differs from project.json").into(),
        );
    }

    let revisions = format!("{root}/revisions");
    let numbers = reads.numbers(&revisions, |name| name.strip_prefix('r'))?;
    let chain = reads.revision_chain(&pointer, &revisions, &numbers)?;
    if chain[0].digest != pointer.current.digest {
        return Err(DesignError::corrupt(
            &path,
            "its current digest differs from the current manifest",
        )
        .into());
    }

    let acceptances = format!("{root}/acceptances");
    let sequences = reads.numbers(&acceptances, |name| {
        name.strip_prefix('a')?.strip_suffix(".json")
    })?;
    let mut record = DesignRecord {
        project,
        pointer,
        pointer_bytes,
        chain,
        numbers,
        sequences,
        acceptances: Vec::new(),
        orphans: Vec::new(),
    };
    if let Some(accepted) = &record.pointer.accepted {
        record.acceptances = reads.acceptance_chain(&record, accepted, &acceptances)?;
        if !record
            .accepted()
            .is_some_and(|a| a.revision == accepted.revision && a.digest == accepted.digest)
        {
            return Err(DesignError::corrupt(
                &path,
                "its accepted revision differs from the latest acceptance",
            )
            .into());
        }
    }
    for n in &record.numbers {
        if record.revision(n).is_none() {
            record.orphans.push(format!("{revisions}/r{n}"));
        }
    }
    for n in &record.sequences {
        if record
            .acceptances
            .binary_search_by(|a| a.sequence.cmp(n))
            .is_err()
        {
            record.orphans.push(format!("{acceptances}/a{n}.json"));
        }
    }
    Ok(record)
}

type Batch = BTreeMap<String, Option<Vec<u8>>>;

struct Reads<'a, S> {
    source: &'a S,
    budget: HistoryBudget,
}

impl<S: RecordSource> Reads<'_, S> {
    fn revision_chain(
        &mut self,
        pointer: &Pointer,
        revisions: &str,
        numbers: &BTreeSet<BigUint>,
    ) -> Result<Vec<RevisionInfo>, S::Error> {
        let manifest_path = |n: &BigUint| format!("{revisions}/r{n}/revision.json");
        let mut manifests = self.batch(numbers.iter().map(manifest_path))?;
        let mut chain = Vec::new();
        let mut expected = Some((&pointer.current.revision, &pointer.current.manifest));
        while let Some((number, manifest)) = expected {
            let rel = manifest_path(number);
            let raw = self.named(&mut manifests, &rel, "is missing, but the history names it")?;
            let info = RevisionInfo::decode(&raw, &rel)?;
            if info.project != pointer.project
                || info.design != pointer.design
                || info.uid != pointer.uid
                || info.revision != *number
            {
                return Err(DesignError::corrupt(
                    &rel,
                    "it names another project, design, uid or revision",
                )
                .into());
            }
            if info.manifest != *manifest {
                return Err(DesignError::corrupt(
                    &rel,
                    "its manifest digest differs from the one its child or the pointer recorded",
                )
                .into());
            }
            chain.push(info);
            expected = chain
                .last()
                .and_then(|r| r.parent.as_ref())
                .map(|p| (&p.revision, &p.manifest));
        }
        Ok(chain)
    }

    fn acceptance_chain(
        &mut self,
        record: &DesignRecord<'_>,
        accepted: &Accepted,
        acceptances: &str,
    ) -> Result<Vec<AcceptanceInfo>, S::Error> {
        let acceptance_path = |n: &BigUint| format!("{acceptances}/a{n}.json");
        let mut history: Vec<AcceptanceInfo> = Vec::new();
        let mut records = self.batch(record.sequences.iter().map(acceptance_path))?;
        let mut expected = Some((&accepted.sequence, &accepted.record));
        while let Some((sequence, digest)) = expected {
            let rel = acceptance_path(sequence);
            let raw = self.named(
                &mut records,
                &rel,
                "is missing, but the acceptance history names it",
            )?;
            let item = AcceptanceInfo::decode(&raw, &rel)?;
            if item.project != record.pointer.project
                || item.design != record.pointer.design
                || item.uid != record.pointer.uid
                || item.sequence != *sequence
            {
                return Err(DesignError::corrupt(
                    &rel,
                    "it names another project, design, uid or sequence",
                )
                .into());
            }
            if item.record != *digest {
                return Err(DesignError::corrupt(
                    &rel,
                    "its record digest differs from the one recorded after it",
                )
                .into());
            }
            if !record
                .revision(&item.revision)
                .is_some_and(|r| r.digest == item.digest && r.manifest == item.manifest)
            {
                return Err(DesignError::corrupt(
                    &rel,
                    format!(
                        "it accepts revision {}, which this history does not hold",
                        item.revision
                    ),
                )
                .into());
            }
            if history.last().is_some_and(|a| item.revision >= a.revision) {
                return Err(DesignError::corrupt(
                    &rel,
                    "acceptances must move to higher revisions",
                )
                .into());
            }
            history.push(item);
            expected = history
                .last()
                .and_then(|a| a.previous.as_ref())
                .map(|p| (&p.sequence, &p.record));
        }
        history.reverse();
        Ok(history)
    }

    fn numbers(
        &mut self,
        dir: &str,
        digits: fn(&str) -> Option<&str>,
    ) -> Result<BTreeSet<BigUint>, S::Error> {
        let names = self.source.list_dir(dir)?;
        if names.len() > MAX_DIRECTORY_ENTRIES {
            return Err(DesignError::limit(dir, "too many design directory entries").into());
        }
        let mut result = BTreeSet::new();
        for name in names {
            self.budget.charge(dir, name.len())?;
            if let Some(n) = digits(&name).and_then(entry_number) {
                result.insert(n);
            }
        }
        Ok(result)
    }

    fn batch(&mut self, paths: impl Iterator<Item = String>) -> Result<Batch, S::Error> {
        let paths: Vec<_> = paths.collect();
        self.source.preflight_batch(&paths)?;
        let data = self.source.read_history(&paths, &mut self.budget)?;
        Ok(paths.into_iter().zip(data).collect())
    }

    fn named(
        &mut self,
        records: &mut Batch,
        path: &str,
        missing: &str,
    ) -> Result<Vec<u8>, S::Error> {
        let raw = match records.remove(path) {
            Some(raw) => raw,
            None => self.budget.read(self.source, path)?,
        };
        Ok(raw.ok_or_else(|| DesignError::corrupt(path, missing))?)
    }
}

pub(crate) fn entry_number(digits: &str) -> Option<BigUint> {
    if digits.is_empty() || digits.starts_with('0') || digits.len() > 4 * MAX_DIGITS {
        return None;
    }
    let ascii: String = digits.chars().map(decimal_digit).collect::<Option<_>>()?;
    if ascii.len() > MAX_DIGITS {
        return None;
    }
    ascii.parse().ok().filter(|n| *n != BigUint::ZERO)
}

// Unicode 16.0 decimal zeroes (CPython 3.14 unicodedata.decimal). Superscripts
// pass str.isdigit() but fail int(), so only decimal runs produce a number.
fn decimal_digit(ch: char) -> Option<char> {
    const ZEROES: &[u32] = &[
        0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66,
        0xde6, 0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
        0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
        0xff10, 0x104a0, 0x10d30, 0x10d40, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450,
        0x114d0, 0x11650, 0x116c0, 0x116d0, 0x116da, 0x11730, 0x118e0, 0x11950, 0x11bf0, 0x11c50,
        0x11d50, 0x11da0, 0x11f50, 0x16130, 0x16a60, 0x16ac0, 0x16b50, 0x16d70, 0x1ccf0, 0x1d7ce,
        0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0, 0x1e4f0, 0x1e5f1, 0x1e950, 0x1fbf0,
    ];
    let n = u32::from(ch);
    let index = ZEROES.partition_point(|&z| z <= n).checked_sub(1)?;
    char::from_digit(n - ZEROES[index], 10)
}
