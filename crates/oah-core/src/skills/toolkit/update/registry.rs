use super::super::{Mcp, fetch};
use super::{Status, UpdateDetail, UpdateResult};
use crate::Coded;
use crate::net::{Client, HttpsTransport, NPM_REGISTRY, NetError, Offline, Request};
use crate::paths::Env;
use regex::Regex;
use serde_json::Value;
use std::cmp::Ordering;
use std::sync::LazyLock;

const LIMIT: u64 = 1 << 20;
const VERSION_ERROR: &str = "the registry answer's version field is not a plain semver version";
static PACKAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(?:@[a-zA-Z0-9_-][a-zA-Z0-9._-]*/)?[a-zA-Z0-9_-][a-zA-Z0-9._-]*\z").unwrap()
});
static VERSION: LazyLock<Regex> = LazyLock::new(|| {
    let number = r"(?:0|[1-9][0-9]*)";
    let pre = r"(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)";
    Regex::new(&format!(
        r"\A({number})\.({number})\.({number})(?:-({pre}(?:\.{pre})*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?\z"
    )).unwrap()
});

pub(super) type Answer = Result<String, (Status, String)>;

pub(super) fn live<T>(env: &Env, run: impl FnOnce(&mut dyn FnMut(&str) -> Answer) -> T) -> T {
    match proxy(env) {
        Ok(proxy) => {
            let transport = HttpsTransport::npm_registry(proxy);
            let client = Client::new(&transport);
            run(&mut |package| latest(client, package))
        }
        Err(error) => run(&mut |_| Err((Status::Offline, error.clone()))),
    }
}

fn proxy(env: &Env) -> Result<Option<ureq::Proxy>, String> {
    let env = fetch::git_env(env).map_err(|error| error.message())?;
    let get = |wanted: &str| {
        env.vars()
            .filter(|(key, value)| key.eq_ignore_ascii_case(wanted) && !value.is_empty())
            .map(|(_, value)| value.to_string_lossy())
            .last()
    };
    let host = NPM_REGISTRY.host;
    let bypass = get("NO_PROXY").is_some_and(|pattern| {
        pattern == "*"
            || pattern.split(',').any(|entry| {
                let domain = entry.trim().trim_start_matches('.').to_ascii_lowercase();
                host == domain
                    || host
                        .strip_suffix(&domain)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            })
    });
    if bypass {
        return Ok(None);
    }
    let Some(proxy) = get("HTTPS_PROXY").or_else(|| get("ALL_PROXY")) else {
        return Ok(None);
    };
    let invalid = || "the npm registry proxy is not a plain HTTP or HTTPS address".to_owned();
    let address = if proxy.contains("://") {
        proxy.into_owned()
    } else {
        format!("http://{proxy}")
    };
    let parsed = url::Url::parse(&address).map_err(|_| invalid())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid());
    }
    ureq::Proxy::new(parsed.as_str().trim_end_matches('/'))
        .map(Some)
        .map_err(|_| invalid())
}

pub(super) fn latest(client: Client<'_>, package: &str) -> Answer {
    let invalid = |message: &str| (Status::RegistryError, message.to_owned());
    if !PACKAGE.is_match(package) {
        return Err(invalid("the catalog does not name an npm package"));
    }
    let request = Request::get(
        NPM_REGISTRY,
        format!("https://{}/{package}/latest", NPM_REGISTRY.host),
        LIMIT,
        fetch::FETCH_TIMEOUT,
    )
    .header("accept", "application/json");
    let response = client.send(&request).map_err(|error| match error {
        NetError::Offline {
            reason: Offline::Timeout,
            ..
        } => (
            Status::Offline,
            format!(
                "the npm registry did not answer within {}s",
                fetch::FETCH_TIMEOUT.as_secs()
            ),
        ),
        NetError::Offline { .. }
        | NetError::Tls { .. }
        | NetError::TlsCertificate { .. }
        | NetError::TlsTrust { .. } => (
            Status::Offline,
            "the npm registry could not be reached".into(),
        ),
        NetError::TooLarge { .. } => (
            Status::RegistryError,
            format!("the registry answer is larger than {LIMIT} bytes"),
        ),
        NetError::RateLimited { .. } => invalid("the registry answered HTTP 429"),
        _ => invalid("the registry answer could not be read as HTTP"),
    })?;
    let status = response.status;
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        return Err((
            Status::RegistryError,
            format!(
                "the registry answered with a redirect (HTTP {status}), which oah does not follow"
            ),
        ));
    }
    if !(200..300).contains(&status) {
        return Err((
            Status::RegistryError,
            format!("the registry answered HTTP {status}"),
        ));
    }
    let answer: Value = serde_json::from_slice(&response.body)
        .map_err(|_| invalid("the registry answer is not UTF-8 JSON"))?;
    if !answer.is_object() {
        return Err(invalid("the registry answer is not a JSON object"));
    }
    if answer["name"].as_str() != Some(package) {
        return Err(invalid(
            "the registry answer's name field does not match the package asked for",
        ));
    }
    answer["version"]
        .as_str()
        .filter(|version| semver(version).is_some())
        .map(str::to_owned)
        .ok_or_else(|| invalid(VERSION_ERROR))
}

