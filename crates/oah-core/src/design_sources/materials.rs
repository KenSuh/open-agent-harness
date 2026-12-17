use std::cell::OnceCell;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::design_materials::{
    BuildError, MaterialSources, SourceHeads, SourceStatus, VerifiedEvidence, policy_digest,
};
use crate::intent::python_repr;
use crate::review::{
    json::{record_bytes, sha256_hex},
    license,
};

use super::portable::{self, BuildInput, Evidence, PortableError};
use super::{ReadError, Registry, SourceReader, SourceSpec, StateError, freshness};

const CORRUPT: &str = "OAH_SOURCES_STATE_CORRUPT";
const INVALID: &str = "OAH_SOURCES_EVIDENCE_INVALID";
const MISSING: &str = "OAH_SOURCES_EVIDENCE_MISSING";
const OBSERVATION_CHAIN: usize = 10_000;

impl SourceReader {
    /// Open one adapter per `design_materials::build` call, with the same time as its build options.
    /// Reads the configured license policy and saved source state. The caller owns
    /// the design view, selection parsing, output handling, and exit status.
    pub fn materials_at(&self, now: DateTime<Utc>) -> impl MaterialSources + '_ {
        MaterialsReader {
            reader: self,
            now,
            registry: OnceCell::new(),
        }
    }

    /// Export a verified envelope for a registered source and a locally stored snapshot.
    /// This operation reads state only and returns the envelope as a JSON value.
    pub fn portable(&self, source: &str, snapshot: &str) -> Result<Value, BuildError> {
        let spec = match self
            .registry()
            .map_err(|error| read_error(&error))?
            .remove(source)
        {
            Some(Some(spec)) => spec,
            Some(None) => {
                return Err(BuildError::new(
                    CORRUPT,
                    format!("the registry entry {} cannot be read", python_repr(source)),
                ));
            }
            None => {
                return Err(not_found(source));
            }
        };
        self.verified_portable(&spec, snapshot)
            .map(|(envelope, _)| envelope)
    }

    fn verified_portable(
        &self,
        spec: &SourceSpec,
        snapshot: &str,
    ) -> Result<(Value, Evidence), BuildError> {
        let source = &spec.id;
        let manifest = self
            .snapshot(snapshot)
            .map_err(state_error)?
            .ok_or_else(|| {
                BuildError::new(
                    MISSING,
                    format!("snapshot {snapshot} is not stored in this clone"),
                )
            })?;
        if manifest["spec_digest"] != spec.spec_digest {
            return Err(BuildError::new(
                "OAH_SOURCES_SOURCE_MISMATCH",
                format!("snapshot {snapshot} belongs to another registration of {source}"),
            ));
        }

        let head = self.head(spec).map_err(state_error)?.unwrap_or(Value::Null);
        let observation = self.material_observation(spec, &head, snapshot)?;
        let release = &manifest["observed"]["release"];
        let (mut release_record, mut selection) = (None, None);
        if !release.is_null() {
            let stored = |kind, key| {
                self.state
                    .record(kind, release[key].as_str().unwrap_or_default())
                    .map(|stored| stored.map(|(_, value)| value))
                    .map_err(state_error)
            };
            release_record = stored("release-observations", "release_observation")?;
            selection = stored("selections", "selection")?;
            let (Some(_), Some(proof)) = (&release_record, &selection) else {
                return Err(BuildError::new(
                    MISSING,
                    format!("the release observation of {snapshot} is not stored in this clone"),
                ));
            };
            // An explicit same-spec historical pin can predate the current registration.
            if (observation.is_some()
                || head["verified"]["snapshot"] == snapshot
                || head["discovered"]["snapshot"] == snapshot)
                && proof["source_registration"] != spec.registration
            {
                return Err(BuildError::new(
                    INVALID,
                    "the release selection does not belong to the current registration",
                ));
            }
        }

        let spec_record = serde_json::to_value(spec).expect("serializable source spec");
        let mut blob_error = None;
        let envelope = portable::build(
            BuildInput {
                source_id: source,
                spec: &spec_record,
                snapshot,
                manifest: &manifest,
                registration: Some(&spec.registration),
                observation: observation.as_ref(),
                release_observation: release_record.as_ref(),
                selection: selection.as_ref(),
            },
            |hash| match self.state.blob(hash) {
                Ok(data) => data,
                Err(error) => {
                    blob_error = Some(error);
                    None
                }
            },
        );
        if let Some(error) = blob_error {
            return Err(state_error(error));
        }
        let envelope = envelope.map_err(portable_error)?;
        let evidence = portable::verify(&envelope).map_err(portable_error)?;
        Ok((envelope, evidence))
    }

    fn material_observation(
        &self,
        spec: &SourceSpec,
        head: &Value,
        snapshot: &str,
    ) -> Result<Option<Value>, BuildError> {
        let mut found = None;
        let mut next = head["observation"].as_str().map(str::to_owned);
        for _ in 0..OBSERVATION_CHAIN {
            let Some(address) = next else { break };
            let record = self.observation(&address).map_err(state_error)?;
            if record["source"]["id"] != spec.id
                || record["source"]["registration"] != spec.registration
                || record["source"]["spec_digest"] != spec.spec_digest
            {
                return Err(BuildError::new(
                    INVALID,
                    format!("observation {address} does not belong to the current registration"),
                ));
            }
            next = record["previous"].as_str().map(str::to_owned);
            if found.is_none() && record["snapshot"] == snapshot {
                if record_digest(&record) != address {
                    return Err(BuildError::new(
                        INVALID,
                        format!("observation {address} does not match its canonical record"),
                    ));
                }
                found = Some(record);
            }
        }
        Ok(found)
    }
}

