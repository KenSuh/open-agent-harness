use super::{ENTRY_LIMIT, Proof, require};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

pub(super) fn validate(spec: &Value) -> Proof<()> {
    let as_text = |key: &str| spec[key].as_str().ok_or("malformed SourceSpec semantics");
    let locator = as_text("locator")?;
    let provider = as_text("provider")?;
    let paths = spec["paths"]
        .as_array()
        .ok_or("malformed SourceSpec semantics")?;
    require(
        paths.iter().all(Value::is_string)
            && spec["verification_policy"] == "source-verification-v1",
        "malformed SourceSpec semantics",
    )?;
    let (track, prefix, channel, reference, order) = (
        as_text("track")?,
        as_text("tag_prefix")?,
        as_text("channel")?,
        as_text("ref")?,
        as_text("release_order")?,
    );
    let optional = |key: &str| spec[key].is_null() || spec[key].is_string();
    require(
        [locator, provider, track, prefix, channel, reference, order]
            .iter()
            .all(|s| s.chars().count() <= 4096)
            && optional("selection_policy")
            && optional("manifest_path")
            && paths.len() <= ENTRY_LIMIT,
        "invalid SourceSpec field types or bounds",
    )?;
    if !matches!(provider, "github" | "http") {
        return Ok(());
    }
    let release = track == "release";
    require(
        (if provider == "github" {
            matches!(track, "commit" | "release")
        } else {
            track == "doc"
        }) && (channel == "stable" || release && channel == "prerelease")
            && (if release {
                spec["selection_policy"] == "release-selection-v2"
                    && matches!(order, "auto" | "semver" | "published")
            } else {
                spec["selection_policy"].is_null() && order.is_empty()
            }),
        "unsupported SourceSpec tracking policy",
    )?;
    require(
        paths.len() <= 16 && paths.windows(2).all(|w| w[0].as_str() < w[1].as_str()),
        "SourceSpec paths are not a bounded canonical roster",
    )?;
    for path in paths
        .iter()
        .filter_map(Value::as_str)
        .chain(spec["manifest_path"].as_str())
    {
        require(portable_path(path), "invalid SourceSpec portable path")?;
    }
    if let Some(path) = spec["manifest_path"].as_str() {
        require(
            matches!(
                path.rsplit('/').next(),
                Some("Cargo.toml" | "package.json" | "pyproject.toml")
            ),
            "unsupported SourceSpec manifest",
        )?;
    }
    static REF: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[A-Za-z0-9._][A-Za-z0-9._/-]{0,99}\z").expect("ref pattern")
    });
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A(?:[A-Za-z0-9._@][A-Za-z0-9._/@-]{0,63})?\z").expect("tag pattern")
    });
    require(
        if track == "commit" {
            reference == "HEAD"
                || reference.strip_prefix("refs/heads/").is_some_and(|name| {
                    REF.is_match(name)
                        && !name.contains("..")
                        && !name.contains("//")
                        && !name.ends_with('/')
                        && !name.ends_with(".lock")
                })
        } else {
            reference.is_empty()
        },
        "invalid SourceSpec ref",
    )?;
    require(
        if release {
            TAG.is_match(prefix) && !prefix.contains("..") && !prefix.contains("@{")
        } else {
            prefix.is_empty()
        },
        "invalid SourceSpec tag prefix",
    )?;
    require(
        provider != "http" || paths.is_empty() && spec["manifest_path"].is_null(),
        "document SourceSpec has repository paths",
    )
}

fn portable_path(path: &str) -> bool {
    static DEVICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\A(?:CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\..*)?\z")
            .expect("device pattern")
    });
    path.chars().count() <= 300
        && !path.starts_with(['/', '-'])
        && !path
            .chars()
            .any(|c| c.is_ascii_control() || "\\[]:*?\"<>|".contains(c))
        && path.split('/').all(|piece| {
            !piece.is_empty() && !piece.ends_with(['.', ' ']) && !DEVICE.is_match(piece)
        })
}

pub(super) fn public_source(spec: &Value) -> Proof<bool> {
    let provider = spec["provider"]
        .as_str()
        .ok_or("malformed SourceSpec semantics")?;
    let locator = spec["locator"]
        .as_str()
        .ok_or("malformed SourceSpec semantics")?;
    let Some((scheme, rest)) = locator.split_once("://") else {
        return Ok(false);
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if !matches!(provider, "github" | "http")
        || !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains('@')
        || provider == "github" && !authority.eq_ignore_ascii_case("github.com")
    {
        return Ok(false);
    }
    let explicit_port = match authority.strip_prefix('[') {
        Some(ip) => ip
            .split_once(']')
            .is_none_or(|(_, suffix)| !suffix.is_empty()),
        None => authority.contains(':'),
    };
    Ok(!explicit_port
        && !authority.contains('\\')
        && url::Url::parse(locator).is_ok_and(|url| url.host_str().is_some()))
}
