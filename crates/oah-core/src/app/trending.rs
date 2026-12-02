use super::{Session, lock};
use crate::dto::{GitHubRepositoryDto, GitHubTrendingDto, TrendingStatus};
use crate::net::{Client, NetError, trending};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MIN_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
pub(super) struct Cache {
    attempt: Option<Instant>,
    success: Option<Snapshot>,
    error: Option<String>,
}

#[derive(Debug)]
struct Snapshot {
    time_ms: Option<u64>,
    repositories: Vec<GitHubRepositoryDto>,
}

pub fn github_trending(session: &Session) -> GitHubTrendingDto {
    refresh_at(session, Instant::now())
}

fn refresh_at(session: &Session, now: Instant) -> GitHubTrendingDto {
    let mut cache = lock(&session.github_trending);
    if cache
        .attempt
        .is_none_or(|attempt| now.saturating_duration_since(attempt) >= MIN_INTERVAL)
    {
        cache.attempt = Some(now);
        let transport = session.transport();
        match trending::fetch(&Client::new(transport.as_ref())) {
            Ok(repositories) => {
                let time_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|time| u64::try_from(time.as_millis()).ok());
                cache.success = Some(Snapshot {
                    time_ms,
                    repositories,
                });
                cache.error = None;
            }
            Err(error) => {
                cache.error = Some(match error {
                    NetError::BadResponse {
                        failure: "trending-format",
                        ..
                    } => "GitHub’s daily Trending page did not contain a readable ranking."
                        .to_owned(),
                    error => error.to_string(),
                });
            }
        }
    }
    let status = match (&cache.success, &cache.error) {
        (None, _) => TrendingStatus::Unavailable,
        (Some(_), None) => TrendingStatus::Live,
        (Some(_), Some(_)) => TrendingStatus::Stale,
    };
    GitHubTrendingDto {
        status,
        fetched_at_ms: cache.success.as_ref().and_then(|snapshot| snapshot.time_ms),
        message: cache.error.clone(),
        repositories: cache
            .success
            .as_ref()
            .map_or_else(Vec::new, |s| s.repositories.clone()),
    }
}

#[cfg(test)]
mod tests;
