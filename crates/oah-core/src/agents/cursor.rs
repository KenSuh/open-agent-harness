use super::adapters::AgentAdapter;
use super::capability::Os;
use super::detection::{Detection, SignIn, Status};
use super::probe::Probe;
use super::problem::AgentError;
use crate::config::AgentId;
use crate::dto::display_path;
use crate::paths::user_home;
use std::path::{Path, PathBuf};

/// The macOS application bundle of DESIGN-C2 §4.2.
const MACOS_BUNDLE: &str = "/Applications/Cursor.app";

pub(crate) struct Cursor;

fn installations(probe: &dyn Probe) -> Vec<PathBuf> {
    let env = probe.env();
    match probe.os() {
        Os::Macos => std::iter::once(PathBuf::from(MACOS_BUNDLE))
            .chain(
                user_home(env)
                    .ok()
                    .map(|home| home.join("Applications/Cursor.app")),
            )
            .collect(),
        Os::Windows => [
            ("LOCALAPPDATA", &["Programs", "cursor", "Cursor.exe"][..]),
            ("ProgramFiles", &["cursor", "Cursor.exe"][..]),
            ("ProgramFiles(x86)", &["cursor", "Cursor.exe"][..]),
        ]
        .into_iter()
        .filter_map(|(var, relative)| {
            env.var(var)
                .map(Path::new)
                .filter(|root| root.is_absolute())
                .map(|root| {
                    let mut found = root.to_path_buf();
                    found.extend(relative);
                    found
                })
        })
        .collect(),
        Os::Linux => Vec::new(),
    }
}

impl AgentAdapter for Cursor {
    fn id(&self) -> AgentId {
        AgentId::Cursor
    }

    fn detect(&self, probe: &dyn Probe) -> Detection {
        match installations(probe)
            .into_iter()
            .find(|path| probe.exists(path))
        {
            Some(path) => Detection::found(
                self.id(),
                Status::SignInUnknown,
                None,
                display_path(probe.env(), &path),
            ),
            _ => Detection::missing(self.id()),
        }
    }

    fn sign_in(&self, _probe: &dyn Probe, _detection: &Detection) -> Result<SignIn, AgentError> {
        Ok(SignIn::Unknown)
    }
}
