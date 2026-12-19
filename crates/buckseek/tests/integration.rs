use buckseek::{
    open_index, Document, FusionMode, IndexConfig, MemoryStore, Metric, Quantization, RangeStore,
    SearchQuery,
};
use buckseek_core::math::{cosine_similarity, normalize};
use buckseek_core::quantize::SplitMix64;
use buckseek_core::MetadataMap;
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;

fn make_clustered_docs(count: usize, dims: usize, num_clusters: usize, seed: u64) -> (Vec<Document>, Vec<Vec<f32>>) {
    let mut rng = SplitMix64::new(seed);
    let mut centers = Vec::with_capacity(num_clusters);
    for _ in 0..num_clusters {
        let raw: Vec<f32> = (0..dims).map(|_| rng.next_f32() * 2.0 - 1.0).collect();
        centers.push(normalize(&raw));
    }

    let categories = ["storage", "search", "wasm", "rust"];
    let mut docs = Vec::with_capacity(count);
    for i in 0..count {
        let c_idx = i % num_clusters;
        let center = &centers[c_idx];
        let vec: Vec<f32> = center
            .iter()
            .map(|&x| x + (rng.next_f32() * 2.0 - 1.0) * 0.08)
            .collect();
        let vec = normalize(&vec);
        let cat = categories[(i / num_clusters) % categories.len()];
        let year = 2023 + ((i / (num_clusters * 4)) % 4) as i64;
        let mut meta = MetadataMap::new();
        meta.insert("category".into(), json!(cat));
        meta.insert("year".into(), json!(year));
        meta.insert("cluster".into(), json!(c_idx as i64));
        docs.push(Document {
            id: format!("doc-{i}"),
            text: Some(format!(
                "buckseek {cat} cluster_{c_idx} sqlite r2 range reads hybrid bm25 vector item_{i}"
            )),
            fields: None,
            vector: Some(vec),
            metadata: Some(meta),
        });
    }
    (docs, centers)
}

#[tokio::test]
async fn test_m1_hybrid_search_budget_and_filters() {
    let store = Arc::new(MemoryStore::new());
    let dims = 64;
    let mut idx = open_index(
        store.clone(),
        IndexConfig::default()
            .dimensions(dims)
            .metric(Metric::Cosine)
            .quantization(Quantization::Sq8)
            .small_segment_threshold(200),
    )
    .await
    .unwrap();

    let (docs, centers) = make_clustered_docs(600, dims, 16, 42);
    let up = idx.upsert(&docs).await.unwrap();
    assert_eq!(up.docs_indexed, 600);
    assert_eq!(up.total_docs, 600);

    // Cold reader opening the same bucket
    let mut reader = open_index(
        store.clone(),
        IndexConfig::default().read_only(true),
    )
    .await
    .unwrap();
    store.reset_stats();

    let q = SearchQuery::hybrid("sqlite r2 range reads", centers[3].clone())
        .top_k(10)
        .nprobe(4)
        .filter(json!({ "category": "storage", "year": { "$gte": 2025 } }))
        .fusion(FusionMode::Rrf { k: 60.0 });
    let hits = reader.search(&q).await.unwrap();

    let cold_range_gets = store.range_get_count();
    assert!(
        cold_range_gets <= 6,
        "expected <= 6 cold Range GETs, got {cold_range_gets}"
    );
    assert!(!hits.is_empty());
    for h in &hits {
        let meta = h.metadata.as_ref().unwrap();
        assert_eq!(meta.get("category").unwrap(), "storage");
        assert!(meta.get("year").unwrap().as_i64().unwrap() >= 2025);
        assert!(h.bm25_score.is_some());
        assert!(h.vector_score.is_some());
    }

    // Warm search should execute zero Range GETs for cached ranges
    store.reset_stats();
    let _warm_hits = reader.search(&q).await.unwrap();
    assert_eq!(store.range_get_count(), 0);
}

