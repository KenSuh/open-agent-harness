mod destination;
mod identity;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(crate) mod impact;
mod policy;
mod record;

use self::destination::{Binding, Settings};
use self::identity::Project;
use self::policy::{POLICIES, Policy, ascii_json_digest, by_name};
use self::record::Record;
use super::jev_device_keys::{SlotError, has_device_key, read_probe_key};
use super::jev_probe::{answer_fields, noul_probability};
use super::{jev_auto, runner::RunnerError};
use crate::Error;
use crate::app::Ctx;
use crate::config::{ConfigError, SourceConfig, SourceTable, SourceValue, Value as ConfigValue};
use crate::dto::{
    JevApprovalScope as Scope, JevConsent, JevDestination, JevDestinationKind, JevDeviceKey,
    JevInput, JevResult,
};
use crate::net::jev_probe::{self as wire, WikiJevBatch};
use crate::net::{Client, Token};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use subtle::ConstantTimeEq;

pub(crate) use wire::WikiJevDocument;

pub(crate) enum WikiJevInput<'a> {
    Status,
    Judge {
        approved: bool,
        documents: &'a [WikiJevDocument<'a>],
    },
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct WikiJevReply {
    pub(crate) ok: bool,
    pub(crate) status: WikiJevState,
    pub(crate) supported: Vec<bool>,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum WikiJevState {
    Ready,
    Used,
    Off,
    Unavailable,
}

impl WikiJevReply {
    pub(crate) fn state(status: WikiJevState) -> Self {
        Self {
            ok: true,
            status,
            supported: Vec::new(),
        }
    }
}

pub(crate) fn wiki_classification(
    ctx: &Ctx<'_>,
    root: &Path,
    input: WikiJevInput<'_>,
) -> Result<WikiJevReply, Error> {
    wiki_classification_with(ctx, root, input, || {
        read_probe_key(ctx.env, ctx.cancel).ok().flatten()
    })
}

fn wiki_classification_with(
    ctx: &Ctx<'_>,
    root: &Path,
    input: WikiJevInput<'_>,
    device_key: impl FnOnce() -> Option<Token>,
) -> Result<WikiJevReply, Error> {
    use WikiJevState::{Off, Ready, Unavailable, Used};
    ctx.cancel.check()?;
    let batch = match input {
        WikiJevInput::Status => None,
        WikiJevInput::Judge {
            approved,
            documents,
        } => {
            let batch = WikiJevBatch::new(documents).ok_or(RunnerError::Request)?;
            if !approved {
                return Ok(WikiJevReply::state(Off));
            }
            Some(batch)
        }
    };
    let unavailable = || WikiJevReply::state(Unavailable);
    let Some(current) = checked_consent(ctx, root)? else {
        return Ok(unavailable());
    };
    if matches!(current.consent, JevConsent::None | JevConsent::Disabled) {
        return Ok(WikiJevReply::state(Off));
    }
    let Ok(target) = current.settings else {
        return Ok(unavailable());
    };
    if !matches!(current.consent, JevConsent::Enabled) || !target.official {
        return Ok(unavailable());
    }
    ctx.cancel.check()?;
    let key = device_key();
    ctx.cancel.check()?;
    let Some(key) = key else {
        return Ok(unavailable());
    };
    let Some(batch) = batch else {
        return Ok(WikiJevReply::state(Ready));
    };
    let request = wire::wiki_request(&key, &target.binding.model, &batch);
    drop(key);
    let transport = ctx.session.transport();
    ctx.cancel.check()?;
    let reply = Client::new(transport.as_ref()).send(&request);
    ctx.cancel.check()?;
    let supported = reply
        .ok()
        .filter(|reply| (200..300).contains(&reply.status))
        .and_then(|reply| wiki_support(&reply.body, batch.len()));
    Ok(match supported {
        Some(supported) => WikiJevReply {
            supported,
            ..WikiJevReply::state(Used)
        },
        None => unavailable(),
    })
}

fn wiki_support(body: &[u8], count: usize) -> Option<Vec<bool>> {
    let answers = answer_fields(body)?;
    if answers.len() != count {
        return None;
    }
    (0..count)
        .map(|index| {
            let answer = answers.get(&format!("d{index}"))?;
            Some(noul_probability(answer, true)? >= 0.7)
        })
        .collect()
}

pub(crate) fn device_available(ctx: &Ctx<'_>) -> bool {
    has_device_key(ctx.env, ctx.cancel)
}

pub(crate) fn rerank_settings(config: &SourceConfig) -> Result<SourceTable, ConfigError> {
    config.section("rerank", &destination::defaults().into())
}

pub(crate) struct RerankAdmission {
    pub model: String,
    automatic: bool,
}

pub(crate) fn admit_rerank(
    ctx: &Ctx<'_>,
    root: &Path,
    config: &SourceConfig,
    settings: &SourceTable,
    scope: Scope,
) -> Result<RerankAdmission, &'static str> {
    let enabled = matches!(settings.get("enabled"),
        Some(SourceValue::Value(value)) if matches!(value.value(), ConfigValue::Boolean(true)));
    let configured_provider = destination::text(settings, "provider", "");
    let provider = configured_provider.trim();
    let automatic = !(enabled && configured_provider == "typesafe")
        && matches!(configured_provider.as_str(), "" | "typesafe")
        && config
            .file()
            .values()
            .get("rerank")
            .and_then(ConfigValue::as_table)
            .and_then(|table| table.get("enabled"))
            .is_none_or(|value| matches!(value, ConfigValue::Boolean(true)))
        && jev_auto::device_folder(ctx.env)
            .as_deref()
            .and_then(jev_auto::read_auto)
            == Some(true);
    if !enabled && !automatic {
        return Err("not-enabled");
    }
    if provider.is_empty() && !automatic {
        return Err("not-configured");
    }
    if !matches!(provider, "" | "typesafe") {
        return Err("unknown-provider");
    }
    let (binding, official) = destination::destination(settings)?;
    if !official {
        return Err("destination");
    }
    let consent = checked_consent(ctx, root)
        .ok()
        .flatten()
        .ok_or("device-state")?;
    if !consent
        .settings
        .as_ref()
        .is_ok_and(|settings| settings.binding == binding)
    {
        return Err("consent-stale");
    }
    if automatic
        && !consent
            .settings
            .as_ref()
            .is_ok_and(|settings| settings.allows_auto)
    {
        return Err(if enabled {
            "not-configured"
        } else {
            "not-enabled"
        });
    }
    if !consent.official_scope_granted(scope) {
        return Err(match consent.consent {
            JevConsent::Disabled => "consent-revoked",
            JevConsent::DeviceState => "device-state",
            JevConsent::ConsentStale
                if consent
                    .scopes
                    .iter()
                    .any(|(policy, _)| policy.scope == scope) =>
            {
                "consent-stale"
            }
            _ => "no-consent",
        });
    }
    Ok(RerankAdmission {
        model: binding.model,
        automatic,
    })
}

