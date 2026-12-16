use std::collections::BTreeMap;

use crate::paths::Env;

use super::{
    CheckBatch, CheckClock, CheckOptions, CheckResult, ReadError, Registry, ScanReport,
    ScheduledCheckOptions, SourceReader, SystemCheckClock,
};
use crate::design_sources::{GitHubReleaseMetadata, NativeGitObservation};

/// Public source check modes. An empty manual list checks every registration.
pub enum NativeCheck<'a> {
    Manual(&'a [&'a str]),
    Scheduled(&'a [&'a str]),
}

pub enum NativeCheckReport {
    Manual(Vec<CheckResult>),
    Scheduled(ScanReport),
}

impl SourceReader {
    /// Run the public check with production transports. `None` requests compatibility
    /// dispatch without publishing a result or recording a command.
    pub fn check_native(
        &self,
        mode: NativeCheck<'_>,
        env: &Env,
    ) -> Result<Option<NativeCheckReport>, ReadError> {
        let clock = SystemCheckClock;
        let git = NativeGitObservation::new(env);
        let mut metadata = GitHubReleaseMetadata;
        let mut observer = self.native_observer(&git, &mut metadata, &clock);
        match mode {
            NativeCheck::Manual(ids) => {
                let started = clock.now();
                let registry = self.registry()?;
                let batch = CheckBatch::prepare(&registry, (!ids.is_empty()).then_some(ids))?;
                if !batch
                    .specs
                    .iter()
                    .all(|spec| NativeGitObservation::supports(spec))
                {
                    return Ok(None);
                }
                let results =
                    self.check_batch(batch, CheckOptions::default(), &mut observer, &clock)?;
                let mut counts = BTreeMap::new();
                for result in &results {
                    *counts.entry(result.result).or_insert(0) += 1;
                }
                self.record_command("complete", started, &counts, false, &clock)?;
                Ok(Some(NativeCheckReport::Manual(results)))
            }
            NativeCheck::Scheduled(ids) => {
                if !ids.is_empty() {
                    return Err(ReadError::refuse(
                        "OAH_SOURCES_USAGE: --scheduled checks the persistent queue; give no source IDs",
                    ));
                }
                self.scheduled_pass(
                    ScheduledCheckOptions::default(),
                    &mut observer,
                    &clock,
                    Some(admits_registry),
                )
                .map(|report| report.map(NativeCheckReport::Scheduled))
            }
        }
    }
}

fn admits_registry(registry: &Registry) -> bool {
    registry
        .values()
        .flatten()
        .all(NativeGitObservation::supports)
}