#[tokio::test]
async fn test_m1_ivf_recall_at_10_above_092() {
    let store = Arc::new(MemoryStore::new());
    let dims = 64;
    let num_docs = 2500;
    let (docs, centers) = make_clustered_docs(num_docs, dims, 24, 99);

    let mut idx = open_index(
        store.clone(),
        IndexConfig::default()
            .dimensions(dims)
            .metric(Metric::Cosine)
            .quantization(Quantization::Sq8)
            .small_segment_threshold(2000), // force IVF clustering
    )
    .await
    .unwrap();
    idx.upsert(&docs).await.unwrap();
    assert!(idx.manifest().codebook_key.is_some());

    let mut total_recall = 0.0f64;
    let num_queries = 12usize;
    let mut rng = SplitMix64::new(777);

    for qi in 0..num_queries {
        let base = &centers[qi % centers.len()];
        let qvec: Vec<f32> = normalize(
            &base
                .iter()
                .map(|&x| x + (rng.next_f32() * 2.0 - 1.0) * 0.04)
                .collect::<Vec<_>>(),
        );

        // Brute-force ground truth top-10
        let mut gt: Vec<(String, f32)> = docs
            .iter()
            .map(|d| (d.id.clone(), cosine_similarity(&qvec, d.vector.as_ref().unwrap())))
            .collect();
        gt.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        let gt_set: HashSet<String> = gt.into_iter().take(10).map(|(id, _)| id).collect();

        let hits = idx
            .search(&SearchQuery::vector(qvec).top_k(10).nprobe(8))
            .await
            .unwrap();
        let hit_count = hits.iter().filter(|h| gt_set.contains(&h.id)).count();
        total_recall += hit_count as f64 / 10.0;
    }

    let avg_recall = total_recall / num_queries as f64;
    assert!(
        avg_recall > 0.92,
        "expected recall@10 > 0.92, got {avg_recall:.3}"
    );
}

#[tokio::test]
async fn test_m2_concurrent_cas_writers_no_lost_docs() {
    let store = Arc::new(MemoryStore::new());
    let dims = 16;
    // Initialize index once
    let _init = open_index(
        store.clone(),
        IndexConfig::default().dimensions(dims).metric(Metric::Cosine),
    )
    .await
    .unwrap();

    let num_writers = 8usize;
    let docs_per_writer = 15usize;
    let mut handles = Vec::new();
    for w in 0..num_writers {
        let s = store.clone();
        handles.push(tokio::spawn(async move {
            let mut idx = open_index(s, IndexConfig::default().dimensions(dims))
                .await
                .unwrap();
            let batch: Vec<Document> = (0..docs_per_writer)
                .map(|j| Document {
                    id: format!("w{w}-d{j}"),
                    text: Some(format!("writer {w} doc {j} concurrent")),
                    fields: None,
                    vector: Some(vec![w as f32 * 0.1 + 0.1; dims]),
                    metadata: None,
                })
                .collect();
            idx.upsert(&batch).await.unwrap()
        }));
    }

    for h in handles {
        h.await.unwrap();
    }

    let mut verifier = open_index(store.clone(), IndexConfig::default().read_only(true))
        .await
        .unwrap();
    assert_eq!(verifier.manifest().total_docs, (num_writers * docs_per_writer) as u64);
    assert_eq!(verifier.manifest().delta_segments.len(), num_writers);

    let hits = verifier
        .search(&SearchQuery::text("concurrent").top_k(200))
        .await
        .unwrap();
    assert_eq!(hits.len(), num_writers * docs_per_writer);
}

