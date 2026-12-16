use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{DispatchBinding, SelectionError, dispatch_binding};
use crate::Coded;
use crate::intent;
use crate::lease_document::{path_to_posix, relative_path, resolve_with_missing};
use crate::packet_design::{self, PacketDesign};
use crate::skills::task_needs::INVALID_CODE;

pub(in crate::skills) struct DispatchPacket {
    pub(in crate::skills) packet: Packet,
    pub(in crate::skills) saved_source: Option<String>,
}

impl DispatchPacket {
    pub(in crate::skills) fn load(
        root: &Path,
        state: &Path,
        task: &str,
        lease_source: &str,
    ) -> Result<Self, SelectionError> {
        let saved = dispatch_binding(state, task)?;
        let dispatch_source = saved
            .as_ref()
            .map_or(lease_source, |saved| saved.source.as_str());
        let packet = Packet::read(root, dispatch_source)?;
        if let Some(saved) = &saved {
            packet.check_source(saved, task)?;
        }
        Ok(Self {
            packet,
            saved_source: saved.map(|binding| binding.source),
        })
    }
}

pub(in crate::skills) struct Packet {
    source: String,
    pub(in crate::skills) text: String,
    pub(in crate::skills) intent: intent::Intent,
    revision: u64,
    pub(in crate::skills) design: Option<PacketDesign>,
}

impl Packet {
    pub(in crate::skills) fn read(root: &Path, source: &str) -> Result<Self, SelectionError> {
        let source = Path::new(source);
        let path = root.join(source);
        let spelling = diagnostic_path(root, source).ok_or_else(|| {
            SelectionError::invalid("stale", "the packet source path is unsupported")
        })?;
        let (source, text) = read_contained(root, &path, &spelling).map_err(|error| match error
            .code
        {
            INVALID_CODE => SelectionError::invalid("stale", error.message),
            "OAH_STATE_UNSUPPORTED" => SelectionError::environment(error),
            _ => SelectionError::refused(format!("{error}; check the path given with --packet")),
        })?;
        let intent = intent::parse(&text).map_err(|error| SelectionError::refused(format!(
            "OAH_PACKET_INTENT_INVALID: {}: {error}; fix the packet's OAH_INTENT section (`oah packet check` lists the problems)", spelling.display()
        )))?;
        let revision = u64::try_from(&intent.revision).map_err(|_| {
            SelectionError::invalid("stale", "the intent revision exceeds the supported range")
        })?;
        let design = packet_design::parse_section(&text).map_err(|error| {
            SelectionError::refused(format!(
                "{}: {}: {}",
                error.code,
                spelling.display(),
                error.message
            ))
        })?;
        Ok(Self {
            source,
            text,
            intent,
            revision,
            design,
        })
    }

    pub(in crate::skills) fn intent_value(&self) -> Value {
        json!({"id": self.intent.id, "revision": self.revision, "digest": self.intent.digest})
    }

    fn check_source(&self, bound: &DispatchBinding, task: &str) -> Result<(), SelectionError> {
        let Self {
            source,
            intent,
            revision,
            ..
        } = self;
        let line = bound.line();
        let fix = format!(
            "To change the goal, raise Revision of Intent-ID {} in {} and accept it again; never point a task at a different intent source",
            bound.id, bound.source
        );
        let detail = if *source != bound.source {
            format!(
                "task {task} was first dispatched with intent source {} ({line}); this dispatch reads {source}. {fix}. To continue, run the command again with --packet {} or without --packet",
                bound.source, bound.source
            )
        } else if intent.id != bound.id {
            format!(
                "{source} now holds Intent-ID {}, but task {task} is bound to {line}. {fix}",
                intent.id
            )
        } else if *revision < bound.revision
            || (*revision == bound.revision && intent.digest != bound.digest)
        {
            let change = if *revision < bound.revision {
                "an older revision"
            } else {
                "the same revision with edited content"
            };
            format!(
                "{source} holds {change} ({}) than the binding {line}. {fix}",
                intent.line()
            )
        } else {
            return Ok(());
        };
        Err(SelectionError::refused(format!(
            "OAH_INTENT_SOURCE_MISMATCH: {detail}"
        )))
    }
}

fn diagnostic_path(root: &Path, source: &Path) -> Option<PathBuf> {
    let spelling = intent::source_path(source, root)?;
    if cfg!(windows) {
        return Some(PathBuf::from(spelling.to_string_lossy().replace('/', "\\")));
    }
    Some(spelling)
}

pub(in crate::skills) fn read_contained(
    root: &Path,
    path: &Path,
    spelling: &Path,
) -> Result<(String, String), intent::Problem> {
    let inspected = intent::inspect_source(path, spelling)?;
    let resolve = |input| {
        resolve_with_missing(input).map_err(|error| intent::inspection_error(spelling, &error))
    };
    let resolved = resolve(path)?;
    let root = resolve(root)?;
    let relative = relative_path(&resolved, &root).ok_or_else(|| {
        intent::Problem::new(INVALID_CODE, "the packet is outside the lease worktree")
    })?;
    let source = path_to_posix(relative)
        .map_err(|error| intent::Problem::new(error.code(), error.message()))?;
    Ok((source, inspected.read_at(&resolved)?))
}

#[cfg(all(test, windows))]
#[test]
fn windows_packet_spelling_matches_pathlib() {
    let drive = Path::new(r"C:\work é");
    let share = Path::new("//host/share/work é");
    for (root, source, expected) in [
        (
            drive,
            ".oah//./tasks/../한글.md",
            r"C:\work é\.oah\tasks\..\한글.md",
        ),
        (drive, "/from-root/한글.md", r"C:\from-root\한글.md"),
        (
            share,
            "nested/../한글.md",
            r"\\host\share\work é\nested\..\한글.md",
        ),
        (
            drive,
            "//host/share/nested/한글.md",
            r"\\host\share\nested\한글.md",
        ),
    ] {
        let shown = diagnostic_path(root, Path::new(source)).unwrap();
        assert_eq!(shown.as_os_str(), expected);
    }
    for source in [
        "C:drive-relative.md",
        r"\\?\C:\verbatim.md",
        "packet.md:stream",
        "nul\0.md",
    ] {
        assert!(
            diagnostic_path(drive, Path::new(source)).is_none(),
            "{source:?}"
        );
    }
}
