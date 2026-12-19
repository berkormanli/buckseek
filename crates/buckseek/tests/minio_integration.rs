//! Live MinIO / S3-compatible crash, concurrency, and Range GET integration tests.
//!
//! NOT marked `#[ignore]` so CI always executes them against a live MinIO service container.
//! When `BUCKSEEK_TEST_ENDPOINT` or `BUCKSEEK_TEST_BUCKET` is unset, tests print a notice
//! and return early so offline `cargo test` runs remain green.

#![cfg(feature = "s3")]

use buckseek::{
    open_uri, Document, FusionMode, IndexConfig, Metric, ObjectStoreBackend, Quantization,
    RangeStore, SearchQuery,
};
use buckseek_core::MetadataMap;
use serde_json::json;
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

fn minio_env() -> Option<(String, String)> {
    let endpoint = std::env::var("BUCKSEEK_TEST_ENDPOINT").ok().filter(|s| !s.is_empty())?;
    let bucket = std::env::var("BUCKSEEK_TEST_BUCKET").ok().filter(|s| !s.is_empty())?;
    Some((endpoint, bucket))
}

fn unique_prefix(label: &str) -> String {
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("buckseek-it-{label}-{ns}")
}

fn doc_fields(id: &str, title: &str, body: &str, vec: Vec<f32>, cat: &str) -> Document {
    let mut fields = BTreeMap::new();
    fields.insert("title".to_string(), title.to_string());
    fields.insert("body".to_string(), body.to_string());
    let mut meta = MetadataMap::new();
    meta.insert("category".to_string(), json!(cat));
    Document {
        id: id.to_string(),
        text: None,
        fields: Some(fields),
        vector: Some(vec),
        metadata: Some(meta),
    }
}

#[tokio::test]
async fn test_minio_live_hybrid_bm25f_and_range_budget() {
    let Some((endpoint, bucket)) = minio_env() else {
        eprintln!("SKIP test_minio_live_hybrid_bm25f_and_range_budget (BUCKSEEK_TEST_ENDPOINT/BUCKET unset)");
        return;
    };
    let prefix = unique_prefix("hybrid");
    let uri = format!("s3://{bucket}/{prefix}");

    let mut writer = open_uri(
        IndexConfig::s3(&uri)
            .endpoint(&endpoint)
            .dimensions(16)
            .metric(Metric::Cosine)
            .quantization(Quantization::Sq8),
    )
    .await
    .expect("open MinIO writer");

    let mut docs = Vec::new();
    for i in 0..80 {
        let cat = if i % 2 == 0 { "storage" } else { "search" };
        let title = if i == 7 {
            "Segment Compaction Architecture"
        } else {
            "Distributed Index Note"
        };
        let body = if i == 7 {
            "Merging delta files into a compact base segment over MinIO S3 Range reads."
        } else {
            "General note covering indexing, querying, and caching behavior."
        };
        let vec = (0..16).map(|d| if d == i % 16 { 1.0 } else { 0.05 }).collect();
        docs.push(doc_fields(&format!("m-{i}"), title, body, vec, cat));
    }
    writer.upsert(&docs).await.expect("upsert batch to MinIO");

    // Open a cold read-only reader and inspect exact S3 Range GET budget.
    let mut reader = open_uri(
        IndexConfig::s3(&uri)
            .endpoint(&endpoint)
            .read_only(true),
    )
    .await
    .expect("open MinIO reader");
    reader.reset_stats();

    let q = SearchQuery::hybrid(
        "compact* ",
        (0..16).map(|d| if d == 7 { 1.0 } else { 0.05 }).collect(),
    )
    .top_k(5)
    .filter(json!({ "category": "search" }))
    .fusion(FusionMode::Rrf { k: 60.0 });

    let hits = reader.search(&q).await.expect("cold search over MinIO");
    let cold_ranges = reader.stats().range_get_count;
    assert!(!hits.is_empty(), "expected hits from MinIO");
    assert_eq!(hits[0].id, "m-7", "title-weighted BM25F hit should rank first");
    assert!(
        hits[0].snippet.as_deref().unwrap_or("").contains("<mark>"),
        "expected highlighted snippet in hit: {:?}",
        hits[0].snippet
    );
    assert!(
        cold_ranges > 0 && cold_ranges <= 6,
        "expected 1..=6 cold S3 Range GETs, got {cold_ranges}"
    );

    // Warm search must hit LRU cache with 0 Range GETs.
    reader.reset_stats();
    let _warm = reader.search(&q).await.expect("warm search over MinIO");
    assert_eq!(reader.stats().range_get_count, 0);

    // Conditional ETag refresh sees no change initially, then detects new commit.
    assert!(!reader.refresh().await.expect("unchanged refresh"));
    writer
        .upsert(&[doc_fields(
            "m-new",
            "Fresh Update",
            "Published after reader opened.",
            vec![0.5; 16],
            "search",
        )])
        .await
        .expect("second upsert");
    assert!(reader.refresh().await.expect("refresh after write"));
    assert_eq!(reader.manifest().total_docs, 81);
}

