use std::net::{IpAddr, Ipv6Addr};

use unicode_normalization::UnicodeNormalization;

use super::{
    MAX_FOR, MAX_PATHS, POLICY, SELECTION, SourceSpec, Verification, derived_id, valid_branch,
    valid_github_path, valid_id, valid_locator, valid_path_syntax, valid_tag_prefix,
};
use crate::design_sources::ReadError;
use crate::intent::python_repr as repr;
use crate::review::identity::portable_paths;

#[derive(Default)]
pub struct RegistrationInput<'a> {
    pub url: &'a str,
    pub id: Option<&'a str>,
    pub track: Option<&'a str>,
    pub tag_prefix: &'a str,
    pub prerelease: bool,
    pub release_order: Option<&'a str>,
    pub reference: Option<&'a str>,
    pub paths: Vec<String>,
    pub manifest_path: Option<&'a str>,
    pub designs: Vec<String>,
}

impl SourceSpec {
    pub(in crate::design_sources) fn build(
        input: RegistrationInput<'_>,
    ) -> Result<Self, ReadError> {
        let (provider, locator) = locator(input.url)?;
        let (default_track, tracks) = if provider == "github" {
            ("release", "release or commit")
        } else {
            ("doc", "doc")
        };
        let track = input.track.unwrap_or(default_track);
        if !matches!(
            (provider, track),
            ("github", "release" | "commit") | ("http", "doc")
        ) {
            return Err(usage(format!(
                "a {provider} source tracks {tracks}, not {}",
                repr(track)
            )));
        }
        let release = track == "release";
        if !valid_tag_prefix(input.tag_prefix) {
            return Err(usage(
                "--tag-prefix uses letters, digits, '.', '_', '@', '/' or '-', up to 64 (as in pkg-a@ or crates/foo-v)",
            ));
        }
        for (invalid, message) in [
            (
                !input.tag_prefix.is_empty() && !release,
                "--tag-prefix applies to release tracking only",
            ),
            (
                input.prerelease && !release,
                "--prerelease applies to release tracking only",
            ),
            (
                input.reference.is_some() && track != "commit",
                "--ref applies to commit tracking only",
            ),
            (
                input.release_order.is_some() && !release,
                "--release-order applies to release tracking only",
            ),
        ] {
            if invalid {
                return Err(usage(message));
            }
        }
        let order = if release {
            let order = input
                .release_order
                .filter(|order| !order.is_empty())
                .unwrap_or("auto");
            if !matches!(order, "auto" | "semver" | "published") {
                return Err(usage("--release-order is auto, semver, published"));
            }
            order
        } else {
            ""
        };
        let reference = if track == "commit" {
            let name = input
                .reference
                .filter(|name| !name.is_empty())
                .unwrap_or("HEAD");
            if name == "HEAD" {
                name.into()
            } else if valid_branch(name) {
                format!("refs/heads/{name}")
            } else {
                return Err(usage(format!(
                    "--ref {}: give HEAD or a branch name",
                    repr(name)
                )));
            }
        } else {
            String::new()
        };
        let mut paths = input.paths;
        if paths.len() > MAX_PATHS {
            return Err(limit(&format!(
                "a source selects at most {MAX_PATHS} paths"
            )));
        }
        if provider == "http"
            && (!paths.is_empty() || input.manifest_path.is_some_and(|path| !path.is_empty()))
        {
            return Err(usage("--path and --manifest apply to GitHub sources only"));
        }
        check_paths(&paths, "--path")?;
        paths.sort();
        let manifest_path = input.manifest_path.map(str::to_owned);
        if let Some(path) = &manifest_path {
            check_paths(std::slice::from_ref(path), "--manifest")?;
            if !matches!(
                path.rsplit('/').next(),
                Some("Cargo.toml" | "package.json" | "pyproject.toml")
            ) {
                return Err(usage(
                    "--manifest reads Cargo.toml, package.json, pyproject.toml only",
                ));
            }
        }
        let id = if let Some(id) = input.id {
            if !valid_id(id) {
                return Err(usage(format!(
                    "source ID {}: use lowercase letters and digits joined by single hyphens, up to 40 characters, such as academy-booking (not a Windows device name such as con or nul)",
                    repr(id)
                )));
            }
            id.to_owned()
        } else {
            let id = derived_id(&locator);
            if !valid_id(&id) {
                return Err(usage("no ID can be made from this URL; give --id"));
            }
            id
        };
        let mut designs = input.designs;
        for design in &designs {
            if !design
                .split_once('/')
                .is_some_and(|(project, name)| valid_id(project) && valid_id(name))
            {
                return Err(usage(format!(
                    "--for {}: use PROJECT/DESIGN IDs, such as acme/booking",
                    repr(design)
                )));
            }
        }
        if designs.len() > MAX_FOR {
            return Err(limit(&format!("a source names at most {MAX_FOR} designs")));
        }
        designs.sort();
        designs.dedup();
        let verification = Verification {
            provider,
            locator,
            track: track.into(),
            tag_prefix: input.tag_prefix.into(),
            channel: if input.prerelease {
                "prerelease"
            } else {
                "stable"
            }
            .into(),
            reference,
            paths,
            manifest_path,
            release_order: order.into(),
            selection_policy: release.then_some(SELECTION),
            verification_policy: POLICY,
        };
        Ok(Self {
            spec_digest: verification.digest(),
            verification,
            id,
            designs,
            registration: String::new(),
            registered_at: String::new(),
        })
    }
}

