//! Buckseek CLI — zero-server hybrid search & benchmarking directly on S3, R2, file://, or HTTP Range.

use buckseek::{
    open_uri, Document, FusionMode, IndexConfig, Metric, Quantization, SearchQuery,
};
use buckseek_core::math::{cosine_similarity, normalize};
use buckseek_core::quantize::SplitMix64;
use buckseek_core::MetadataMap;
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::process::ExitCode;
use std::time::Instant;

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn parse_metric(s: &str) -> Metric {
    match s.to_lowercase().as_str() {
        "dot" => Metric::Dot,
        "l2" => Metric::L2,
        _ => Metric::Cosine,
    }
}

fn parse_quant(s: &str) -> Quantization {
    match s.to_lowercase().as_str() {
        "bq1" => Quantization::Bq1,
        "pq8" => Quantization::Pq8,
        "f16" => Quantization::F16,
        _ => Quantization::Sq8,
    }
}

fn print_usage() {
    eprintln!(
        "buckseek v0.1.0 — zero-server hybrid BM25 + vector search engine

USAGE:
  buckseek init    --bucket <uri> --dimensions <n> [--metric cosine|dot|l2] [--quantization sq8|bq1|pq8|f16] [--endpoint <url>]
  buckseek upsert  --bucket <uri> --input <docs.jsonl> [--endpoint <url>]
  buckseek search  --bucket <uri> [--text \"...\"] [--vector \"[...]\"] [--filter '{{...}}'] [--top-k 10] [--nprobe 8] [--json]
  buckseek delete  --bucket <uri> --ids id1,id2 [--endpoint <url>]
  buckseek compact --bucket <uri> [--endpoint <url>]
  buckseek inspect --bucket <uri> [--endpoint <url>]
  buckseek bench   [--docs 10000] [--dims 384] [--queries 30]"
    );
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        print_usage();
        return ExitCode::FAILURE;
    };

    let res = match cmd {
        "init" => cmd_init(&args[1..]).await,
        "upsert" => cmd_upsert(&args[1..]).await,
        "search" => cmd_search(&args[1..]).await,
        "delete" => cmd_delete(&args[1..]).await,
        "compact" => cmd_compact(&args[1..]).await,
        "inspect" => cmd_inspect(&args[1..]).await,
        "bench" => cmd_bench(&args[1..]).await,
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => Err(format!("unknown subcommand: {other}")),
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn base_cfg(args: &[String]) -> Result<IndexConfig, String> {
    let bucket = arg_val(args, "--bucket").ok_or("missing --bucket <uri>")?;
    let mut cfg = IndexConfig::default().bucket(bucket);
    if let Some(ep) = arg_val(args, "--endpoint") {
        cfg = cfg.endpoint(ep);
    }
    Ok(cfg)
}

async fn cmd_init(args: &[String]) -> Result<(), String> {
    let dims: usize = arg_val(args, "--dimensions")
        .ok_or("missing --dimensions <n>")?
        .parse()
        .map_err(|e| format!("invalid --dimensions: {e}"))?;
    let mut cfg = base_cfg(args)?.dimensions(dims);
    if let Some(m) = arg_val(args, "--metric") {
        cfg = cfg.metric(parse_metric(&m));
    }
    if let Some(q) = arg_val(args, "--quantization") {
        cfg = cfg.quantization(parse_quant(&q));
    }
    let idx = open_uri(cfg).await.map_err(|e| format!("{}: {e}", e.code()))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "initialized": true,
            "format": idx.format(),
            "generation": idx.manifest().generation,
        }))
        .unwrap()
    );
    Ok(())
}

async fn cmd_upsert(args: &[String]) -> Result<(), String> {
    let input = arg_val(args, "--input").ok_or("missing --input <docs.jsonl>")?;
    let text = fs::read_to_string(&input).map_err(|e| format!("read {input}: {e}"))?;
    let mut docs = Vec::new();
    for (lineno, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let doc: Document = serde_json::from_str(trimmed)
            .map_err(|e| format!("line {}: invalid document JSON: {e}", lineno + 1))?;
        docs.push(doc);
    }
    let cfg = base_cfg(args)?;
    let mut idx = open_uri(cfg).await.map_err(|e| format!("{}: {e}", e.code()))?;
    let res = idx
        .upsert(&docs)
        .await
        .map_err(|e| format!("{}: {e}", e.code()))?;
    println!("{}", serde_json::to_string_pretty(&res).unwrap());
    Ok(())
}

