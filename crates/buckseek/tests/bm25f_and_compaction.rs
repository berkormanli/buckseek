//! Integration tests for true multi-field BM25F, Porter stemming, prefix matching,
//! Damerau-Levenshtein typo tolerance, `<mark>` snippets, threshold-triggered
//! auto-compaction, and client-side write batching.

use buckseek::{open_index, Document, IndexConfig, MemoryStore, Metric, SearchQuery};
use std::collections::BTreeMap;
use std::sync::Arc;

fn doc_with_fields(id: &str, title: &str, body: &str) -> Document {
    let mut fields = BTreeMap::new();
    fields.insert("title".to_string(), title.to_string());
    fields.insert("body".to_string(), body.to_string());
    Document {
        id: id.to_string(),
        text: None,
        fields: Some(fields),
        vector: None,
        metadata: None,
    }
}

#[tokio::test]
async fn test_bm25f_field_weights_and_override() {
    let store = Arc::new(MemoryStore::new());
    let mut idx = open_index(
        store,
        IndexConfig::default().dimensions(4).metric(Metric::Cosine),
    )
    .await
    .unwrap();

    idx.upsert(&[
        doc_with_fields(
            "body-only",
            "General Distributed Systems Notes",
            "A note that briefly mentions compaction twice during compaction cleanup.",
        ),
        doc_with_fields(
            "title-hit",
            "Segment Compaction Design",
            "Background merging of delta files into a compact base segment.",
        ),
    ])
    .await
    .unwrap();

    // Default weights: title=3.0, body=1.0 -> title-hit must win.
    let hits = idx
        .search(&SearchQuery::text("compaction").top_k(5))
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].id, "title-hit");
    assert!(hits[0].bm25_score.unwrap() > hits[1].bm25_score.unwrap());

    // Query-time override boosting body over title flips the ranking!
    let mut override_w = BTreeMap::new();
    override_w.insert("title".to_string(), 0.2);
    override_w.insert("body".to_string(), 5.0);
    let flipped = idx
        .search(
            &SearchQuery::text("compaction")
                .field_weights(override_w)
                .top_k(5),
        )
        .await
        .unwrap();
    assert_eq!(flipped[0].id, "body-only");
}

#[tokio::test]
async fn test_stemming_prefix_fuzzy_and_snippets() {
    let store = Arc::new(MemoryStore::new());
    let mut idx = open_index(
        store,
        IndexConfig::default().dimensions(4).metric(Metric::Cosine),
    )
    .await
    .unwrap();

    idx.upsert(&[
        doc_with_fields(
            "doc-stem",
            "Fast Indexing Engine",
            "Lots of introductory filler words before the core explanation arrives so snippet windowing must jump ahead. Buckseek indexes documents continuously and runs distributed queries against R2 buckets.",
        ),
        doc_with_fields(
            "doc-pfx",
            "Serverless Architecture",
            "Zero servers required to run hybrid search with quantized SQ8 vectors.",
        ),
    ])
    .await
    .unwrap();

    // Stemming: "indexed" matches "indexes" / "indexing"
    let stem_hits = idx
        .search(&SearchQuery::text("indexed").top_k(5))
        .await
        .unwrap();
    assert_eq!(stem_hits.len(), 1);
    assert_eq!(stem_hits[0].id, "doc-stem");
    let snip = stem_hits[0].snippet.as_deref().expect("expected snippet");
    assert!(snip.contains("<mark>indexes</mark>"), "got snippet: {snip}");

    // Prefix wildcard: "server*" matches "serverless" and "servers"
    let pfx_hits = idx
        .search(&SearchQuery::text("server*").top_k(5))
        .await
        .unwrap();
    assert_eq!(pfx_hits.len(), 1);
    assert_eq!(pfx_hits[0].id, "doc-pfx");
    assert!(pfx_hits[0]
        .snippet
        .as_deref()
        .unwrap()
        .contains("<mark>servers</mark>"));

    // Automatic prefix matching when len >= 3
    let auto_pfx = idx
        .search(&SearchQuery::text("quant").top_k(5))
        .await
        .unwrap();
    assert_eq!(auto_pfx.len(), 1);
    assert_eq!(auto_pfx[0].id, "doc-pfx");

    // Disable prefix matching
    let no_pfx = idx
        .search(
            &SearchQuery::text("quant")
                .prefix_matching(false)
                .fuzzy_max_edits(0)
                .top_k(5),
        )
        .await
        .unwrap();
    assert!(no_pfx.is_empty());

    // Typo tolerance: "bucksek" (1 deletion) and "serach" (1 transposition)
    let typo_hits = idx
        .search(&SearchQuery::text("bucksek").top_k(5))
        .await
        .unwrap();
    assert_eq!(typo_hits.len(), 1);
    assert_eq!(typo_hits[0].id, "doc-stem");

    let trans_hits = idx
        .search(&SearchQuery::text("serach").top_k(5))
        .await
        .unwrap();
    assert_eq!(trans_hits.len(), 1);
    assert_eq!(trans_hits[0].id, "doc-pfx");

    // Disabling fuzzy stops typo match
    let no_fuzzy = idx
        .search(&SearchQuery::text("bucksek").fuzzy_max_edits(0).top_k(5))
        .await
        .unwrap();
    assert!(no_fuzzy.is_empty());

    // Disabling snippets omits snippet
    let no_snip = idx
        .search(&SearchQuery::text("r2").include_snippets(false).top_k(5))
        .await
        .unwrap();
    assert_eq!(no_snip.len(), 1);
    assert!(no_snip[0].snippet.is_none());
}

