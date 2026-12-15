use serde_json::json;

use super::*;

#[test]
fn sync_requires_the_mirror_commit_from_a_single_source() {
    let commit = "d55f34457048d9b4f490acc2d8f75932a012777c";
    for verified in [
        json!({"target_commit": commit}),
        json!({"sources": [{"watermark": {"indexed_through": {"commit": commit}}}]}),
    ] {
        assert_eq!(check_sync(&verified, commit), Ok(()));
    }
    for incomplete in [
        json!({"sync_status": "ok"}),
        json!({"target_commit": commit, "watermark": {"indexed_through": {"commit": "different"}}}),
        json!({"sources": [{"target_commit": commit}, {"target_commit": commit}]}),
    ] {
        assert_eq!(check_sync(&incomplete, commit), Err(Reason::SyncCommit));
    }
}

#[test]
fn counts_distinguish_failed_rounds_from_incomplete_stats() {
    assert_eq!(
        embedding_round(&json!({"embedded": 1, "failures": 2})),
        Err(Reason::EmbedFailures(2))
    );
    assert_eq!(
        embedding_round(&json!({"embedded": true})),
        Err(Reason::Counts)
    );
    assert_eq!(
        verified(&json!({"page_count": 2, "chunk_count": 4, "embedded_count": 3})),
        Err(Reason::PartialIndex {
            chunks: 4,
            embedded: 3
        })
    );
    assert_eq!(
        verified(&json!({"page_count": 1, "chunk_count": 0, "embedded_count": 0})),
        Err(Reason::EmptyIndex)
    );
}

#[test]
fn banner_recovery_keeps_the_native_json_profile() {
    assert_eq!(
        json(b"progress\n{\"embedded\":0}\n"),
        Ok(json!({"embedded": 0}))
    );
    assert_eq!(
        json(b"progress\n{\"embedded\":0}\n{\"embedded\":18446744073709551616}\n"),
        Err(Reason::Json)
    );
}