async fn cmd_search(args: &[String]) -> Result<(), String> {
    let cfg = base_cfg(args)?.read_only(true);
    let mut idx = open_uri(cfg).await.map_err(|e| format!("{}: {e}", e.code()))?;
    let mut q = SearchQuery::default();
    if let Some(t) = arg_val(args, "--text") {
        q.text = Some(t);
    }
    if let Some(v) = arg_val(args, "--vector") {
        q.vector = Some(
            serde_json::from_str::<Vec<f32>>(&v)
                .map_err(|e| format!("invalid --vector JSON: {e}"))?,
        );
    }
    if let Some(f) = arg_val(args, "--filter") {
        q.filter = Some(
            serde_json::from_str::<serde_json::Value>(&f)
                .map_err(|e| format!("invalid --filter JSON: {e}"))?,
        );
    }
    if let Some(k) = arg_val(args, "--top-k") {
        q.top_k = k.parse().map_err(|e| format!("invalid --top-k: {e}"))?;
    }
    if let Some(np) = arg_val(args, "--nprobe") {
        q.nprobe = np.parse().map_err(|e| format!("invalid --nprobe: {e}"))?;
    }
    q.fusion = FusionMode::Rrf { k: 60.0 };

    idx.reset_stats();
    let t0 = Instant::now();
    let hits = idx
        .search(&q)
        .await
        .map_err(|e| format!("{}: {e}", e.code()))?;
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let stats = idx.stats();

    if has_flag(args, "--json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "elapsedMs": elapsed_ms,
                "rangeGets": stats.range_get_count,
                "bytesRead": stats.bytes_read,
                "hits": hits,
            }))
            .unwrap()
        );
    } else {
        for (i, h) in hits.iter().enumerate() {
            println!(
                "#{:<2}  {:<24}  score={:.4}  bm25={}  vec={}",
                i + 1,
                h.id,
                h.score,
                h.bm25_score.map(|v| format!("{v:.3}")).unwrap_or_else(|| "-".into()),
                h.vector_score.map(|v| format!("{v:.3}")).unwrap_or_else(|| "-".into()),
            );
        }
        println!(
            "-> {} hits in {:.2} ms · {} Range GETs ({:.1} KiB)",
            hits.len(),
            elapsed_ms,
            stats.range_get_count,
            stats.bytes_read as f64 / 1024.0
        );
    }
    Ok(())
}

async fn cmd_delete(args: &[String]) -> Result<(), String> {
    let ids_raw = arg_val(args, "--ids").ok_or("missing --ids id1,id2")?;
    let ids: Vec<String> = ids_raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let cfg = base_cfg(args)?;
    let mut idx = open_uri(cfg).await.map_err(|e| format!("{}: {e}", e.code()))?;
    let res = idx
        .delete(&ids)
        .await
        .map_err(|e| format!("{}: {e}", e.code()))?;
    println!("{}", serde_json::to_string_pretty(&res).unwrap());
    Ok(())
}

async fn cmd_compact(args: &[String]) -> Result<(), String> {
    let cfg = base_cfg(args)?;
    let mut idx = open_uri(cfg).await.map_err(|e| format!("{}: {e}", e.code()))?;
    let res = idx
        .compact()
        .await
        .map_err(|e| format!("{}: {e}", e.code()))?;
    println!("{}", serde_json::to_string_pretty(&res).unwrap());
    Ok(())
}

async fn cmd_inspect(args: &[String]) -> Result<(), String> {
    let cfg = base_cfg(args)?.read_only(true);
    let idx = open_uri(cfg).await.map_err(|e| format!("{}: {e}", e.code()))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "format": idx.format(),
            "manifest": idx.manifest(),
        }))
        .unwrap()
    );
    Ok(())
}

