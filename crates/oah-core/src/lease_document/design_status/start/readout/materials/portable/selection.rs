use super::super::Original;
use super::membership::rows;
use super::{Proof, require};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(super) fn verify(selection: &Value, selections: &Value, originals: &[Original]) -> Proof<()> {
    let advertisements = rows(&selections["advertisements"])?;
    let observations = selection["ref_observations"]
        .as_array()
        .filter(|items| items.len() == advertisements.len())
        .ok_or("release advertisement observations are incomplete")?;
    for (row, observed) in advertisements.iter().zip(observations) {
        let problem = "release advertisement original differs from its observation";
        require(row["round"] == observed["round"], problem)?;
        verify_chunks(
            row,
            (&observed["bytes"], &observed["raw_sha256"]),
            originals,
        )
        .ok_or(problem)?;
    }
    for row in rows(&selections["metadata"])? {
        verify_chunks(row, (&row["bytes"], &row["sha256"]), originals)
            .ok_or("release metadata original differs from its observation")?;
    }
    Ok(())
}

fn verify_chunks(
    row: &Value,
    (size, digest): (&Value, &Value),
    originals: &[Original],
) -> Option<()> {
    let expected = usize::try_from(size.as_u64()?).ok()?;
    let chunks = row["chunks"].as_array()?;
    let mut assembled = Sha256::new();
    let mut bytes = 0_usize;
    for chunk in chunks {
        let original = originals
            .iter()
            .find(|item| chunk.as_str() == Some(item.sha.as_str()))?;
        bytes = bytes.checked_add(original.text.len())?;
        if bytes > expected {
            return None;
        }
        assembled.update(original.text.as_bytes());
    }
    let hash: String = assembled
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    (bytes == expected && *digest == hash).then_some(())
}
