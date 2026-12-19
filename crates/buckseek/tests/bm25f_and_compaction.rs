//! Integration tests for true multi-field BM25F, Porter stemming, prefix matching,
//! FST Levenshtein typo tolerance, `<mark>` snippets, per-index TextAnalyzer (English,
//! Simple, Turkish), Wire Format v2 / v1 backwards compatibility, non-blocking background
//! auto-compaction, and client-side write batching.

use async_trait::async_trait;
use buckseek::{
    open_index, Document, IndexConfig, MemoryStore, Metric, RangeStore, SearchQuery, StoredObject,
    TextAnalyzer,
};
use buckseek_core::bidx::{BidxHeader, BIDX_VERSION, FLAG_FLAT_SMALL_SEGMENT};
use buckseek_core::types::{FormatConfig, Quantization, SPEC_VERSION};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct DelayedCompactStore {
    inner: MemoryStore,
    base_put_delay: Duration,
}

#[async_trait]
impl RangeStore for DelayedCompactStore {
    async fn get(&self, key: &str) -> buckseek::Result<Option<StoredObject>> {
        self.inner.get(key).await
    }
    async fn get_if_none_match(&self, key: &str, etag: &str) -> buckseek::Result<Option<StoredObject>> {
        self.inner.get_if_none_match(key, etag).await
    }
    async fn get_range(&self, key: &str, offset: u64, len: u64) -> buckseek::Result<Vec<u8>> {
        self.inner.get_range(key, offset, len).await
    }
    async fn get_suffix(&self, key: &str, suffix_len: u64) -> buckseek::Result<Vec<u8>> {
        self.inner.get_suffix(key, suffix_len).await
    }
    async fn put(&self, key: &str, data: Vec<u8>) -> buckseek::Result<String> {
        if key.starts_with("segments/base/") {
            tokio::time::sleep(self.base_put_delay).await;
        }
        self.inner.put(key, data).await
    }
    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> buckseek::Result<Option<String>> {
        self.inner.put_if_not_exists(key, data).await
    }
    async fn put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> buckseek::Result<Option<String>> {
        self.inner.put_if_match(key, etag, data).await
    }
    async fn delete(&self, key: &str) -> buckseek::Result<()> {
        self.inner.delete(key).await
    }
}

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
async fn test_turkish_and_simple_analyzers_end_to_end() {
    // Turkish analyzer: İ->i, I->ı, no English stemming
    let tr_store = Arc::new(MemoryStore::new());
    let mut tr_idx = open_index(
        tr_store,
        IndexConfig::default()
            .dimensions(4)
            .analyzer(TextAnalyzer::Turkish),
    )
    .await
    .unwrap();
    assert_eq!(tr_idx.format().spec_version, SPEC_VERSION);
    assert_eq!(tr_idx.format().effective_analyzer(), TextAnalyzer::Turkish);

    tr_idx
        .upsert(&[
            doc_with_fields(
                "tr-1",
                "İSTANBUL Rehberi",
                "IŞIK hızında çalışan kitaplar ve İstanbul tarihi.",
            ),
            doc_with_fields(
                "tr-2",
                "ISIK Ölçümü",
                "Karanlık odada ısık deneyi.",
            ),
        ])
        .await
        .unwrap();

    let tr_hits = tr_idx
        .search(&SearchQuery::text("istanbul").top_k(5))
        .await
        .unwrap();
    assert_eq!(tr_hits.len(), 1);
    assert_eq!(tr_hits[0].id, "tr-1");
    assert!(
        tr_hits[0]
            .snippet
            .as_deref()
            .unwrap_or("")
            .contains("<mark>İstanbul</mark>")
            || tr_hits[0]
                .snippet
                .as_deref()
                .unwrap_or("")
                .contains("<mark>İSTANBUL</mark>"),
        "unexpected turkish snippet: {:?}",
        tr_hits[0].snippet
    );

    // Dotless I query (`ısık`) matches `ISIK` (tr-2) and NOT dotted `IŞIK` (tr-1)
    let dotless = tr_idx
        .search(&SearchQuery::text("ısık").fuzzy_max_edits(0).top_k(5))
        .await
        .unwrap();
    assert_eq!(dotless.len(), 1);
    assert_eq!(dotless[0].id, "tr-2");

    // Simple analyzer: no stemming (`building` does NOT match `build`)
    let s_store = Arc::new(MemoryStore::new());
    let mut s_idx = open_index(
        s_store,
        IndexConfig::default()
            .dimensions(4)
            .analyzer(TextAnalyzer::Simple),
    )
    .await
    .unwrap();
    s_idx
        .upsert(&[doc_with_fields("s-1", "Office Building", "Concrete tower")])
        .await
        .unwrap();
    assert!(s_idx
        .search(&SearchQuery::text("build").prefix_matching(false).fuzzy_max_edits(0))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        s_idx
            .search(&SearchQuery::text("building").prefix_matching(false).fuzzy_max_edits(0))
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn test_v2_format_version_and_v1_backwards_compat() {
    assert_eq!(SPEC_VERSION, 2);
    assert_eq!(BIDX_VERSION, 2);

    // v1 `.bidx` header must remain readable while v0 / v99 are rejected
    let v1_hdr = BidxHeader {
        version: 1,
        flags: FLAG_FLAT_SMALL_SEGMENT,
        doc_count: 1,
        dimensions: 4,
        avg_doc_len: 1.0,
        cluster_count: 1,
        doc_store_block_count: 1,
        metric: Metric::Cosine,
        quantization: Quantization::Sq8,
    };
    assert_eq!(BidxHeader::from_bytes(&v1_hdr.to_bytes()).unwrap().version, 1);

    let mut v99_bytes = v1_hdr.to_bytes();
    v99_bytes[4..6].copy_from_slice(&99u16.to_le_bytes());
    assert_eq!(BidxHeader::from_bytes(&v99_bytes).unwrap_err().code(), "ERR_INVALID_FORMAT");

    // Legacy v1 format.json (`unicode_default`, no `analyzer`) maps cleanly to TextAnalyzer::Simple
    let store = Arc::new(MemoryStore::new());
    let legacy_fmt = r#"{
      "spec_version": 1,
      "dimensions": 4,
      "metric": "cosine",
      "vector_quantization": "sq8",
      "bm25": { "k1": 1.2, "b": 0.75, "tokenizer": "unicode_default" },
      "block_size_bytes": 65536
    }"#;
    store.put("format.json", legacy_fmt.as_bytes().to_vec()).await.unwrap();
    let idx = open_index(store, IndexConfig::default()).await.unwrap();
    assert_eq!(idx.format().spec_version, 1);
    assert_eq!(idx.format().effective_analyzer(), TextAnalyzer::Simple);

    // Unsupported future spec_version rejected with ERR_INVALID_FORMAT
    let future_store = Arc::new(MemoryStore::new());
    let mut future_fmt = FormatConfig::new(4, Metric::Cosine, Quantization::Sq8);
    future_fmt.spec_version = 99;
    future_store
        .put("format.json", serde_json::to_vec(&future_fmt).unwrap())
        .await
        .unwrap();
    let err = open_index(future_store, IndexConfig::default())
        .await
        .err()
        .unwrap();
    assert_eq!(err.code(), "ERR_INVALID_FORMAT");
}

#[tokio::test]
async fn test_threshold_auto_compaction() {
    let store = Arc::new(DelayedCompactStore {
        inner: MemoryStore::new(),
        base_put_delay: Duration::from_millis(120),
    });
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
        assert!(!res.compaction_scheduled, "should not schedule at delta count {}", i + 1);
        assert!(!res.needs_compaction);
    }
    assert_eq!(idx.manifest().delta_segments.len(), 4);

    // 5th upsert crosses threshold (> 4) -> schedules background compaction and returns WITHOUT blocking!
    let t0 = Instant::now();
    let res5 = idx
        .upsert(&[doc_with_fields("d-4", "Doc 4", "threshold test")])
        .await
        .unwrap();
    let elapsed = t0.elapsed();
    assert!(res5.needs_compaction);
    assert!(res5.compaction_scheduled, "expected background compaction scheduled on 5th delta");
    assert!(
        elapsed < Duration::from_millis(100),
        "expected non-blocking upsert (<100ms), took {elapsed:?}"
    );

    // Await background compaction completion -> 1 base segment, 0 delta segments
    let comp = idx
        .wait_for_compaction()
        .await
        .unwrap()
        .expect("expected completed background CompactResult");
    assert_eq!(comp.total_docs, 5);
    assert_eq!(idx.manifest().delta_segments.len(), 0);
    assert_eq!(idx.manifest().base_segments.len(), 1);
    assert_eq!(idx.manifest().total_docs, 5);

    // All 5 docs remain searchable and fields survived compaction!
    let hits = idx
        .search(&SearchQuery::text("threshold").top_k(10))
        .await
        .unwrap();
    assert_eq!(hits.len(), 5);

    // Verify auto_compact = false skips scheduling compaction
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
        assert!(!r.compaction_scheduled);
        assert!(!r.needs_compaction);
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
