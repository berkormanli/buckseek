//! NAPI-RS native addon exposing Buckseek to Node / Bun / Deno with full URI dispatch
//! (`memory://`, `file://`, `s3://`, and read-only `http://`/`https://`).

use buckseek::{
    open_uri, AnyStore, BuckseekError, Document, Index, IndexConfig, Metric, Quantization,
    SearchQuery, TextAnalyzer,
};
use napi::bindgen_prelude::*;
use napi_derive::napi;
use std::sync::Arc;
use tokio::sync::Mutex;

fn napi_err(e: BuckseekError) -> Error {
    Error::new(Status::GenericFailure, format!("{}: {}", e.code(), e))
}

#[napi]
pub struct NativeIndex {
    inner: Arc<Mutex<Index<AnyStore>>>,
}

#[napi]
impl NativeIndex {
    #[napi(factory)]
    pub async fn open(config_json: String) -> Result<Self> {
        let val: serde_json::Value = serde_json::from_str(&config_json)
            .map_err(|e| Error::new(Status::InvalidArg, format!("ERR_INVALID_FORMAT: {e}")))?;
        let mut cfg = IndexConfig::default();
        if let Some(b) = val.get("bucket").and_then(|v| v.as_str()) {
            cfg = cfg.bucket(b);
        }
        if let Some(ep) = val.get("endpoint").and_then(|v| v.as_str()) {
            cfg = cfg.endpoint(ep);
        }
        if let Some(d) = val.get("dimensions").and_then(|v| v.as_u64()) {
            cfg = cfg.dimensions(d as usize);
        }
        if let Some(m) = val.get("metric").and_then(|v| v.as_str()) {
            cfg = cfg.metric(match m {
                "dot" => Metric::Dot,
                "l2" => Metric::L2,
                _ => Metric::Cosine,
            });
        }
        if let Some(q) = val.get("quantization").and_then(|v| v.as_str()) {
            cfg = cfg.quantization(match q {
                "bq1" => Quantization::Bq1,
                "pq8" => Quantization::Pq8,
                "f16" => Quantization::F16,
                _ => Quantization::Sq8,
            });
        }
        if let Some(a) = val.get("analyzer").and_then(|v| v.as_str()) {
            let parsed = TextAnalyzer::from_name(a).ok_or_else(|| {
                Error::new(
                    Status::InvalidArg,
                    format!("ERR_INVALID_FORMAT: unknown analyzer '{a}'"),
                )
            })?;
            cfg = cfg.analyzer(parsed);
        }
        if let Some(ro) = val.get("readOnly").and_then(|v| v.as_bool()) {
            cfg = cfg.read_only(ro);
        }
        if let Some(mc) = val.get("maxCacheBytes").and_then(|v| v.as_u64()) {
            cfg = cfg.max_cache_bytes(mc as usize);
        }
        if let Some(ct) = val.get("compactionThreshold").and_then(|v| v.as_u64()) {
            cfg = cfg.compaction_threshold(ct as usize);
        }
        if let Some(ac) = val.get("autoCompact").and_then(|v| v.as_bool()) {
            cfg = cfg.auto_compact(ac);
        }
        if let Some(wb) = val.get("writeBatchSize").and_then(|v| v.as_u64()) {
            cfg = cfg.write_batch_size(wb as usize);
        }

        let idx = open_uri(cfg).await.map_err(napi_err)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(idx)),
        })
    }

    #[napi]
    pub async fn upsert(&self, docs_json: String) -> Result<String> {
        let docs: Vec<Document> = serde_json::from_str(&docs_json)
            .map_err(|e| Error::new(Status::InvalidArg, format!("ERR_INVALID_QUERY: {e}")))?;
        let mut guard = self.inner.lock().await;
        let res = guard.upsert(&docs).await.map_err(napi_err)?;
        serde_json::to_string(&res)
            .map_err(|e| Error::new(Status::GenericFailure, e.to_string()))
    }

    #[napi]
    pub async fn queue_upsert(&self, docs_json: String) -> Result<Option<String>> {
        let docs: Vec<Document> = serde_json::from_str(&docs_json)
            .map_err(|e| Error::new(Status::InvalidArg, format!("ERR_INVALID_QUERY: {e}")))?;
        let mut guard = self.inner.lock().await;
        match guard.queue_upsert(&docs).await.map_err(napi_err)? {
            Some(res) => Ok(Some(
                serde_json::to_string(&res)
                    .map_err(|e| Error::new(Status::GenericFailure, e.to_string()))?,
            )),
            None => Ok(None),
        }
    }

    #[napi]
    pub async fn flush(&self) -> Result<String> {
        let mut guard = self.inner.lock().await;
        let res = guard.flush().await.map_err(napi_err)?;
        serde_json::to_string(&res)
            .map_err(|e| Error::new(Status::GenericFailure, e.to_string()))
    }

    #[napi]
    pub async fn pending_count(&self) -> Result<u32> {
        let guard = self.inner.lock().await;
        Ok(guard.pending_count() as u32)
    }

    #[napi]
    pub async fn delete(&self, ids_json: String) -> Result<String> {
        let ids: Vec<String> = serde_json::from_str(&ids_json)
            .map_err(|e| Error::new(Status::InvalidArg, format!("ERR_INVALID_QUERY: {e}")))?;
        let mut guard = self.inner.lock().await;
        let res = guard.delete(&ids).await.map_err(napi_err)?;
        serde_json::to_string(&res)
            .map_err(|e| Error::new(Status::GenericFailure, e.to_string()))
    }

    #[napi]
    pub async fn search(&self, query_json: String) -> Result<String> {
        let query: SearchQuery = serde_json::from_str(&query_json)
            .map_err(|e| Error::new(Status::InvalidArg, format!("ERR_INVALID_QUERY: {e}")))?;
        let mut guard = self.inner.lock().await;
        let hits = guard.search(&query).await.map_err(napi_err)?;
        serde_json::to_string(&hits)
            .map_err(|e| Error::new(Status::GenericFailure, e.to_string()))
    }

    #[napi]
    pub async fn refresh(&self) -> Result<bool> {
        let mut guard = self.inner.lock().await;
        guard.refresh().await.map_err(napi_err)
    }

    #[napi]
    pub async fn compact(&self) -> Result<String> {
        let mut guard = self.inner.lock().await;
        let res = guard.compact().await.map_err(napi_err)?;
        serde_json::to_string(&res)
            .map_err(|e| Error::new(Status::GenericFailure, e.to_string()))
    }

    #[napi]
    pub async fn wait_for_compaction(&self) -> Result<Option<String>> {
        let mut guard = self.inner.lock().await;
        match guard.wait_for_compaction().await.map_err(napi_err)? {
            Some(res) => Ok(Some(
                serde_json::to_string(&res)
                    .map_err(|e| Error::new(Status::GenericFailure, e.to_string()))?,
            )),
            None => Ok(None),
        }
    }

    #[napi]
    pub async fn is_compacting(&self) -> Result<bool> {
        let guard = self.inner.lock().await;
        Ok(guard.is_compacting())
    }
}
