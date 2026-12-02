use super::{Client, GITHUB_TRENDING, NetError, Request};
use crate::dto::GitHubRepositoryDto;
use dom_query::{Document, Selection};
use std::collections::HashSet;
use std::time::Duration;

pub(crate) const DAILY_URL: &str = "https://github.com/trending?since=daily";
pub(crate) const BODY_LIMIT: u64 = 2 * 1024 * 1024;
pub(crate) const DEADLINE: Duration = Duration::from_secs(10);
pub(crate) const MAX_ROWS: u32 = 25;

/// A two-component GitHub repository name. URLs, dot segments and encoded characters never enter it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitHubRepositoryName<'a>(&'a str);

impl<'a> GitHubRepositoryName<'a> {
    pub fn parse(value: &'a str) -> Option<Self> {
        let (owner, repo) = value.split_once('/')?;
        if owner.len() > 39
            || !owner
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !owner
                .as_bytes()
                .last()
                .is_some_and(u8::is_ascii_alphanumeric)
            || owner.contains("--")
            || !owner
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || repo.is_empty()
            || repo.len() > 100
            || matches!(repo, "." | "..")
            || repo.to_ascii_lowercase().ends_with(".git")
            || !repo
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        {
            return None;
        }
        Some(Self(value))
    }

    pub fn https_url(self) -> String {
        format!("https://github.com/{}", self.0)
    }

    pub(crate) const fn as_str(self) -> &'a str {
        self.0
    }
}

pub(crate) fn fetch(client: &Client<'_>) -> Result<Vec<GitHubRepositoryDto>, NetError> {
    let response = client.send(
        &Request::get(GITHUB_TRENDING, DAILY_URL, BODY_LIMIT, DEADLINE)
            .header("accept", "text/html")
            .header("accept-language", "en-US"),
    )?;
    if response.status != 200 {
        return Err(NetError::Status {
            host: GITHUB_TRENDING.host,
            status: response.status,
        });
    }
    std::str::from_utf8(&response.body)
        .ok()
        .and_then(parse)
        .ok_or_else(|| NetError::BadResponse {
            host: GITHUB_TRENDING.host,
            failure: "trending-format",
            detail: "the public daily ranking could not be read".to_owned(),
        })
}

fn parse(html: &str) -> Option<Vec<GitHubRepositoryDto>> {
    let document = Document::from(html);
    let rows = document.select("main .Box article.Box-row");
    let mut seen = HashSet::new();
    let mut repositories = Vec::new();
    for (rank, row) in (1..=MAX_ROWS).zip(rows.iter()) {
        let heading = row.select("h2 a[href]");
        if heading.length() != 1 {
            return None;
        }
        let href = heading.attr("href")?;
        let name = GitHubRepositoryName::parse(href.strip_prefix('/')?)?;
        if !seen.insert(name.0.to_ascii_lowercase()) {
            return None;
        }
        let stars = row.select_single("span.float-sm-right");
        repositories.push(GitHubRepositoryDto {
            rank,
            full_name: name.0.to_owned(),
            description: plain_text(&row.select_single("p.col-9"), 500),
            language: plain_text(&row.select_single("[itemprop=programmingLanguage]"), 48),
            stars_today: stars_today(stars.text().trim()),
        });
    }
    (!repositories.is_empty()).then_some(repositories)
}

fn plain_text(node: &Selection<'_>, max: usize) -> Option<String> {
    let text = node.text();
    let compact: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect();
    (!compact.is_empty()).then_some(compact)
}

fn stars_today(text: &str) -> Option<u64> {
    let number = text
        .strip_suffix(" stars today")
        .or_else(|| text.strip_suffix(" star today"))?;
    let (first, rest) = number.split_once(',').unwrap_or((number, ""));
    if !first.bytes().all(|c| c.is_ascii_digit())
        || (number.contains(',')
            && (first.len() > 3
                || rest
                    .split(',')
                    .any(|group| group.len() != 3 || !group.bytes().all(|c| c.is_ascii_digit()))))
        || first.is_empty()
    {
        return None;
    }
    number.replace(',', "").parse().ok()
}
