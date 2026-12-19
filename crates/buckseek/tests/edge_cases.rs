//! Edge-case integration tests covering document overwrite deduplication,
//! weighted fusion, complex boolean/range filters, `ERR_CAS_CONFLICT`,
//! full deletion + empty compaction GC, centroid retraining on >2x growth,
//! text-only/vector-only documents, `include_metadata: false`, and `top_k: 0`.

use async_trait::async_trait;
use buckseek::{
    open_index, Document, FusionMode, IndexConfig, MemoryStore, Metric, Quantization, RangeStore,
    SearchQuery, StoredObject,
};
use buckseek_core::MetadataMap;
use serde_json::json;
use std::sync::Arc;

struct AlwaysConflictCasStore(MemoryStore);

#[async_trait]
impl RangeStore for AlwaysConflictCasStore {
    async fn get(&self, key: &str) -> buckseek::Result<Option<StoredObject>> {
        self.0.get(key).await
    }
    async fn get_if_none_match(&self, key: &str, etag: &str) -> buckseek::Result<Option<StoredObject>> {
        self.0.get_if_none_match(key, etag).await
    }
    async fn get_range(&self, key: &str, offset: u64, len: u64) -> buckseek::Result<Vec<u8>> {
        self.0.get_range(key, offset, len).await
    }
    async fn get_suffix(&self, key: &str, suffix_len: u64) -> buckseek::Result<Vec<u8>> {
        self.0.get_suffix(key, suffix_len).await
    }
    async fn put(&self, key: &str, data: Vec<u8>) -> buckseek::Result<String> {
        self.0.put(key, data).await
    }
    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> buckseek::Result<Option<String>> {
        self.0.put_if_not_exists(key, data).await
    }
    async fn put_if_match(&self, _key: &str, _etag: &str, _data: Vec<u8>) -> buckseek::Result<Option<String>> {
        Ok(None) // Simulate perpetual 412 Precondition Failed
    }
    async fn delete(&self, key: &str) -> buckseek::Result<()> {
        self.0.delete(key).await
    }
}

#[tokio::test]
async fn test_upsert_overwrite_deduplicates_old_version() {
    let store = Arc::new(MemoryStore::new());
    let mut idx = open_index(
        store,
        IndexConfig::default().dimensions(4).metric(Metric::Cosine),
    )
    .await
    .unwrap();

    let mut m1 = MetadataMap::new();
    m1.insert("rev".into(), json!(1));
    idx.upsert(&[Document {
        id: "shared-id".into(),
        text: Some("old legacy draft".into()),
        fields: None,
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        metadata: Some(m1),
    }])
    .await
    .unwrap();

    let mut m2 = MetadataMap::new();
    m2.insert("rev".into(), json!(2));
    idx.upsert(&[Document {
        id: "shared-id".into(),
        text: Some("new updated revision".into()),
        fields: None,
        vector: Some(vec![0.0, 1.0, 0.0, 0.0]),
        metadata: Some(m2),
    }])
    .await
    .unwrap();

    let hits = idx
        .search(&SearchQuery::text("revision").top_k(10))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "shared-id");
    assert_eq!(hits[0].metadata.as_ref().unwrap().get("rev").unwrap(), 2);

    // Old term must no longer return the superseded document
    let old_hits = idx
        .search(&SearchQuery::text("legacy").top_k(10))
        .await
        .unwrap();
    assert!(old_hits.is_empty());
}

#[tokio::test]
async fn test_weighted_fusion_and_complex_filters() {
    let store = Arc::new(MemoryStore::new());
    let mut idx = open_index(
        store,
        IndexConfig::default().dimensions(4).metric(Metric::Cosine),
    )
    .await
    .unwrap();

    let mut m1 = MetadataMap::new();
    m1.insert("cat".into(), json!("storage"));
    m1.insert("year".into(), json!(2026));
    m1.insert("tags".into(), json!(["rust", "r2"]));

    let mut m2 = MetadataMap::new();
    m2.insert("cat".into(), json!("search"));
    m2.insert("year".into(), json!(2025));
    m2.insert("tags".into(), json!(["wasm"]));

    let mut m3 = MetadataMap::new();
    m3.insert("cat".into(), json!("ai"));
    m3.insert("year".into(), json!(2024));
    m3.insert("tags".into(), json!(["python"]));

    idx.upsert(&[
        Document {
            id: "bm25-winner".into(),
            text: Some("exact keyword keyword keyword match".into()),
            fields: None,
            vector: Some(vec![0.0, 1.0, 0.0, 0.0]),
            metadata: Some(m1),
        },
        Document {
            id: "vec-winner".into(),
            text: Some("exact match".into()),
            fields: None,
            vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
            metadata: Some(m2),
        },
        Document {
            id: "filtered-out".into(),
            text: Some("exact keyword keyword keyword match".into()),
            fields: None,
            vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
            metadata: Some(m3),
        },
    ])
    .await
    .unwrap();

    // Pure BM25 (alpha = 0.0)
    let w0 = idx
        .search(
            &SearchQuery::hybrid("exact keyword", vec![1.0, 0.0, 0.0, 0.0])
                .fusion(FusionMode::Weighted { alpha: 0.0 })
                .filter(json!({ "cat": { "$in": ["storage", "search"] } })),
        )
        .await
        .unwrap();
    assert_eq!(w0[0].id, "bm25-winner");
    assert!(!w0.iter().any(|h| h.id == "filtered-out"));

    // Pure vector (alpha = 1.0)
    let w1 = idx
        .search(
            &SearchQuery::hybrid("exact keyword", vec![1.0, 0.0, 0.0, 0.0])
                .fusion(FusionMode::Weighted { alpha: 1.0 })
                .filter(json!({ "year": { "$gte": 2025 } })),
        )
        .await
        .unwrap();
    assert_eq!(w1[0].id, "vec-winner");

    // Complex $and / $or / $ne / array tag filter + include_metadata: false
    let complex = idx
        .search(
            &SearchQuery::text("match")
                .filter(json!({
                    "$and": [
                        { "cat": { "$ne": "ai" } },
                        { "$or": [{ "tags": "rust" }, { "year": { "$lt": 2026 } }] }
                    ]
                }))
                .include_metadata(false),
        )
        .await
        .unwrap();
    assert_eq!(complex.len(), 2);
    assert!(complex.iter().all(|h| h.metadata.is_none()));
}

