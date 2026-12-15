//! Run gbrain against a prepared, disposable generation. The caller holds the
//! Build lock and excludes other writers to the generation for the whole run.
//! On retry it can skip completed init and sync phases after checking the
//! snapshot and the checked model identity. This module owns no journal or
//! generation pointers.
//!
//! The local configuration profile requires an existing PGLite directory reached
//! through ordinary directories below `home`, the requested Ollama model and
//! dimensions, and a missing, null or empty `database_url`. Credential fields
//! are checked throughout the bounded JSON record.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::app::Ctx;
use crate::config::WikiIndexDevice;
use crate::tasks::CancelToken;

use super::wiki_generation_mirror::Prepared;
use super::wiki_index_probe::{FAILED, MISSING, ollama_problem};
use super::wiki_index_status::{Problem, STATE};
use super::wiki_ollama_http::{Ollama, ProbeError, Timeouts as OllamaTimeouts};
use super::wiki_ollama_metadata::CheckedModel;
use super::wiki_source_snapshot as source;

mod command;
mod reply;

use command::{Command, QualifiedCommand};
pub(super) use reply::Verified;

const SOURCE: &str = "oah-wiki";
const MAX_EMBED_ROUNDS: usize = 200;

#[derive(Clone, Copy)]
pub(super) struct Timeouts {
    pub(super) ollama: OllamaTimeouts,
    pub(super) init: Duration,
    pub(super) source: Duration,
    pub(super) sync: Duration,
    pub(super) embed: Duration,
    pub(super) stats: Duration,
    pub(super) version: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            ollama: OllamaTimeouts::default(),
            init: Duration::from_secs(300),
            source: Duration::from_secs(120),
            sync: Duration::from_secs(1800),
            embed: Duration::from_secs(3600),
            stats: Duration::from_secs(120),
            version: Duration::from_secs(30),
        }
    }
}

impl Timeouts {
    fn bounded(self) -> Self {
        let default = Self::default();
        Self {
            init: self.init.min(default.init),
            source: self.source.min(default.source),
            sync: self.sync.min(default.sync),
            embed: self.embed.min(default.embed),
            stats: self.stats.min(default.stats),
            version: self.version.min(default.version),
            ollama: self.ollama,
        }
    }
}

pub(super) struct LocalSetup<'a> {
    pub(super) device: &'a WikiIndexDevice,
    pub(super) model: &'a str,
    pub(super) dimensions: Option<usize>,
    pub(super) timeouts: Timeouts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Setup,
    Brain,
    Sync,
    Embed,
    Verify,
    Version,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Refusal {
    pub(super) phase: Phase,
    pub(super) reason: Reason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reason {
    Setup(Problem),
    Ollama(ProbeError),
    Cancelled,
    Deadline,
    Generation,
    LocalConfig,
    MissingTool,
    Process,
    Timeout,
    OutputLimit,
    ToolExit(Option<i32>),
    Json,
    SyncCommit,
    EmbedFailures(u64),
    EmbedRounds,
    Counts,
    EmptyIndex,
    PartialIndex { chunks: u64, embedded: u64 },
}

impl Refusal {
    pub(super) fn code(self) -> &'static str {
        self.problem().0
    }

    pub(super) fn problem(self) -> Problem {
        match self.reason {
            Reason::Setup(problem) => problem,
            Reason::Ollama(error) => ollama_problem(error.code()),
            Reason::Cancelled => (
                "OAH_PROJECT_TOOLS_CANCELLED",
                "The wiki index build was cancelled.",
            ),
            Reason::Deadline => (
                "OAH_PROJECT_TOOLS_TIMEOUT",
                "The wiki index build ran out of time.",
            ),
            Reason::Generation => STATE,
            Reason::LocalConfig => (
                "OAH_WIKI_INDEX_NOT_LOCAL",
                "gbrain did not provide a verifiably local index. Check the local tools and try again.",
            ),
            Reason::MissingTool => MISSING,
            Reason::SyncCommit
            | Reason::EmbedFailures(_)
            | Reason::EmbedRounds
            | Reason::Counts
            | Reason::EmptyIndex
            | Reason::PartialIndex { .. } => INCOMPLETE,
            Reason::Process
            | Reason::Timeout
            | Reason::OutputLimit
            | Reason::ToolExit(_)
            | Reason::Json => match self.phase {
                Phase::Sync | Phase::Embed | Phase::Verify => INCOMPLETE,
                Phase::Setup | Phase::Brain | Phase::Version => FAILED,
            },
        }
    }
}

