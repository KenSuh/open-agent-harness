use super::{BAD_DATA, Problem, Provider, github_origin, mutable_source, part};
use crate::app::agent_checks::config_home;
use crate::fsx;
use crate::net::trending::GitHubRepositoryName;
use crate::paths::canonical_folder;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::HashMap;
use std::io::Read as _;
use std::path::PathBuf;

const MANIFEST_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Marketplace {
    name: String,
    source: String,
    repo: Option<String>,
    install_location: Option<PathBuf>,
}

impl Marketplace {
    fn github_repository(&self) -> Option<GitHubRepositoryName<'_>> {
        if self.source != "github" {
            return None;
        }
        GitHubRepositoryName::parse(self.repo.as_deref()?)
    }
}

#[derive(Deserialize)]
struct Manifest {
    name: String,
    plugins: Vec<ManifestPlugin>,
}

#[derive(Deserialize)]
struct ManifestPlugin {
    name: String,
    source: Box<RawValue>,
}

impl Manifest {
    fn source(&self, target: &str) -> Option<&RawValue> {
        let mut plugins = self.plugins.iter().filter(|plugin| plugin.name == target);
        let plugin = plugins.next()?;
        plugins.next().is_none().then_some(plugin.source.as_ref())
    }
}

pub(super) struct SourceProof {
    pub(super) git_sha: Option<String>,
}

pub(super) struct RepositorySources<'a> {
    pub(super) repository: GitHubRepositoryName<'a>,
    markets: HashMap<String, Marketplace>,
    manifests: HashMap<String, Option<Manifest>>,
}

impl<'a> RepositorySources<'a> {
    pub(super) fn read(
        provider: &Provider<'_>,
        repository: GitHubRepositoryName<'a>,
    ) -> Result<Self, Problem> {
        let records: Vec<Marketplace> =
            provider.json(&["plugin", "marketplace", "list", "--json"])?;
        let mut markets = HashMap::new();
        for market in records {
            if !part(&market.name) || markets.insert(market.name.clone(), market).is_some() {
                return Err(BAD_DATA);
            }
        }
        Ok(Self {
            repository,
            markets,
            manifests: HashMap::new(),
        })
    }

    pub(super) fn proof(&self, market: &str, source: &RawValue) -> Option<SourceProof> {
        if !mutable_source(market) {
            return None;
        }
        let value = serde_json::from_str::<serde_json::Value>(source.get()).ok()?;
        let origin = if let Some(path) = value.as_str() {
            if !relative_path(path) {
                return None;
            }
            self.markets
                .get(market)
                .and_then(Marketplace::github_repository)
        } else {
            match value["source"].as_str() {
                Some("github") => value["repo"].as_str().and_then(GitHubRepositoryName::parse),
                Some("url") => value["url"].as_str().and_then(github_origin),
                _ => None,
            }
        }?;
        origin
            .as_str()
            .eq_ignore_ascii_case(self.repository.as_str())
            .then(|| SourceProof {
                git_sha: value["sha"]
                    .as_str()
                    .filter(|sha| {
                        sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
                    .map(str::to_owned),
            })
    }

    pub(super) fn manifest_matches(
        &mut self,
        provider: &Provider<'_>,
        market: &str,
        target: &str,
    ) -> bool {
        if !self.manifests.contains_key(market) {
            let manifest = self.read_manifest(provider, market);
            self.manifests.insert(market.to_owned(), manifest);
        }
        self.manifests
            .get(market)
            .and_then(Option::as_ref)
            .and_then(|manifest| manifest.source(target))
            .and_then(|source| self.proof(market, source))
            .is_some()
    }

    fn read_manifest(&self, provider: &Provider<'_>, market: &str) -> Option<Manifest> {
        if !mutable_source(market) {
            return None;
        }
        let record = self.markets.get(market)?;
        record.github_repository()?;
        let location = record.install_location.as_deref()?;
        let config = config_home(provider.env(), "CLAUDE_CONFIG_DIR", &[".claude"]).ok()?;
        let relative = ["plugins", "marketplaces", market]
            .iter()
            .collect::<PathBuf>();
        let root = canonical_folder(&config).ok()?.join(&relative);
        if location != root && location != config.join(&relative) {
            return None;
        }
        let folder = root.join(".claude-plugin");
        if canonical_folder(&folder).ok()? != folder {
            return None;
        }
        let (file, metadata) = fsx::open_regular(&folder.join("marketplace.json")).ok()?;
        if metadata.len() > MANIFEST_LIMIT {
            return None;
        }
        let mut contents = Vec::new();
        let read = file
            .take(MANIFEST_LIMIT + 1)
            .read_to_end(&mut contents)
            .ok()?;
        if u64::try_from(read).ok()? > MANIFEST_LIMIT {
            return None;
        }
        let manifest: Manifest = serde_json::from_slice(&contents).ok()?;
        (manifest.name == market).then_some(manifest)
    }
}

fn relative_path(path: &str) -> bool {
    if matches!(path, "." | "./") {
        return true;
    }
    let path = path.strip_prefix("./").unwrap_or(path);
    !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}