fn semver(version: &str) -> Option<regex::Captures<'_>> {
    (version.len() <= 64)
        .then(|| VERSION.captures(version))
        .flatten()
}

fn precedence(latest: &regex::Captures<'_>, pinned: &regex::Captures<'_>) -> Ordering {
    let numeric = |a: &str, b: &str| a.len().cmp(&b.len()).then_with(|| a.cmp(b));
    for i in 1..=3 {
        let order = numeric(&latest[i], &pinned[i]);
        if !order.is_eq() {
            return order;
        }
    }
    match (latest.get(4), pinned.get(4)) {
        (Some(a), Some(b)) => {
            let mut left = a.as_str().split('.');
            let mut right = b.as_str().split('.');
            loop {
                let order = match (left.next(), right.next()) {
                    (Some(a), Some(b)) => match (
                        a.bytes().all(|c| c.is_ascii_digit()),
                        b.bytes().all(|c| c.is_ascii_digit()),
                    ) {
                        (true, true) => numeric(a, b),
                        (false, false) => a.cmp(b),
                        (left, right) => right.cmp(&left),
                    },
                    (Some(_), None) => break Ordering::Greater,
                    (None, Some(_)) => break Ordering::Less,
                    (None, None) => break Ordering::Equal,
                };
                if !order.is_eq() {
                    break order;
                }
            }
        }
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
}

pub(super) fn check(entry: &Mcp, query: &mut impl FnMut(&str) -> Answer) -> UpdateResult {
    let result = |status, new_version, reasons| UpdateResult {
        item: entry.name.clone(),
        status,
        reasons,
        detail: UpdateDetail::Mcp {
            kind: "mcp",
            old_version: entry.version.clone(),
            new_version,
        },
    };
    let compare = |latest: &str| {
        let found = semver(latest).ok_or((Status::RegistryError, VERSION_ERROR.into()))?;
        let pin = semver(&entry.version).ok_or((
            Status::RegistryError,
            "the catalog pin is not a plain semver version".into(),
        ))?;
        Ok(precedence(&found, &pin).is_gt())
    };
    let answer =
        query(&entry.package).and_then(|latest| compare(&latest).map(|newer| (latest, newer)));
    match answer {
        Err((status, reason)) => result(
            status,
            String::new(),
            vec![format!(
                "{reason}; the pin stays {} and the next check asks again",
                entry.version
            )],
        ),
        Ok((latest, false)) => result(Status::Current, latest, vec![]),
        Ok((latest, true)) => {
            let package = &entry.package;
            let pin = &entry.version;
            let reasons = vec![
                format!(
                    "you: when you choose to, change {package}@{pin} to {package}@{latest} in your MCP config (.mcp.json, ~/.claude.json or .codex/config.toml); oah never edits it"
                ),
                format!(
                    "kit maintainer: bump {}, the catalog mcp entry in crates/oah-core/templates/toolkit/upstreams.json and its docs/toolkit.md row to {latest}",
                    entry.templates.join(" and ")
                ),
            ];
            result(Status::Notice, latest, reasons)
        }
    }
}
