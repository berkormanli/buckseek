//! Integration tests for `LocalFsStore` persistence, real TCP HTTP/1.1 `Range` reads
//! (verifying `206 Partial Content`, `ETag`/`304 Not Modified`, `<= 6` cold Range GETs,
//! `0` warm Range GETs, `ERR_READ_ONLY`), and all quantization/metric variants (PQ8/BQ1/F16/Dot/L2).

use buckseek::{
    open_uri, Document, FusionMode, IndexConfig, Metric, Quantization, SearchQuery,
};
use buckseek_core::MetadataMap;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "buckseek-test-{label}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn spawn_range_http_server(root: PathBuf) -> (String, Arc<AtomicU64>, tokio::task::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let range_reqs = Arc::new(AtomicU64::new(0));
    let counter = range_reqs.clone();

    let handle = tokio::spawn(async move {
        let listener = TcpListener::from_std(listener).unwrap();
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let root = root.clone();
            let counter = counter.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let Ok(n) = sock.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let mut lines = req.lines();
                let Some(req_line) = lines.next() else {
                    return;
                };
                let parts: Vec<&str> = req_line.split_whitespace().collect();
                if parts.len() < 2 {
                    return;
                }
                let key = parts[1].trim_start_matches('/');
                let mut range_hdr: Option<String> = None;
                let mut inm_hdr: Option<String> = None;
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("range") {
                            range_hdr = Some(v.trim().to_string());
                        } else if k.eq_ignore_ascii_case("if-none-match") {
                            inm_hdr = Some(v.trim().to_string());
                        }
                    }
                }

                let file_path = root.join(key);
                let Ok(data) = fs::read(&file_path) else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                };
                let etag = format!("\"len-{}-h-{:x}\"", data.len(), buckseek_core::crc::crc32c(&data));

                if let Some(inm) = inm_hdr {
                    if inm == etag {
                        let resp = format!(
                            "HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        return;
                    }
                }

                if let Some(rh) = range_hdr {
                    if let Some(spec) = rh.strip_prefix("bytes=") {
                        counter.fetch_add(1, Ordering::Relaxed);
                        let (start, end) = if let Some(suf) = spec.strip_prefix('-') {
                            let s: usize = suf.parse().unwrap_or(0);
                            (data.len().saturating_sub(s), data.len().saturating_sub(1))
                        } else if let Some((a, b)) = spec.split_once('-') {
                            let s: usize = a.parse().unwrap_or(0);
                            let e: usize = if b.is_empty() {
                                data.len().saturating_sub(1)
                            } else {
                                b.parse::<usize>().unwrap_or(data.len() - 1).min(data.len() - 1)
                            };
                            (s, e)
                        } else {
                            (0, data.len().saturating_sub(1))
                        };
                        let slice = &data[start..=end];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nETag: {etag}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len(),
                            slice.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(slice).await;
                        return;
                    }
                }

                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nETag: {etag}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(&data).await;
            });
        }
    });

    (format!("http://127.0.0.1:{}", addr.port()), range_reqs, handle)
}

