use super::{Session, lock};
use crate::dto::{GitHubRepositoryDto, GitHubTrendingDto, GitHubTrendingReq, TrendingStatus};
use crate::fsx;
use crate::net::trending::{self, GitHubRepositoryName};
use crate::net::{Client, NetError};
use crate::paths::{Env, user_state_dir};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const REFRESH_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const CACHE_FILE: &str = "github-trending-v1.json";
const CACHE_LIMIT: u64 = 128 * 1024;

#[derive(Debug)]
pub(super) struct Cache {
    directory: Option<PathBuf>,
    next_refresh: Option<Instant>,
    record: Record,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    last_attempt_ms: Option<u64>,
    success: Option<Snapshot>,
    error: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    time_ms: Option<u64>,
    repositories: Vec<GitHubRepositoryDto>,
}

impl Cache {
    fn load(env: &Env, now: Instant, wall: SystemTime) -> Self {
        let directory = user_state_dir(env).ok();
        let record = directory.as_deref().and_then(Record::load);
        let next_refresh = record
            .as_ref()
            .and_then(|record| now.checked_add(record.wall_remaining(wall)));
        Self {
            directory,
            next_refresh,
            record: record.unwrap_or_default(),
        }
    }

    fn remaining(&self, now: Instant, wall: SystemTime) -> Option<Duration> {
        self.next_refresh.map(|deadline| {
            deadline
                .saturating_duration_since(now)
                .min(self.record.wall_remaining(wall))
        })
    }

    fn dto(&self, now: Instant, wall: SystemTime) -> GitHubTrendingDto {
        let record = &self.record;
        let status = match (&record.success, &record.error) {
            (None, _) => TrendingStatus::Unavailable,
            (Some(_), None) => TrendingStatus::Live,
            (Some(_), Some(_)) => TrendingStatus::Stale,
        };
        let next_refresh_at_ms = self
            .remaining(now, wall)
            .and_then(|remaining| wall.checked_add(remaining))
            .and_then(unix_ms);
        GitHubTrendingDto {
            status,
            fetched_at_ms: record
                .success
                .as_ref()
                .and_then(|snapshot| snapshot.time_ms),
            next_refresh_at_ms,
            message: record.error.clone(),
            repositories: record
                .success
                .as_ref()
                .map_or_else(Vec::new, |snapshot| snapshot.repositories.clone()),
        }
    }
}

impl Record {
    fn wall_remaining(&self, wall: SystemTime) -> Duration {
        let elapsed = unix_ms(wall)
            .zip(self.last_attempt_ms)
            .map_or(Duration::ZERO, |(now, attempt)| {
                Duration::from_millis(now.saturating_sub(attempt))
            });
        REFRESH_INTERVAL.saturating_sub(elapsed)
    }

    fn load(directory: &Path) -> Option<Self> {
        let (file, metadata) = fsx::open_regular(&directory.join(CACHE_FILE)).ok()?;
        if metadata.len() > CACHE_LIMIT {
            return None;
        }
        let mut bytes = Vec::new();
        let read = file.take(CACHE_LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if u64::try_from(read).ok()? > CACHE_LIMIT {
            return None;
        }
        let record: Self = serde_json::from_slice(&bytes).ok()?;
        let valid = match &record.success {
            Some(snapshot) => snapshot.valid(),
            None => record
                .error
                .as_deref()
                .is_some_and(|message| !message.is_empty()),
        };
        valid.then_some(record)
    }

    fn save(&self, directory: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        if u64::try_from(bytes.len()).map_err(io::Error::other)? > CACHE_LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        fs::create_dir_all(directory)?;
        fsx::write_atomic(&directory.join(CACHE_FILE), &bytes)
            .map(drop)
            .map_err(io::Error::other)
    }
}

impl Snapshot {
    fn valid(&self) -> bool {
        let mut seen = HashSet::new();
        u32::try_from(self.repositories.len())
            .is_ok_and(|count| (1..=trending::MAX_ROWS).contains(&count))
            && (1..=trending::MAX_ROWS)
                .zip(&self.repositories)
                .all(|(rank, row)| {
                    row.rank == rank
                        && GitHubRepositoryName::parse(&row.full_name).is_some()
                        && seen.insert(row.full_name.to_ascii_lowercase())
                })
    }
}

fn unix_ms(time: SystemTime) -> Option<u64> {
    u64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}

pub fn github_trending(session: &Session, req: GitHubTrendingReq) -> GitHubTrendingDto {
    refresh(session, req, || (Instant::now(), SystemTime::now()))
}

fn refresh(
    session: &Session,
    req: GitHubTrendingReq,
    clock: impl Fn() -> (Instant, SystemTime),
) -> GitHubTrendingDto {
    let mut slot = lock(&session.github_trending);
    let (now, wall) = clock();
    let cache = slot.get_or_insert_with(|| Cache::load(session.env(), now, wall));
    if req.force_refresh
        || cache
            .remaining(now, wall)
            .is_none_or(|remaining| remaining.is_zero())
    {
        let (start, wall) = clock();
        cache.next_refresh = start.checked_add(REFRESH_INTERVAL);
        cache.record.last_attempt_ms = unix_ms(wall);
        let transport = session.transport();
        match trending::fetch(&Client::new(transport.as_ref())) {
            Ok(repositories) => {
                cache.record.success = Some(Snapshot {
                    time_ms: unix_ms(clock().1),
                    repositories,
                });
                cache.record.error = None;
            }
            Err(error) => {
                cache.record.error = Some(match error {
                    NetError::BadResponse {
                        failure: "trending-format",
                        ..
                    } => "GitHub’s daily Trending page did not contain a readable ranking."
                        .to_owned(),
                    error => error.to_string(),
                });
            }
        }
        if let Some(directory) = cache.directory.as_deref()
            && let Err(error) = cache.record.save(directory)
        {
            eprintln!(
                "oah-core: could not save the GitHub Trending cache ({})",
                error.kind()
            );
        }
    }
    let (now, wall) = clock();
    cache.dto(now, wall)
}

#[cfg(test)]
mod tests;