#[tokio::test]
async fn test_cas_conflict_exhausted() {
    let store = Arc::new(AlwaysConflictCasStore(MemoryStore::new()));
    let mut cfg = IndexConfig::default().dimensions(4);
    cfg.cas_retries = 3;
    let mut idx = open_index(store, cfg).await.unwrap();

    let err = idx
        .upsert(&[Document {
            id: "c1".into(),
            text: Some("conflict".into()),
            fields: None,
            vector: Some(vec![1.0; 4]),
            metadata: None,
        }])
        .await
        .unwrap_err();
    assert_eq!(err.code(), "ERR_CAS_CONFLICT");
}

#[tokio::test]
async fn test_delete_all_compact_and_centroid_retraining() {
    let store = Arc::new(MemoryStore::new());
    let mut idx = open_index(
        store.clone(),
        IndexConfig::default()
            .dimensions(8)
            .metric(Metric::Cosine)
            .quantization(Quantization::Sq8)
            .small_segment_threshold(10),
    )
    .await
    .unwrap();

    // Small initial batch (12 docs -> triggers codebook training)
    let batch1: Vec<Document> = (0..12)
        .map(|i| Document {
            id: format!("a-{i}"),
            text: Some(format!("initial doc {i}")),
            fields: None,
            vector: Some((0..8).map(|d| if d == i % 8 { 1.0 } else { 0.1 }).collect()),
            metadata: None,
        })
        .collect();
    idx.upsert(&batch1).await.unwrap();
    let comp1 = idx.compact().await.unwrap();
    assert_eq!(comp1.total_docs, 12);

    // Grow > 2x (add 30 more docs -> 42 total > 2 * 12) -> compact retrains codebook
    let batch2: Vec<Document> = (0..30)
        .map(|i| Document {
            id: format!("b-{i}"),
            text: Some(format!("growth doc {i}")),
            fields: None,
            vector: Some((0..8).map(|d| if d == i % 8 { 0.9 } else { 0.2 }).collect()),
            metadata: None,
        })
        .collect();
    idx.upsert(&batch2).await.unwrap();
    let comp2 = idx.compact().await.unwrap();
    assert_eq!(comp2.total_docs, 42);
    assert!(comp2.retrained_codebook, "expected codebook retraining on >2x growth");

    // Delete 100% of docs and compact -> empty index with 0 base segments
    let all_ids: Vec<String> = batch1.iter().chain(batch2.iter()).map(|d| d.id.clone()).collect();
    let del = idx.delete(&all_ids).await.unwrap();
    assert_eq!(del.deleted_count, 42);
    let comp3 = idx.compact().await.unwrap();
    assert_eq!(comp3.total_docs, 0);
    assert_eq!(comp3.reclaimed_docs, 42);
    assert!(idx.manifest().base_segments.is_empty());
    assert!(idx.manifest().codebook_key.is_none());
}

#[tokio::test]
async fn test_sparse_modalities_and_empty_queries() {
    let store = Arc::new(MemoryStore::new());
    let mut idx = open_index(store, IndexConfig::default().dimensions(4))
        .await
        .unwrap();

    // Empty index search returns empty Vec
    assert!(idx.search(&SearchQuery::text("anything")).await.unwrap().is_empty());

    // Text-only & vector-only docs in same index
    idx.upsert(&[
        Document {
            id: "text-only".into(),
            text: Some("pure keyword document without embedding".into()),
            fields: None,
            vector: None,
            metadata: None,
        },
        Document {
            id: "vec-only".into(),
            text: None,
            fields: None,
            vector: Some(vec![0.0, 0.0, 1.0, 0.0]),
            metadata: None,
        },
    ])
    .await
    .unwrap();

    let t_hits = idx.search(&SearchQuery::text("embedding")).await.unwrap();
    assert_eq!(t_hits.len(), 1);
    assert_eq!(t_hits[0].id, "text-only");

    let v_hits = idx.search(&SearchQuery::vector(vec![0.0, 0.0, 1.0, 0.0])).await.unwrap();
    assert_eq!(v_hits.len(), 1);
    assert_eq!(v_hits[0].id, "vec-only");

    // top_k == 0 returns empty Vec
    assert!(idx.search(&SearchQuery::text("keyword").top_k(0)).await.unwrap().is_empty());
}