#[tokio::test]
async fn test_minio_live_concurrent_cas_writers() {
    let Some((endpoint, bucket)) = minio_env() else {
        eprintln!("SKIP test_minio_live_concurrent_cas_writers (BUCKSEEK_TEST_ENDPOINT/BUCKET unset)");
        return;
    };
    let prefix = unique_prefix("cas");
    let uri = format!("s3://{bucket}/{prefix}");

    // Ensure format.json & head.json exist before concurrent writes begin.
    let _init = open_uri(
        IndexConfig::s3(&uri)
            .endpoint(&endpoint)
            .dimensions(8)
            .metric(Metric::Cosine)
            .auto_compact(false),
    )
    .await
    .expect("init MinIO CAS index");

    let writers = 6usize;
    let docs_per_writer = 5usize;
    let mut handles = Vec::new();
    for w in 0..writers {
        let uri_c = uri.clone();
        let ep_c = endpoint.clone();
        handles.push(tokio::spawn(async move {
            let mut idx = open_uri(
                IndexConfig::s3(&uri_c)
                    .endpoint(&ep_c)
                    .dimensions(8)
                    .auto_compact(false),
            )
            .await
            .expect("open concurrent MinIO writer");
            let batch: Vec<Document> = (0..docs_per_writer)
                .map(|j| {
                    doc_fields(
                        &format!("w{w}-d{j}"),
                        &format!("Concurrent Writer {w}"),
                        &format!("MinIO If-Match CAS doc {j}"),
                        vec![w as f32 * 0.1 + 0.1; 8],
                        "cas",
                    )
                })
                .collect();
            idx.upsert(&batch).await.expect("concurrent CAS upsert");
        }));
    }

    for h in handles {
        h.await.expect("writer task panicked");
    }

    let mut verifier = open_uri(
        IndexConfig::s3(&uri)
            .endpoint(&endpoint)
            .read_only(true),
    )
    .await
    .expect("open CAS verifier");
    assert_eq!(
        verifier.manifest().total_docs,
        (writers * docs_per_writer) as u64
    );
    assert_eq!(verifier.manifest().delta_segments.len(), writers);

    let hits = verifier
        .search(&SearchQuery::text("cas").top_k(100))
        .await
        .expect("search CAS results");
    assert_eq!(hits.len(), writers * docs_per_writer);
}

#[tokio::test]
async fn test_minio_live_crash_recovery_orphan_segment() {
    let Some((endpoint, bucket)) = minio_env() else {
        eprintln!("SKIP test_minio_live_crash_recovery_orphan_segment (BUCKSEEK_TEST_ENDPOINT/BUCKET unset)");
        return;
    };
    let prefix = unique_prefix("crash");
    let uri = format!("s3://{bucket}/{prefix}");

    let mut writer = open_uri(
        IndexConfig::s3(&uri)
            .endpoint(&endpoint)
            .dimensions(8)
            .compaction_threshold(2)
            .auto_compact(true),
    )
    .await
    .expect("open MinIO crash test index");

    writer
        .upsert(&[doc_fields(
            "ok-1",
            "Committed One",
            "Durable document before simulated crash.",
            vec![1.0; 8],
            "ok",
        )])
        .await
        .expect("commit ok-1");

    // Simulate a writer crashing AFTER uploading a partial/corrupt segment object
    // to segments/delta/ but BEFORE CAS-updating manifests/head.json.
    let raw_s3 = ObjectStoreBackend::from_s3_uri(&uri, Some(&endpoint), false)
        .expect("open raw S3 backend");
    let orphan_key = "segments/delta/deadbeefdeadbeef.bidx";
    raw_s3
        .put(orphan_key, b"CORRUPT_ORPHAN_PARTIAL_WRITE".to_vec())
        .await
        .expect("upload orphan segment");

    // Readers must never observe the uncommitted orphan segment.
    let mut reader = open_uri(
        IndexConfig::s3(&uri)
            .endpoint(&endpoint)
            .read_only(true),
    )
    .await
    .expect("open reader after crash");
    let hits = reader
        .search(&SearchQuery::text("durable").top_k(10))
        .await
        .expect("search must succeed despite orphan object");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "ok-1");

    // Subsequent writes cross compaction_threshold (2) and auto-compact cleanly!
    let r2 = writer
        .upsert(&[doc_fields(
            "ok-2",
            "Committed Two",
            "Second durable document after crash.",
            vec![0.5; 8],
            "ok",
        )])
        .await
        .expect("commit ok-2");
    assert!(!r2.compaction_scheduled);

    let r3 = writer
        .upsert(&[doc_fields(
            "ok-3",
            "Committed Three",
            "Third durable document triggers background auto-compaction.",
            vec![0.2; 8],
            "ok",
        )])
        .await
        .expect("commit ok-3");
    assert!(
        r3.compaction_scheduled,
        "expected threshold-triggered background auto-compaction on MinIO"
    );
    let comp = writer
        .wait_for_compaction()
        .await
        .expect("wait for MinIO background compaction")
        .expect("expected CompactResult");
    assert_eq!(comp.total_docs, 3);
    assert_eq!(writer.manifest().delta_segments.len(), 0);
    assert_eq!(writer.manifest().base_segments.len(), 1);
    assert_eq!(writer.manifest().total_docs, 3);

    // Best-effort cleanup of orphan file.
    let _ = raw_s3.delete(orphan_key).await;
}