#[cfg(test)]
thread_local! {
    static THREAD_KEY_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_thread_key_lookups() {
    THREAD_KEY_LOOKUPS.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn thread_key_lookups() -> usize {
    THREAD_KEY_LOOKUPS.with(|count| count.get())
}

impl RerankAdmission {
    pub(crate) fn key(&self, ctx: &Ctx<'_>) -> Result<Token, &'static str> {
        #[cfg(test)]
        THREAD_KEY_LOOKUPS.with(|count| count.set(count.get() + 1));
        approved_key(ctx, self.automatic, || read_probe_key(ctx.env, ctx.cancel))
    }
}

pub(crate) fn design_stage_env(
    ctx: &Ctx<'_>,
    root: &Path,
    settings: &SourceTable,
) -> Result<(String, Token), &'static str> {
    let enabled = matches!(settings.get("enabled"),
        Some(SourceValue::Value(value)) if value.value().as_bool() == Some(true));
    if !enabled {
        return Err("not-enabled");
    }
    match destination::text(settings, "provider", "").trim() {
        "" => return Err("not-configured"),
        "typesafe" => {}
        _ => return Err("unknown-provider"),
    }
    let (binding, official) = destination::destination(settings).map_err(|_| "destination")?;
    if !official {
        return Err("destination");
    }
    let consent = checked_consent(ctx, root).ok().flatten().ok_or("no key")?;
    if matches!(
        consent.consent,
        JevConsent::Disabled | JevConsent::DeviceState
    ) {
        return Err("no key");
    }
    let key = ctx.env.non_empty(&binding.key_name).ok_or("no key")?;
    let key = key
        .to_str()
        .and_then(Token::new)
        .ok_or("error:invalid-header")?;
    Ok((binding.model, key))
}

fn approved_key(
    ctx: &Ctx<'_>,
    automatic: bool,
    device_key: impl FnOnce() -> Result<Option<Token>, SlotError>,
) -> Result<Token, &'static str> {
    if !automatic && let Some(value) = ctx.env.non_empty(super::jev_device_keys::KEY_NAME) {
        return value
            .to_str()
            .and_then(Token::new)
            .ok_or("error:invalid-header");
    }
    match device_key() {
        Ok(Some(key)) => Ok(key),
        Ok(None) | Err(SlotError::Device(JevDeviceKey::Missing)) => Err("no key"),
        Err(SlotError::Device(JevDeviceKey::Locked)) => Err("key-locked"),
        Err(SlotError::Device(JevDeviceKey::Denied)) => Err("key-denied"),
        Err(_) => Err("key-store-unavailable"),
    }
}

pub(crate) struct Action {
    reply: JevResult,
    write: Option<(PathBuf, Project, Value)>,
}

impl From<JevResult> for Action {
    fn from(reply: JevResult) -> Self {
        Self { reply, write: None }
    }
}

impl Action {
    pub(crate) fn finish(self) -> JevResult {
        if let Some((folder, project, fields)) = self.write
            && record::write(&folder, &project.identity, fields).is_err()
        {
            return JevResult::new(false, "device-state");
        }
        self.reply
    }
}

pub(crate) fn run(
    ctx: &Ctx<'_>,
    root: &Path,
    input: &JevInput,
    device_available: impl FnOnce() -> bool,
) -> Result<Action, Error> {
    ctx.cancel.check()?;
    let preview;
    let verified;
    let selected = match input {
        JevInput::Status => {
            let Some(consent) = checked_consent(ctx, root)? else {
                return Ok(refusal("internal"));
            };
            return Ok(consent.reply(ctx, device_available)?.into());
        }
        JevInput::Prepare { scopes } => {
            let scopes = scopes.as_deref().unwrap_or(&[Scope::Impact]);
            if scopes.is_empty()
                || scopes.len() > POLICIES.len()
                || scopes
                    .iter()
                    .enumerate()
                    .any(|(index, scope)| scopes[..index].contains(scope))
            {
                return Err(RunnerError::Request.into());
            }
            preview = scopes
                .iter()
                .map(|scope| {
                    POLICIES
                        .iter()
                        .find(|policy| &policy.scope == scope)
                        .unwrap()
                })
                .collect::<Vec<_>>();
            Some(preview.as_slice())
        }
        JevInput::Enable { token } => {
            if !JevInput::valid_token_handoff(token) {
                return Err(RunnerError::Request.into());
            }
            let Some(scopes) = token_scopes(token) else {
                return Ok(refusal("preview-changed"));
            };
            verified = scopes;
            Some(verified.as_slice())
        }
        JevInput::Disable => None,
        _ => return Err(RunnerError::Request.into()),
    };
    let project = Project::find(ctx.env, ctx.cancel, root);
    ctx.cancel.check()?;
    let Some(project) = project else {
        return Ok(refusal("internal"));
    };
    let Ok(Some(folder)) = project.device_folder(ctx.env) else {
        return Ok(refusal("device-state"));
    };
    let Some(scopes) = selected else {
        return Ok(Action {
            reply: JevResult::new(true, "disabled"),
            write: Some((folder, project, json!({"state": "disabled"}))),
        });
    };
    let settings = match Settings::read(&project.root) {
        Ok(current) if current.official => current,
        Ok(_) => return Ok(refusal("destination")),
        Err(problem) => return Ok(refusal(problem)),
    };
    let current = token(&project, &settings.binding, scopes);
    if let JevInput::Enable { token: handoff } = input {
        if !bool::from(handoff.as_bytes().ct_eq(current.as_bytes())) {
            return Ok(refusal("preview-changed"));
        }
        let digests = scopes
            .iter()
            .map(|scope| (scope.name.to_owned(), json!(scope.digest())))
            .collect::<serde_json::Map<_, _>>();
        Ok(Action {
            reply: JevResult {
                scopes: Some(scopes.iter().map(|scope| scope.status(true)).collect()),
                ..JevResult::new(true, "enabled")
            },
            write: Some((
                folder,
                project,
                json!({"state": "enabled", "destination": settings.binding, "scopes": digests}),
            )),
        })
    } else {
        Ok(JevResult {
            token: Some(current),
            destination: Some(settings.reply()),
            scopes: Some(scopes.iter().map(|scope| scope.preview()).collect()),
            ..JevResult::new(true, "ready")
        }
        .into())
    }
}

fn refusal(status: &'static str) -> Action {
    JevResult::new(false, status).into()
}

pub(crate) struct CheckedConsent {
    settings: Result<Settings, &'static str>,
    consent: JevConsent,
    scopes: Vec<(&'static Policy, bool)>,
    device_folder: Option<PathBuf>,
}

pub(crate) fn checked_consent(ctx: &Ctx<'_>, root: &Path) -> Result<Option<CheckedConsent>, Error> {
    ctx.cancel.check()?;
    let project = Project::find(ctx.env, ctx.cancel, root);
    ctx.cancel.check()?;
    let Some(project) = project else {
        return Ok(None);
    };
    let settings = Settings::read(&project.root);
    Ok(Some(consent_for(ctx, &project, settings)))
}

fn consent_for(
    ctx: &Ctx<'_>,
    project: &Project,
    settings: Result<Settings, &'static str>,
) -> CheckedConsent {
    let device = project.device_folder(ctx.env);
    let mut scopes = Vec::new();
    let record = match &device {
        Ok(Some(folder)) => record::read(folder, &project.identity),
        Ok(None) => Ok(Record::Absent),
        Err(()) => Err(()),
    };
    let consent = match record {
        Ok(Record::Absent) => JevConsent::None,
        Ok(Record::Disabled) => JevConsent::Disabled,
        Err(()) => JevConsent::DeviceState,
        Ok(Record::Enabled {
            binding,
            scopes: approved,
        }) => {
            let same = settings
                .as_ref()
                .is_ok_and(|target| target.binding == binding);
            for (policy, saved) in approved {
                scopes.push((policy, same && saved == policy.digest()));
            }
            if scopes.iter().all(|&(_, granted)| granted) {
                JevConsent::Enabled
            } else {
                JevConsent::ConsentStale
            }
        }
    };
    CheckedConsent {
        settings,
        consent,
        scopes,
        device_folder: device.ok().flatten(),
    }
}

impl CheckedConsent {
    pub(crate) fn official_scope_granted(&self, scope: Scope) -> bool {
        self.settings
            .as_ref()
            .is_ok_and(|settings| settings.official)
            && self
                .scopes
                .iter()
                .any(|(policy, granted)| policy.scope == scope && *granted)
    }

    fn reply(
        self,
        ctx: &Ctx<'_>,
        device_available: impl FnOnce() -> bool,
    ) -> Result<JevResult, Error> {
        let status = self.settings.as_ref().err().copied().unwrap_or("ok");
        let mut result = JevResult {
            destination: Some(self.settings.as_ref().map_or_else(
                |_| JevDestination {
                    kind: JevDestinationKind::Refused,
                    url: String::new(),
                    model: String::new(),
                },
                Settings::reply,
            )),
            scopes: Some(
                self.scopes
                    .iter()
                    .map(|(policy, granted)| policy.status(*granted))
                    .collect(),
            ),
            ..JevResult::new(status == "ok", status)
        };
        if let Ok(settings) = &self.settings {
            let enabled = jev_auto::device_folder(ctx.env)
                .as_deref()
                .and_then(jev_auto::read_auto)
                == Some(true);
            let mut active = Vec::new();
            if enabled
                && settings.allows_auto
                && settings.official
                && self.device_folder.as_deref().and_then(jev_auto::read_auto) == Some(true)
                && self.scopes.iter().any(|&(_, granted)| granted)
            {
                ctx.cancel.check()?;
                if device_available() {
                    active.extend(POLICIES.iter().filter_map(|policy| {
                        (self.official_scope_granted(policy.scope)
                            && (policy.scope != Scope::Impact || settings.allows_auto_impact))
                            .then_some(policy.scope)
                    }));
                }
            }
            result.auto_enabled = Some(enabled);
            result.active_scopes = Some(active);
        }
        result.consent = Some(self.consent);
        Ok(result)
    }
}

fn token_scopes(token: &str) -> Option<Vec<&'static Policy>> {
    let (names, digest) = token.strip_prefix("v1:")?.split_once(':')?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    let mut scopes: Vec<&Policy> = Vec::new();
    for name in names.split(',') {
        let scope = by_name(name)?;
        if scopes.iter().any(|selected| selected.scope == scope.scope) {
            return None;
        }
        scopes.push(scope);
    }
    Some(scopes)
}

fn token(project: &Project, binding: &Binding, scopes: &[&Policy]) -> String {
    let mut scopes = scopes.to_vec();
    scopes.sort_unstable_by_key(|scope| scope.name);
    let digests: Vec<_> = scopes
        .iter()
        .map(|scope| (scope.name, scope.digest()))
        .collect();
    let names = scopes
        .iter()
        .map(|scope| scope.name)
        .collect::<Vec<_>>()
        .join(",");
    let digest = ascii_json_digest(&json!([
        record::SCHEMA,
        project.identity.id,
        binding.url,
        binding.key_name,
        binding.model,
        digests,
    ]));
    format!("v1:{names}:{digest}")
}

#[cfg(test)]
mod wiki_tests;
