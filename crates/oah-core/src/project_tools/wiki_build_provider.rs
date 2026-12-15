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
use std::time::Duration;

use crate::app::Ctx;
use crate::config::WikiIndexDevice;

use super::wiki_generation_mirror::Prepared;
use super::wiki_index_probe::{FAILED, MISSING};
use super::wiki_ollama_http::{Ollama, ProbeError, Timeouts as OllamaTimeouts};
use super::wiki_ollama_metadata::CheckedModel;

mod command;
mod reply;

use command::Command;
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
    Setup(&'static str),
    Ollama(ProbeError),
    Cancelled,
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
        match self.reason {
            Reason::Setup(code) => code,
            Reason::Ollama(error) => error.code(),
            Reason::Cancelled => "OAH_PROJECT_TOOLS_CANCELLED",
            Reason::Generation => "OAH_WIKI_INDEX_STATE",
            Reason::LocalConfig => "OAH_WIKI_INDEX_NOT_LOCAL",
            Reason::MissingTool => MISSING.0,
            Reason::SyncCommit
            | Reason::EmbedFailures(_)
            | Reason::EmbedRounds
            | Reason::Counts
            | Reason::EmptyIndex
            | Reason::PartialIndex { .. } => "OAH_WIKI_INDEX_INCOMPLETE",
            Reason::Process
            | Reason::Timeout
            | Reason::OutputLimit
            | Reason::ToolExit(_)
            | Reason::Json => match self.phase {
                Phase::Sync | Phase::Embed | Phase::Verify => "OAH_WIKI_INDEX_INCOMPLETE",
                Phase::Setup | Phase::Brain | Phase::Version => FAILED.0,
            },
        }
    }
}

pub(super) struct Provider<'a> {
    command: Command<'a>,
    model: CheckedModel<'a>,
    manifest: reply::Manifest<'a>,
    timeouts: Timeouts,
}

impl<'a> Provider<'a> {
    pub(super) fn open(
        ctx: &Ctx<'a>,
        generation: &'a Prepared,
        setup: LocalSetup<'a>,
    ) -> Result<Self, Refusal> {
        let setup_error = |reason| Refusal {
            phase: Phase::Setup,
            reason,
        };
        let manifest = reply::manifest(generation.manifest()).map_err(setup_error)?;
        let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, setup.device.ollama_port));
        let command = Command::select(
            ctx,
            generation,
            setup.device,
            Path::new(manifest.worktree),
            endpoint,
        )
        .map_err(setup_error)?;
        let timeouts = setup.timeouts.bounded();
        let model = Ollama::new(endpoint)
            .and_then(|ollama| ollama.checked_model(setup.model, setup.dimensions, timeouts.ollama))
            .map_err(|error| setup_error(Reason::Ollama(error)))?;
        if ctx.cancel.is_cancelled() {
            return Err(setup_error(Reason::Cancelled));
        }
        Ok(Self {
            command,
            model,
            manifest,
            timeouts,
        })
    }

    pub(super) fn model(&self) -> &CheckedModel<'_> {
        &self.model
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

    pub(super) fn embed(&self, mut round_finished: impl FnMut()) -> Result<(), Refusal> {
        let phase = Phase::Embed;
        for _ in 0..MAX_EMBED_ROUNDS {
            let data = self.json(
                phase,
                &["embed", "--stale", "--source", SOURCE, "--json"],
                self.timeouts.embed,
            )?;
            round_finished();
            let embedded =
                reply::embedding_round(&data).map_err(|reason| Refusal { phase, reason })?;
            if embedded == 0 {
                return Ok(());
            }
        }
        Err(Refusal {
            phase,
            reason: Reason::EmbedRounds,
        })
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
                    Reason::Cancelled | Reason::Generation | Reason::LocalConfig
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
            .check_config(&self.model)
            .map_err(|reason| Refusal { phase, reason })?;
        self.command.run(phase, args, timeout)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests;
