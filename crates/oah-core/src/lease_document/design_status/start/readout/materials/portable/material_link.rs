use super::{
    Proof,
    provenance::{Provenance, TIMES},
    require, same,
};
use serde_json::Value;

pub(super) fn validate(material: &Value, evidence: &Value, proven: &Provenance<'_>) -> Proof<()> {
    let snapshot = &evidence["snapshot"];
    let manifest = &snapshot["manifest"];
    let observed = &manifest["observed"];
    require(
        material["source"] == evidence["source"]
            && material["snapshot"] == snapshot["digest"]
            && material["spec_digest"] == evidence["spec_digest"],
        "material belongs to another source snapshot",
    )?;
    let checked = &material["checked"];
    require(
        checked["observation"] == evidence["provenance"]["observation_digest"],
        "material observation mismatch",
    )?;
    if !proven.observation.is_null() {
        require(
            TIMES
                .iter()
                .all(|key| checked[*key] == proven.observation[*key]),
            "material time mismatch",
        )?;
    }
    let reviewed = &material["reviewed"];
    require(
        reviewed["files"] == manifest["files"]
            && same(reviewed, observed, &[("commit", "commit"), ("ref", "ref")]),
        "reviewed membership differs from the manifest",
    )?;
    let license = &material["license"];
    if !license.is_null() {
        let rows = license["evidence"]
            .as_array()
            .ok_or("malformed material license membership")?;
        let source_license = &manifest["license"];
        let files = source_license["files"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        require(
            rows.iter().all(|row| {
                row.is_object()
                    && files.iter().any(|file| {
                        same(
                            row,
                            file,
                            &[("path", "path"), ("blob", "blob"), ("sha256", "sha256")],
                        )
                    })
            }) && same(
                license,
                source_license,
                &[
                    ("declared", "declared"),
                    ("scopes", "scopes"),
                    ("problems", "problems"),
                    ("notices", "notices"),
                ],
            ),
            "material license originals differ from the snapshot",
        )?;
    }
    if let Some(release) = proven
        .release
        .as_object()
        .filter(|release| !release.is_empty())
    {
        require(
            same(
                reviewed,
                proven.release,
                &[("tree", "tree"), ("tag_object", "tag_object")],
            ),
            "reviewed release object differs from the manifest",
        )?;
        require(
            release
                .iter()
                .all(|(key, value)| material["release"][key] == *value),
            "material release mismatch",
        )?;
    }
    Ok(())
}