#[tokio::test]
async fn test_threshold_auto_compaction() {
    let store = Arc::new(MemoryStore::new());
    let mut idx = open_index(
        store,
        IndexConfig::default()
            .dimensions(4)
            .compaction_threshold(4)
            .auto_compact(true),
    )
    .await
    .unwrap();

    for i in 0..4 {
        let res = idx
            .upsert(&[doc_with_fields(&format!("d-{i}"), &format!("Doc {i}"), "threshold test")])
            .await
            .unwrap();
        assert!(!res.compacted, "should not compact at delta count {}", i + 1);
    }
    assert_eq!(idx.manifest().delta_segments.len(), 4);

    // 5th upsert crosses threshold (> 4) -> auto-compacts into 1 base segment!
    let res5 = idx
        .upsert(&[doc_with_fields("d-4", "Doc 4", "threshold test")])
        .await
        .unwrap();
    assert!(res5.compacted, "expected auto-compaction on 5th delta");
    assert_eq!(idx.manifest().delta_segments.len(), 0);
    assert_eq!(idx.manifest().base_segments.len(), 1);
    assert_eq!(idx.manifest().total_docs, 5);

    // All 5 docs remain searchable and fields survived compaction!
    let hits = idx
        .search(&SearchQuery::text("threshold").top_k(10))
        .await
        .unwrap();
    assert_eq!(hits.len(), 5);

    // Verify auto_compact = false skips compaction
    let store2 = Arc::new(MemoryStore::new());
    let mut manual = open_index(
        store2,
        IndexConfig::default()
            .dimensions(4)
            .compaction_threshold(2)
            .auto_compact(false),
    )
    .await
    .unwrap();
    for i in 0..4 {
        let r = manual
            .upsert(&[doc_with_fields(&format!("m-{i}"), "Manual", "no auto compact")])
            .await
            .unwrap();
        assert!(!r.compacted);
    }
    assert_eq!(manual.manifest().delta_segments.len(), 4);
}

#[tokio::test]
async fn test_write_batching_queue_and_flush() {
    let store = Arc::new(MemoryStore::new());
    let mut idx = open_index(
        store,
        IndexConfig::default()
            .dimensions(4)
            .write_batch_size(20)
            .auto_compact(false),
    )
    .await
    .unwrap();

    let mut auto_flushes = 0usize;
    for i in 0..50 {
        let maybe_res = idx
            .queue_upsert(&[doc_with_fields(
                &format!("b-{i}"),
                &format!("Batch Item {i}"),
                "write batching verification",
            )])
            .await
            .unwrap();
        if let Some(res) = maybe_res {
            auto_flushes += 1;
            assert_eq!(res.docs_indexed, 20);
        }
    }
    assert_eq!(auto_flushes, 2);
    assert_eq!(idx.pending_count(), 10);
    assert_eq!(idx.manifest().delta_segments.len(), 2);

    let final_flush = idx.flush().await.unwrap();
    assert_eq!(final_flush.docs_indexed, 10);
    assert_eq!(idx.pending_count(), 0);
    assert_eq!(idx.manifest().delta_segments.len(), 3);
    assert_eq!(idx.manifest().total_docs, 50);

    // Flushing empty buffer is a safe no-op
    let noop = idx.flush().await.unwrap();
    assert_eq!(noop.docs_indexed, 0);

    let hits = idx
        .search(&SearchQuery::text("batching").top_k(100))
        .await
        .unwrap();
    assert_eq!(hits.len(), 50);
}