async fn cmd_bench(args: &[String]) -> Result<(), String> {
    let num_docs: usize = arg_val(args, "--docs")
        .and_then(|s| s.parse().ok())
        .unwrap_or(10_000);
    let dims: usize = arg_val(args, "--dims")
        .and_then(|s| s.parse().ok())
        .unwrap_or(384);
    let num_queries: usize = arg_val(args, "--queries")
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    let num_clusters = 32usize;

    let mut rng = SplitMix64::new(0xB0C5_B317);
    let centers: Vec<Vec<f32>> = (0..num_clusters)
        .map(|_| normalize(&(0..dims).map(|_| rng.next_f32() * 2.0 - 1.0).collect::<Vec<_>>()))
        .collect();
    let cats = ["storage", "search", "edge", "rust"];
    let mut docs = Vec::with_capacity(num_docs);
    for i in 0..num_docs {
        let c = i % num_clusters;
        let vec = normalize(
            &centers[c]
                .iter()
                .map(|&x| x + (rng.next_f32() * 2.0 - 1.0) * 0.08)
                .collect::<Vec<_>>(),
        );
        let cat = cats[(i / num_clusters) % cats.len()];
        let mut meta = MetadataMap::new();
        meta.insert("category".into(), json!(cat));
        docs.push(Document {
            id: format!("doc-{i}"),
            text: Some(format!("buckseek {cat} cluster_{c} hybrid bm25 vector range read")),
            fields: None,
            vector: Some(vec),
            metadata: Some(meta),
        });
    }

    let store = std::sync::Arc::new(buckseek::MemoryStore::new());
    let mut writer = buckseek::open_index(
        store.clone(),
        IndexConfig::default()
            .dimensions(dims)
            .metric(Metric::Cosine)
            .quantization(Quantization::Sq8)
            .small_segment_threshold(2000),
    )
    .await
    .map_err(|e| format!("{}: {e}", e.code()))?;

    let t_build = Instant::now();
    writer
        .upsert(&docs)
        .await
        .map_err(|e| format!("{}: {e}", e.code()))?;
    let build_ms = t_build.elapsed().as_secs_f64() * 1000.0;
    let index_bytes = store.total_bytes();

    // Cold hybrid query measurement
    let mut cold_reader = buckseek::open_index(store.clone(), IndexConfig::default().read_only(true))
        .await
        .map_err(|e| format!("{}: {e}", e.code()))?;
    buckseek::RangeStore::reset_stats(&*store);
    let t_cold = Instant::now();
    let _ = cold_reader
        .search(
            &SearchQuery::hybrid("hybrid bm25 range", centers[0].clone())
                .top_k(10)
                .nprobe(8),
        )
        .await
        .map_err(|e| format!("{}: {e}", e.code()))?;
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
    let cold_ranges = store.range_get_count();
    let cold_kib = store.bytes_read() as f64 / 1024.0;

    // Warm latency & recall@10
    let mut latencies_ms = Vec::with_capacity(num_queries);
    let mut recall_sum = 0.0f64;
    for qi in 0..num_queries {
        let base = &centers[qi % centers.len()];
        let qvec = normalize(
            &base
                .iter()
                .map(|&x| x + (rng.next_f32() * 2.0 - 1.0) * 0.04)
                .collect::<Vec<_>>(),
        );
        let mut gt: Vec<(String, f32)> = docs
            .iter()
            .map(|d| (d.id.clone(), cosine_similarity(&qvec, d.vector.as_ref().unwrap())))
            .collect();
        gt.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        let gt_set: HashSet<String> = gt.into_iter().take(10).map(|(id, _)| id).collect();

        let tq = Instant::now();
        let hits = writer
            .search(&SearchQuery::vector(qvec).top_k(10).nprobe(8))
            .await
            .map_err(|e| format!("{}: {e}", e.code()))?;
        latencies_ms.push(tq.elapsed().as_secs_f64() * 1000.0);
        let found = hits.iter().filter(|h| gt_set.contains(&h.id)).count();
        recall_sum += found as f64 / 10.0;
    }
    latencies_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = latencies_ms[latencies_ms.len() / 2];
    let p95 = latencies_ms[((latencies_ms.len() as f64 * 0.95).floor() as usize)
        .min(latencies_ms.len() - 1)];
    let recall = recall_sum / num_queries as f64;

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "docs": num_docs,
            "dimensions": dims,
            "quantization": "sq8",
            "nprobe": 8,
            "indexSizeMiB": (index_bytes as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0,
            "rawFloat32MiB": ((num_docs * dims * 4) as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0,
            "buildMs": (build_ms * 100.0).round() / 100.0,
            "coldQueryMs": (cold_ms * 100.0).round() / 100.0,
            "coldRangeGets": cold_ranges,
            "coldKiBRead": (cold_kib * 10.0).round() / 10.0,
            "warmP50Ms": (p50 * 100.0).round() / 100.0,
            "warmP95Ms": (p95 * 100.0).round() / 100.0,
            "recallAt10": (recall * 10000.0).round() / 10000.0,
        }))
        .unwrap()
    );
    Ok(())
}
