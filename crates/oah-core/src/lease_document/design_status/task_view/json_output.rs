use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::{Map, Value};

pub(super) struct Ordered<'a>(pub &'a Value);

impl Serialize for Ordered<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Array(items) => serializer.collect_seq(items.iter().map(Ordered)),
            Value::Object(fields) => {
                let order = field_order(fields);
                let mut map = serializer.serialize_map(Some(fields.len()))?;
                for key in order.split_whitespace() {
                    if let Some(value) = fields.get(key) {
                        map.serialize_entry(key, &Ordered(value))?;
                    }
                }
                for (key, value) in fields {
                    if !order.split_whitespace().any(|known| known == key) {
                        map.serialize_entry(key, &Ordered(value))?;
                    }
                }
                map.end()
            }
            value => value.serialize(serializer),
        }
    }
}

fn field_order(fields: &Map<String, Value>) -> &'static str {
    let has = |key| fields.contains_key(key);
    if has("fingerprint") {
        "version state code task evidence_key accepted working page_state source freshness fingerprint limit included shared omitted block_bytes block_sha256 delivered inline_complete receiving transport"
    } else if has("draft_ack") {
        "version task_identity basis binding carried draft_ack"
    } else if has("repo_common_identity") {
        "repo_common_identity task_id task_instance_id"
    } else if has("decision_id") {
        "kind to from basis viewed reason actor at decision_id authority"
    } else if has("selection") {
        "version selection task_identity task_basis_digest view delivered whole_parts_inline block block_bytes block_sha256 parts read_plan omitted_inline receiving limits bundle_bytes problems"
    } else if has("authority_observation") {
        "accepted working authority_observation"
    } else if has("page_state") {
        "source freshness page_state"
    } else if has("manifest_sha256") {
        "version target_identity bundle_identity files manifest_sha256"
    } else if has("profile") {
        "version task_identity task_basis_digest run root engine operation profile"
    } else if has("read_method") {
        "id kind roles bytes sha256 verified_relative_file read_method chunk_limit access read_obligation required_slices"
    } else if has("original_part_file") {
        "roles ref part original_bytes original_sha256 mode semantic_sha256 original_part_file"
    } else if has("blob_id") {
        "ref part blob_id bytes sha256 reason"
    } else if has("preflight") {
        "preflight provided semantic_inline_provided references_offered reference_delivery observed_reads model_directed_observation application_evidence delivered"
    } else if has("inline_bytes") {
        "inline_bytes bundle_bytes entries"
    } else if has("project") {
        "project uid design revision digest"
    } else if has("same_as") {
        "revision part digest same_as"
    } else if has("role") {
        "role revision part digest bytes mode reason evidence blob blob_kind"
    } else {
        "revision digest accepted working"
    }
}