#[tokio::test]
async fn test_local_fs_persistence_and_compaction() {
    let dir = temp_dir("fs");
    let uri = format!("file://{}", dir.display());

    {
        let mut idx = open_uri(
            IndexConfig::file(&uri)
                .dimensions(16)
                .metric(Metric::Cosine)
                .quantization(Quantization::Sq8),
        )
        .await
        .unwrap();
        let mut m1 = MetadataMap::new();
        m1.insert("env".into(), json!("prod"));
        let mut m2 = MetadataMap::new();
        m2.insert("env".into(), json!("dev"));
        idx.upsert(&[
            Document {
                id: "fs-1".into(),
                text: Some("local filesystem atomic CAS persistence".into()),
                fields: None,
                vector: Some(vec![1.0; 16]),
                metadata: Some(m1),
            },
            Document {
                id: "fs-2".into(),
                text: Some("temporary document to remove".into()),
                fields: None,
                vector: Some(vec![-1.0; 16]),
                metadata: Some(m2),
            },
        ])
        .await
        .unwrap();
        idx.delete(&["fs-2".into()]).await.unwrap();
        let comp = idx.compact().await.unwrap();
        assert_eq!(comp.total_docs, 1);
        assert_eq!(comp.reclaimed_docs, 1);
    }

    // Reopen cold from disk and verify data survived
    let mut reopened = open_uri(IndexConfig::file(&uri).read_only(true))
        .await
        .unwrap();
    let hits = reopened
        .search(&SearchQuery::hybrid("filesystem CAS", vec![1.0; 16]).top_k(5))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "fs-1");

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(feature = "http")]
#[tokio::test]
async fn test_real_http_range_server_and_304_refresh() {
    let dir = temp_dir("http");
    let uri = format!("file://{}", dir.display());

    let mut writer = open_uri(
        IndexConfig::file(&uri)
            .dimensions(16)
            .metric(Metric::Cosine),
    )
    .await
    .unwrap();
    let docs: Vec<Document> = (0..120)
        .map(|i| {
            let mut m = MetadataMap::new();
            m.insert("category".into(), json!(if i % 2 == 0 { "storage" } else { "ai" }));
            Document {
                id: format!("h-{i}"),
                text: Some(format!("buckseek http range cdn document {i} sqlite r2")),
                fields: None,
                vector: Some((0..16).map(|d| if d == i % 16 { 1.0 } else { 0.05 }).collect()),
                metadata: Some(m),
            }
        })
        .collect();
    writer.upsert(&docs).await.unwrap();

    let (base_url, range_reqs, server_task) = spawn_range_http_server(dir.clone());

    let mut reader = open_uri(IndexConfig::http(&base_url)).await.unwrap();
    range_reqs.store(0, Ordering::Relaxed);

    let q = SearchQuery::hybrid("sqlite r2 range", (0..16).map(|d| if d == 0 { 1.0 } else { 0.05 }).collect())
        .filter(json!({ "category": "storage" }))
        .top_k(5)
        .fusion(FusionMode::Rrf { k: 60.0 });
    let hits = reader.search(&q).await.unwrap();
    let cold_ranges = range_reqs.load(Ordering::Relaxed);
    assert!(!hits.is_empty());
    assert!(
        cold_ranges > 0 && cold_ranges <= 6,
        "expected 1..=6 real HTTP Range requests cold, got {cold_ranges}"
    );

    // Warm search hits LRU cache -> 0 Range requests over TCP
    range_reqs.store(0, Ordering::Relaxed);
    let _warm = reader.search(&q).await.unwrap();
    assert_eq!(range_reqs.load(Ordering::Relaxed), 0);

    // Conditional ETag refresh returns false (304 Not Modified)
    assert!(!reader.refresh().await.unwrap());

    // Write a new doc and confirm refresh() detects it
    writer
        .upsert(&[Document {
            id: "h-new".into(),
            text: Some("freshly published cdn update".into()),
            fields: None,
            vector: Some(vec![0.5; 16]),
            metadata: None,
        }])
        .await
        .unwrap();
    assert!(reader.refresh().await.unwrap());

    // HTTP client is strictly read-only
    let err = reader
        .upsert(&[Document {
            id: "nope".into(),
            text: None,
            fields: None,
            vector: None,
            metadata: None,
        }])
        .await
        .unwrap_err();
    assert_eq!(err.code(), "ERR_READ_ONLY");

    server_task.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn test_all_quantizations_and_metrics() {
    for quant in [
        Quantization::Sq8,
        Quantization::Bq1,
        Quantization::Pq8,
        Quantization::F16,
    ] {
        for metric in [Metric::Cosine, Metric::Dot, Metric::L2] {
            let mut idx = open_uri(
                IndexConfig::memory()
                    .dimensions(16)
                    .metric(metric)
                    .quantization(quant),
            )
            .await
            .unwrap();
            let mut docs = Vec::new();
            for i in 0..40 {
                let v: Vec<f32> = if i == 0 {
                    vec![1.0; 16]
                } else {
                    vec![-0.5 + (i as f32 * 0.01); 16]
                };
                docs.push(Document {
                    id: format!("q-{i}"),
                    text: Some(format!("quant {quant:?} metric {metric:?} doc {i}")),
                    fields: None,
                    vector: Some(v),
                    metadata: None,
                });
            }
            idx.upsert(&docs).await.unwrap();
            let hits = idx
                .search(&SearchQuery::vector(vec![1.0; 16]).top_k(3))
                .await
                .unwrap();
            assert!(!hits.is_empty(), "empty hits for {quant:?}/{metric:?}");
            // Compact must succeed cleanly for every quantization (incl. PQ8 decode!)
            let comp = idx.compact().await.unwrap();
            assert_eq!(comp.total_docs, 40);
        }
    }
}