struct MaterialsReader<'a> {
    reader: &'a SourceReader,
    now: DateTime<Utc>,
    registry: OnceCell<Result<Registry, ReadError>>,
}

impl MaterialsReader<'_> {
    fn registry(&self) -> Result<&Registry, BuildError> {
        self.registry
            .get_or_init(|| self.reader.registry())
            .as_ref()
            .map_err(read_error)
    }
}

impl MaterialSources for MaterialsReader<'_> {
    fn license_allow(&self) -> &[String] {
        &self.reader.license_allow
    }

    fn check_registry(&self) -> Result<(), BuildError> {
        self.registry().map(|_| ())
    }

    fn status(&self, source: &str) -> Result<Option<SourceStatus>, BuildError> {
        let Some(Some(spec)) = self.registry()?.get(source) else {
            return Ok(None);
        };
        let (head, problem) = self
            .reader
            .status_head(spec)
            .map_err(|error| read_error(&error))?;
        let freshness = head.as_ref().map_or("unknown", |head| {
            freshness(head, self.now, self.reader.fresh_for)
        });
        let head = head.as_ref().unwrap_or(&Value::Null);
        Ok(Some(SourceStatus {
            spec_digest: spec.spec_digest.clone(),
            freshness: freshness.into(),
            problem,
            verified: pointer(head, "verified"),
            discovered: pointer(head, "discovered"),
        }))
    }

    fn heads(&self, source: &str) -> SourceHeads {
        let Some(Some(spec)) = self
            .reader
            .registry()
            .ok()
            .and_then(|mut entries| entries.remove(source))
        else {
            return SourceHeads::default();
        };
        let head = self.reader.head(&spec).ok().flatten();
        SourceHeads {
            registered_spec: Some(spec.spec_digest),
            verified: head.as_ref().and_then(|head| pointer(head, "verified")),
        }
    }

    fn verified_evidence(
        &self,
        source: &str,
        snapshot: &str,
        license_allow: &[String],
    ) -> Result<VerifiedEvidence, BuildError> {
        let Some(Some(spec)) = self.registry()?.get(source) else {
            return Err(not_found(source));
        };
        let (envelope, evidence) = self.reader.verified_portable(spec, snapshot)?;
        let mut facts = material_facts(&evidence, license_allow)?;
        Ok(VerifiedEvidence {
            envelope,
            reviewed: facts["reviewed"].take(),
            release: facts["release"].take(),
            license: facts["license"].take(),
        })
    }
}

fn pointer(head: &Value, name: &str) -> Option<String> {
    head[name]["snapshot"].as_str().map(str::to_owned)
}

fn not_found(source: &str) -> BuildError {
    BuildError::new(
        "OAH_SOURCES_NOT_FOUND",
        format!(
            "no registered source {}; oah sources list shows them",
            python_repr(source)
        ),
    )
}

fn read_error(error: &ReadError) -> BuildError {
    let text = error.to_string();
    let (code, detail) = text.split_once(": ").unwrap_or(("", &text));
    let code = match code {
        "OAH_STATE_IO" => "OAH_STATE_IO",
        "OAH_SOURCES_IO" => "OAH_SOURCES_IO",
        _ => CORRUPT,
    };
    BuildError::new(code, detail)
}

fn state_error(error: StateError) -> BuildError {
    read_error(&error.into())
}

fn portable_error(error: PortableError) -> BuildError {
    let code = error.code();
    let (PortableError::Invalid(detail) | PortableError::Missing(detail)) = error;
    BuildError::new(code, detail)
}

fn record_digest(record: &Value) -> String {
    format!("sha256:{}", sha256_hex(record_bytes(record).as_bytes()))
}