const INCOMPLETE: Problem = (
    "OAH_WIKI_INDEX_INCOMPLETE",
    "Build again to continue the incomplete local index.",
);

pub(super) struct Qualification<'a> {
    command: QualifiedCommand,
    pub(super) model: CheckedModel<'a>,
    pub(super) endpoint: SocketAddr,
    timeouts: Timeouts,
    pub(super) deadline: Instant,
}

impl<'a> Qualification<'a> {
    pub(super) fn check(
        ctx: &Ctx<'_>,
        index_path: &Path,
        worktree: &Path,
        setup: LocalSetup<'a>,
        deadline: Instant,
    ) -> Result<Self, Refusal> {
        let refusal = |reason| Refusal {
            phase: Phase::Setup,
            reason,
        };
        remaining(ctx.cancel, deadline).map_err(refusal)?;
        let command =
            QualifiedCommand::select(ctx, index_path, setup.device, worktree).map_err(refusal)?;
        let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, setup.device.ollama_port));
        let timeouts = setup.timeouts.bounded();
        let model = Ollama::new(endpoint).and_then(|ollama| {
            ollama.checked_model_with_budget(
                setup.model,
                setup.dimensions,
                timeouts.ollama,
                |max| {
                    remaining(ctx.cancel, deadline)
                        .map(|left| left.min(max))
                        .map_err(|_| ProbeError::Timeout)
                },
            )
        });
        remaining(ctx.cancel, deadline).map_err(refusal)?;
        let model = model.map_err(|error| refusal(Reason::Ollama(error)))?;
        Ok(Self {
            command,
            model,
            endpoint,
            timeouts,
            deadline,
        })
    }

    pub(super) fn invocation(&self) -> &[String] {
        self.command.invocation()
    }
}

fn remaining(cancel: &CancelToken, deadline: Instant) -> Result<Duration, Reason> {
    source::remaining(cancel, deadline).map_err(|error| match error {
        source::Error::Cancelled => Reason::Cancelled,
        _ => Reason::Deadline,
    })
}

pub(super) struct Provider<'a> {
    command: Command<'a>,
    model: &'a CheckedModel<'a>,
    manifest: reply::Manifest<'a>,
    timeouts: Timeouts,
}

impl<'a> Provider<'a> {
    pub(super) fn bind(
        ctx: &Ctx<'a>,
        generation: &'a Prepared,
        qualification: &'a Qualification<'a>,
    ) -> Result<Self, Refusal> {
        let setup_error = |reason| Refusal {
            phase: Phase::Setup,
            reason,
        };
        let manifest = reply::manifest(generation.manifest()).map_err(setup_error)?;
        let command = Command::bind(
            ctx,
            generation,
            &qualification.command,
            Path::new(manifest.worktree),
            qualification.endpoint,
            qualification.deadline,
        )
        .map_err(setup_error)?;
        Ok(Self {
            command,
            model: &qualification.model,
            manifest,
            timeouts: qualification.timeouts,
        })
    }