fn check_paths(paths: &[String], option: &str) -> Result<(), ReadError> {
    if let Some(path) = paths.iter().find(|path| !valid_path_syntax(path)) {
        return Err(usage(format!(
            "{option} {}: give a repository path such as crates/foo or src/lib.rs, with forward slashes and no wildcards",
            repr(path)
        )));
    }
    portable_paths(paths).map_err(|error| usage(format!("{option}: {error}")))
}

fn usage(detail: impl std::fmt::Display) -> ReadError {
    ReadError::refuse(format!("OAH_SOURCES_USAGE: {detail}"))
}

fn limit(detail: &str) -> ReadError {
    ReadError::refuse(format!("OAH_SOURCES_LIMIT: {detail}"))
}

fn locator(url: &str) -> Result<(&'static str, String), ReadError> {
    let invalid =
        |detail: &str| ReadError::refuse(format!("OAH_SOURCES_LOCATOR_INVALID: {detail}"));
    let bad_url = || invalid(&format!("{} is not a URL", repr(url)));
    if url.is_empty() {
        return Err(invalid(
            "give a https://github.com/<owner>/<repo> or https:// document URL",
        ));
    }
    if url.chars().any(|c| c <= ' ' || c == '\u{7f}') {
        return Err(invalid(
            "the URL holds a space, tab, line break or control character; paste it again without them",
        ));
    }
    let (before_fragment, fragment) = url.split_once('#').unwrap_or((url, ""));
    let (base, query) = before_fragment
        .split_once('?')
        .unwrap_or((before_fragment, ""));
    let (scheme, rest) = match base.split_once(':') {
        Some((scheme, rest))
            if scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"+-.".contains(&c)) =>
        {
            (scheme, rest)
        }
        _ => ("", base),
    };
    let (authority, path) = match rest.strip_prefix("//") {
        Some(rest) => rest
            .find('/')
            .map_or((rest, ""), |index| rest.split_at(index)),
        None => ("", rest),
    };
    if authority
        .chars()
        .filter(|c| !":@".contains(*c))
        .nfkc()
        .any(|c| "/?#@:".contains(c))
    {
        return Err(bad_url());
    }
    let (userinfo, hostport) = authority
        .rsplit_once('@')
        .map_or((false, authority), |(_, host)| (true, host));
    let (host, port) = if let Some((_, bracketed)) = hostport.split_once('[') {
        let (host, remainder) = bracketed.split_once(']').ok_or_else(bad_url)?;
        if host
            .split('%')
            .next()
            .unwrap_or("")
            .parse::<Ipv6Addr>()
            .is_err()
            && !host
                .strip_prefix('v')
                .and_then(|tail| tail.split_once('.'))
                .is_some_and(|(version, address)| {
                    !version.is_empty()
                        && version.bytes().all(|c| c.is_ascii_hexdigit())
                        && !address.is_empty()
                })
        {
            return Err(bad_url());
        }
        (host, remainder.split_once(':').map_or("", |(_, port)| port))
    } else {
        if hostport.contains(']') {
            return Err(bad_url());
        }
        hostport.split_once(':').unwrap_or((hostport, ""))
    };
    if !port.is_empty()
        && (!port.bytes().all(|c| c.is_ascii_digit()) || port.parse::<u16>().is_err())
    {
        return Err(bad_url());
    }
    let https = scheme.eq_ignore_ascii_case("https");
    let host = host.to_lowercase();
    if host == "github.com" {
        if !https || userinfo || !port.is_empty() || !query.is_empty() || !fragment.is_empty() {
            return Err(invalid(
                "a GitHub source is https://github.com/<owner>/<repo>, with no user name, port, query or fragment",
            ));
        }
        let path = path.trim_matches('/').to_ascii_lowercase();
        let (owner, repo) = path
            .split_once('/')
            .filter(|(_, repo)| !repo.contains('/'))
            .ok_or_else(|| {
                invalid("a GitHub source names one repository: https://github.com/<owner>/<repo>")
            })?;
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        let path = format!("{owner}/{repo}");
        if !valid_github_path(&path) {
            return Err(invalid("the owner or repository name is not a GitHub name"));
        }
        return Ok(("github", format!("https://github.com/{path}")));
    }
    if userinfo || !query.is_empty() || !fragment.is_empty() {
        return Err(invalid(
            "a document source has no user name, query or fragment",
        ));
    }
    if !https || !port.is_empty() {
        return Err(invalid(
            "a document source is a plain https URL on the default port",
        ));
    }
    if host.parse::<IpAddr>().is_ok() {
        return Err(invalid("a document source names a host, not an IP address"));
    }
    if !valid_locator("http", &host, "") {
        return Err(invalid("the host is not a public DNS name"));
    }
    let path = if path.is_empty() { "/" } else { path };
    if !valid_locator("http", &host, &path[1..]) {
        return Err(invalid(
            "the path must be printable ASCII (percent-encode other characters), up to 2,000 characters",
        ));
    }
    Ok(("http", format!("https://{host}{path}")))
}