#[tokio::test]
async fn test_m2_delete_tombstones_compact_and_refresh() {
    let store = Arc::new(MemoryStore::new());
    let dims = 16;
    let mut writer = open_index(
        store.clone(),
        IndexConfig::default().dimensions(dims).metric(Metric::Cosine),
    )
    .await
    .unwrap();
    let mut reader = open_index(store.clone(), IndexConfig::default().read_only(true))
        .await
        .unwrap();

    let (docs, _) = make_clustered_docs(100, dims, 4, 123);
    writer.upsert(&docs[..50]).await.unwrap();
    writer.upsert(&docs[50..]).await.unwrap();

    // Reader detects new generation via conditional ETag refresh
    assert!(reader.refresh().await.unwrap());
    assert!(!reader.refresh().await.unwrap());
    assert_eq!(reader.manifest().total_docs, 100);

    // Delete 60 docs
    let del_ids: Vec<String> = (0..60).map(|i| format!("doc-{i}")).collect();
    let del_res = writer.delete(&del_ids).await.unwrap();
    assert_eq!(del_res.deleted_count, 60);

    assert!(reader.refresh().await.unwrap());
    let hits = reader
        .search(&SearchQuery::text("buckseek").top_k(100))
        .await
        .unwrap();
    assert_eq!(hits.len(), 40);
    for h in &hits {
        let num: usize = h.id.strip_prefix("doc-").unwrap().parse().unwrap();
        assert!(num >= 60, "deleted doc {num} leaked into search results");
    }

    let bytes_before = store.total_bytes();
    let comp = writer.compact().await.unwrap();
    assert_eq!(comp.total_docs, 40);
    assert_eq!(comp.reclaimed_docs, 60);
    assert!(comp.deleted_objects >= 3); // 2 deltas + 1 tombstone
    assert_eq!(writer.manifest().delta_segments.len(), 0);
    assert_eq!(writer.manifest().base_segments.len(), 1);
    assert!(writer.manifest().tombstones_key.is_none());
    assert!(
        store.total_bytes() < bytes_before,
        "expected compaction to reclaim storage bytes"
    );
}

#[tokio::test]
async fn test_error_codes_contract() {
    let store = Arc::new(MemoryStore::new());
    let mut idx = open_index(
        store.clone(),
        IndexConfig::default().dimensions(8).metric(Metric::Cosine),
    )
    .await
    .unwrap();

    // ERR_DIMENSION_MISMATCH on upsert
    let err = idx
        .upsert(&[Document {
            id: "bad".into(),
            text: Some("hi".into()),
            fields: None,
            vector: Some(vec![1.0; 4]),
            metadata: None,
        }])
        .await
        .unwrap_err();
    assert_eq!(err.code(), "ERR_DIMENSION_MISMATCH");

    // ERR_DIMENSION_MISMATCH on search
    let err = idx
        .search(&SearchQuery::vector(vec![1.0; 4]))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "ERR_DIMENSION_MISMATCH");

    // ERR_READ_ONLY
    let mut ro = open_index(store.clone(), IndexConfig::default().read_only(true))
        .await
        .unwrap();
    let err = ro
        .upsert(&[Document {
            id: "x".into(),
            text: Some("nope".into()),
            fields: None,
            vector: None,
            metadata: None,
        }])
        .await
        .unwrap_err();
    assert_eq!(err.code(), "ERR_READ_ONLY");
    assert_eq!(ro.delete(&["x".into()]).await.unwrap_err().code(), "ERR_READ_ONLY");
    assert_eq!(ro.compact().await.unwrap_err().code(), "ERR_READ_ONLY");

    // ERR_CORRUPT_BLOCK when a segment byte is tampered
    idx.upsert(&[Document {
        id: "good".into(),
        text: Some("integrity checksum test".into()),
        fields: None,
        vector: Some(vec![1.0; 8]),
        metadata: None,
    }])
    .await
    .unwrap();
    let seg_key = idx.manifest().delta_segments[0].key.clone();
    store.mutate_raw(&seg_key, |bytes| {
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xFF;
    });
    let mut fresh_reader = open_index(store.clone(), IndexConfig::default().read_only(true))
        .await
        .unwrap();
    let err = fresh_reader
        .search(&SearchQuery::text("integrity"))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "ERR_CORRUPT_BLOCK");
}