fn fields(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .map(|key| ((*key).into(), value[*key].clone()))
            .collect(),
    )
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// Derive the historical facts of a verified portable envelope under the supplied
/// license policy. Freshness and current heads must be read separately.
pub fn material_facts(evidence: &Evidence, allow: &[String]) -> Result<Value, BuildError> {
    let manifest = &evidence.manifest;
    let observed = &manifest["observed"];
    let document = &manifest["document"];
    let release = &observed["release"];
    let (reviewed, license) = if document.is_null() {
        let files = array(&manifest["files"])
            .iter()
            .map(|file| fields(file, &["path", "mode", "blob", "size", "sha256"]))
            .collect::<Vec<_>>();
        (
            json!({
                "commit": observed["commit"], "ref": observed["ref"], "tree": release["tree"],
                "tag_object": release["tag_object"], "files": files,
            }),
            license_facts(evidence, allow),
        )
    } else {
        (
            fields(
                document,
                &[
                    "url",
                    "final_url",
                    "content_type",
                    "bytes",
                    "sha256",
                    "text_sha256",
                    "text_bytes",
                ],
            ),
            Value::Null,
        )
    };
    let release_facts = if release.is_null() {
        Value::Null
    } else {
        let record = evidence
            .provenance
            .release_observation
            .as_ref()
            .ok_or_else(|| {
                BuildError::new(
                    INVALID,
                    "the release observation does not match the snapshot's release",
                )
            })?;
        let mut result = fields(
            release,
            &[
                "id",
                "tag",
                "tag_object",
                "commit",
                "tree",
                "prerelease",
                "published_at",
                "metadata_digest",
                "release_observation",
                "notes",
                "selection",
            ],
        );
        for key in ["created_at", "updated_at", "html_url"] {
            result[key] = record[key].clone();
        }
        let mut limitations: Vec<_> = array(&manifest["notices"])
            .iter()
            .filter_map(Value::as_str)
            .collect();
        limitations.sort_unstable();
        result["limitations"] = json!(limitations);
        result["channel"] = evidence.spec["channel"].clone();
        result
    };
    let observation = evidence.provenance.observation.as_ref();
    let mut checked = fields(
        observation.unwrap_or(&Value::Null),
        &["attempted_at", "observed_at", "verified_at", "confirmed_at"],
    );
    let verified = manifest["verified"]
        .as_bool()
        .ok_or_else(|| BuildError::new(INVALID, "the snapshot verification flag is malformed"))?;
    checked["observation"] = json!(observation.map(record_digest));
    checked["historical"] = json!(if verified && observation.is_some() {
        "verified"
    } else {
        "unverified"
    });
    let mut source = evidence
        .spec
        .as_object()
        .cloned()
        .ok_or_else(|| BuildError::new(INVALID, "the source spec is not complete"))?;
    source.insert("id".into(), json!(evidence.source_id));
    Ok(json!({
        "source": source, "spec_digest": evidence.spec_digest, "snapshot": evidence.snapshot,
        "observation": if verified { "verified" } else { "unverified" },
        "reviewed": reviewed, "release": release_facts, "license": license,
        "checked": checked, "portable_evidence_id": evidence.ident,
    }))
}

fn license_facts(evidence: &Evidence, allow: &[String]) -> Value {
    let saved = &evidence.manifest["license"];
    let verdict = license::verdict(Some(saved), &|sha| evidence.read(sha).map(<[u8]>::to_vec));
    let eligible = license::eligibility(&verdict, allow);
    let file_fields = &["path", "blob", "sha256"];
    let files = array(&saved["files"])
        .iter()
        .map(|file| {
            let mut entry = fields(file, file_fields);
            let text = verdict
                .files
                .iter()
                .rfind(|item| item.path.as_deref() == file["path"].as_str());
            entry["spdx"] = json!(text.and_then(|item| item.spdx.as_deref()));
            entry["strict"] = json!(text.is_some_and(|item| item.strict));
            entry
        })
        .collect::<Vec<_>>();
    let notices = array(&saved["notices"])
        .iter()
        .map(|file| fields(file, file_fields))
        .collect::<Vec<_>>();
    let alternatives = if verdict.form == license::LicenseForm::Choice {
        &verdict.ids[..]
    } else {
        &[]
    };
    json!({
        "form": verdict.form, "expression": verdict.expression, "ids": verdict.ids,
        "alternatives": alternatives, "strict": verdict.strict, "eligibility": eligible.status,
        "usable_under": eligible.usable_under, "policy": eligible.policy, "policy_digest": policy_digest(allow),
        "reason": eligible.reason, "evidence": files, "notices": notices, "declared": saved["declared"],
        "scopes": array(&saved["scopes"]), "problems": verdict.problems,
    })
}
