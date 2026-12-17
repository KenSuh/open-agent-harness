use serde_json::{Value, json};

use crate::lease_document::timestamp;

use super::{Proof, bare, exact, hex, require, same, saved_digest};

pub(super) const TIMES: &[&str] = &["attempted_at", "observed_at", "confirmed_at", "verified_at"];
const BASE: &[&str] = &[
    "claim",
    "registration",
    "observation",
    "observation_digest",
    "release_observation",
    "release_observation_digest",
];

pub(super) struct Provenance<'a> {
    pub observation: &'a Value,
    pub selection: &'a Value,
    pub release: &'a Value,
}

pub(super) fn validate<'a>(evidence: &'a Value, spec: &Value) -> Proof<Provenance<'a>> {
    let snapshot = &evidence["snapshot"];
    let provenance = &evidence["provenance"];
    let historical_shape = exact(provenance, BASE);
    let extended = BASE
        .iter()
        .copied()
        .chain(["selection", "selection_digest"])
        .collect::<Vec<_>>();
    require(
        (historical_shape || exact(provenance, &extended))
            && provenance["claim"] == "local-observation",
        "malformed provenance",
    )?;
    let observation = &provenance["observation"];
    validate_observation(evidence, spec, observation, provenance)?;

    let release = &snapshot["manifest"]["observed"]["release"];
    let has_release =
        !release.is_null() && !release.as_object().is_some_and(serde_json::Map::is_empty);
    let release_record = &provenance["release_observation"];
    let release_digest = &provenance["release_observation_digest"];
    if has_release {
        require(
            release.is_object()
                && release_record["kind"] == "oah-release-observation"
                && release_record["version"].as_u64() == Some(1)
                && *release_digest == saved_digest(release_record)
                && *release_digest == release["release_observation"]
                && release_record["spec_digest"] == evidence["spec_digest"]
                && same(
                    release_record,
                    release,
                    &[
                        ("metadata_digest", "metadata_digest"),
                        ("release_id", "id"),
                        ("tag", "tag"),
                        ("notes", "notes"),
                    ],
                ),
            "release observation mismatch",
        )?;
    } else {
        require(
            release_record.is_null() && release_digest.is_null(),
            "release provenance without a release",
        )?;
    }
    let selection = &provenance["selection"];
    let selection_digest = &provenance["selection_digest"];
    if !selection.is_null() {
        require(
            selection["kind"] == "oah-release-selection"
                && selection["version"].as_u64() == Some(2)
                && *selection_digest == saved_digest(selection)
                && selection["source_registration"] == provenance["registration"]
                && selection["spec_digest"] == evidence["spec_digest"]
                && selection["policy"]["version"] == spec["selection_policy"],
            "release selection identity mismatch",
        )?;
        require(
            !observation.is_null()
                && observation["selection_observation"] == *selection_digest
                && !release.is_null()
                && release["selection"] == *selection_digest,
            "release selection provenance mismatch",
        )?;
        require(
            same(
                &selection["selected"],
                release,
                &[
                    ("release_id", "id"),
                    ("tag", "tag"),
                    ("tag_object", "tag_object"),
                    ("peeled_commit", "commit"),
                    ("fetched_commit", "commit"),
                    ("tree_digest", "tree"),
                    ("release_observation_digest", "release_observation"),
                ],
            ),
            "selected release differs from snapshot",
        )?;
    } else {
        require(
            selection_digest.is_null(),
            "a selection digest has no supplied selection record",
        )?;
        if !historical_shape {
            require(
                !has_release || release["selection"].is_null(),
                "selected release provenance is missing",
            )?;
        } else if has_release && !release["selection"].is_null() {
            require(
                !observation.is_null()
                    && observation["selection_observation"] == release["selection"]
                    && bare(&release["selection"]).is_some(),
                "historical release selection links disagree",
            )?;
        }
    }
    Ok(Provenance {
        observation,
        selection,
        release,
    })
}

fn validate_observation(
    evidence: &Value,
    spec: &Value,
    observation: &Value,
    provenance: &Value,
) -> Proof<()> {
    if observation.is_null() {
        return require(
            provenance["observation_digest"].is_null(),
            "missing observation record",
        );
    }
    require(
        exact(
            observation,
            &[
                "version",
                "kind",
                "source",
                "snapshot",
                "outcome",
                "head_generation",
                "attempted_at",
                "observed_at",
                "confirmed_at",
                "verified_at",
                "previous",
                "selection_observation",
                "verification_policy",
            ],
        ) && observation["kind"] == "oah-source-observation"
            && observation["version"].as_u64() == Some(1)
            && matches!(
                observation["outcome"].as_str(),
                Some("established" | "confirmed" | "recovered")
            )
            && observation["head_generation"]
                .as_u64()
                .is_some_and(|n| n > 0)
            && observation["verification_policy"] == spec["verification_policy"],
        "malformed observation",
    )?;
    let registration = &provenance["registration"];
    require(
        observation["source"]
            == json!({"id": evidence["source"]["id"], "registration": registration,
        "spec_digest": evidence["spec_digest"]})
            && registration.as_str().is_some_and(|s| hex(s, 32))
            && observation["snapshot"] == evidence["snapshot"]["digest"]
            && provenance["observation_digest"] == saved_digest(observation),
        "observation registration or snapshot mismatch",
    )?;
    require(
        TIMES.iter().all(|key| {
            observation[*key]
                .as_str()
                .is_some_and(|time| time.ends_with("+00:00") && timestamp::valid(time.as_bytes()))
        }),
        "invalid observation time",
    )?;
    require(
        ["previous", "selection_observation"]
            .iter()
            .all(|key| observation[*key].is_null() || bare(&observation[*key]).is_some()),
        "invalid provenance record link",
    )
}