    #[cfg(test)]
    pub(super) fn model(&self) -> &CheckedModel<'_> {
        self.model
    }

    pub(super) fn mirror_commit(&self) -> &str {
        self.manifest.mirror_commit
    }

    /// Start (or restart) the incomplete brain phase. Once this phase succeeds
    /// the caller can retry later phases without resetting the database.
    pub(super) fn initialize(&self) -> Result<(), Refusal> {
        let phase = Phase::Brain;
        self.command
            .reset_home()
            .map_err(|reason| Refusal { phase, reason })?;
        let model = format!("ollama:{}", self.model.model.name);
        let dimensions = self.model.dimensions.to_string();
        let args = [
            "init",
            "--pglite",
            "--non-interactive",
            "--no-git",
            "--skip-embed-check",
            "--embedding-model",
            &model,
            "--embedding-dimensions",
            &dimensions,
            "--search-mode",
            "conservative",
        ];
        self.command
            .run(phase, &args.map(std::ffi::OsStr::new), self.timeouts.init)?;
        let mirror = self.command.generation_path().join("mirror");
        let mut add = [
            "sources", "add", SOURCE, "--path", "", "--name", SOURCE, "--json",
        ]
        .map(std::ffi::OsStr::new);
        add[4] = mirror.as_os_str();
        self.checked_run(phase, &add, self.timeouts.source)?;
        for action in ["mirror-readonly", "default"] {
            self.checked_run(
                phase,
                &["sources", action, SOURCE].map(std::ffi::OsStr::new),
                self.timeouts.source,
            )?;
        }
        Ok(())
    }

    pub(super) fn sync(&self) -> Result<&'a str, Refusal> {
        let phase = Phase::Sync;
        let data = self.json(
            phase,
            &[
                "sync",
                "--source",
                SOURCE,
                "--no-pull",
                "--json",
                "--no-hard-deadline",
            ],
            self.timeouts.sync,
        )?;
        reply::check_sync(&data, self.manifest.mirror_commit)
            .map_err(|reason| Refusal { phase, reason })?;
        Ok(self.manifest.mirror_commit)
    }

    pub(super) fn embed<E: From<Refusal>>(
        &self,
        mut round_finished: impl FnMut() -> Result<(), E>,
    ) -> Result<(), E> {
        let phase = Phase::Embed;
        for _ in 0..MAX_EMBED_ROUNDS {
            let data = self.json(
                phase,
                &["embed", "--stale", "--source", SOURCE, "--json"],
                self.timeouts.embed,
            )?;
            round_finished()?;
            let embedded =
                reply::embedding_round(&data).map_err(|reason| Refusal { phase, reason })?;
            if embedded == 0 {
                return Ok(());
            }
        }
        Err(Refusal {
            phase,
            reason: Reason::EmbedRounds,
        }
        .into())
    }

    pub(super) fn verify(&self) -> Result<Verified<'a>, Refusal> {
        let phase = Phase::Verify;
        let data = self.json(phase, &["stats", "--json"], self.timeouts.stats)?;
        let mut counts = reply::verified(&data).map_err(|reason| Refusal { phase, reason })?;
        let limit = self.manifest.list_limit();
        counts.unindexed = match self.json(
            phase,
            &["list", "--json", "--limit", &limit],
            self.timeouts.stats,
        ) {
            Ok(data) => self.manifest.unindexed(&data),
            Err(error)
                if matches!(
                    error.reason,
                    Reason::Cancelled | Reason::Deadline | Reason::Generation | Reason::LocalConfig
                ) =>
            {
                return Err(error);
            }
            Err(_) => None,
        };
        Ok(counts)
    }

    pub(super) fn version(&self) -> Result<String, Refusal> {
        let phase = Phase::Version;
        let output = self.checked_run(
            phase,
            &[std::ffi::OsStr::new("--version")],
            self.timeouts.version,
        )?;
        reply::version(&output).map_err(|reason| Refusal { phase, reason })
    }

    fn json(
        &self,
        phase: Phase,
        args: &[&str],
        timeout: Duration,
    ) -> Result<serde_json::Value, Refusal> {
        let args: Vec<_> = args.iter().map(std::ffi::OsStr::new).collect();
        let stdout = self.checked_run(phase, &args, timeout)?;
        reply::json(&stdout).map_err(|reason| Refusal { phase, reason })
    }

    fn checked_run(
        &self,
        phase: Phase,
        args: &[&std::ffi::OsStr],
        timeout: Duration,
    ) -> Result<Vec<u8>, Refusal> {
        self.command
            .check_config(self.model)
            .map_err(|reason| Refusal { phase, reason })?;
        self.command.run(phase, args, timeout)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests;
