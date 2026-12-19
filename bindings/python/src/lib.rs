//! PyO3 native extension module for Buckseek (build with `maturin develop --release`).

use buckseek::{
    open_uri, AnyStore, Document, Index, IndexConfig, Metric, Quantization, SearchQuery,
    TextAnalyzer,
};
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use std::sync::Mutex;
use tokio::runtime::Runtime;

#[pyclass]
struct PyIndex {
    rt: Runtime,
    inner: Mutex<Index<AnyStore>>,
}

#[pymethods]
impl PyIndex {
    #[staticmethod]
    fn open(config_json: String) -> PyResult<Self> {
        let val: serde_json::Value = serde_json::from_str(&config_json)
            .map_err(|e| PyRuntimeError::new_err(format!("ERR_INVALID_FORMAT: {e}")))?;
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
                PyRuntimeError::new_err(format!("ERR_INVALID_FORMAT: unknown analyzer '{a}'"))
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
        let rt = Runtime::new().map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        let idx = rt
            .block_on(open_uri(cfg))
            .map_err(|e| PyRuntimeError::new_err(format!("{}: {e}", e.code())))?;
        Ok(Self {
            rt,
            inner: Mutex::new(idx),
        })
    }

    fn upsert(&self, docs_json: String) -> PyResult<String> {
        let docs: Vec<Document> = serde_json::from_str(&docs_json)
            .map_err(|e| PyRuntimeError::new_err(format!("ERR_INVALID_QUERY: {e}")))?;
        let mut guard = self.inner.lock().unwrap();
        let res = self
            .rt
            .block_on(guard.upsert(&docs))
            .map_err(|e| PyRuntimeError::new_err(format!("{}: {e}", e.code())))?;
        serde_json::to_string(&res).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    fn queue_upsert(&self, docs_json: String) -> PyResult<Option<String>> {
        let docs: Vec<Document> = serde_json::from_str(&docs_json)
            .map_err(|e| PyRuntimeError::new_err(format!("ERR_INVALID_QUERY: {e}")))?;
        let mut guard = self.inner.lock().unwrap();
        match self
            .rt
            .block_on(guard.queue_upsert(&docs))
            .map_err(|e| PyRuntimeError::new_err(format!("{}: {e}", e.code())))?
        {
            Some(res) => Ok(Some(
                serde_json::to_string(&res).map_err(|e| PyRuntimeError::new_err(e.to_string()))?,
            )),
            None => Ok(None),
        }
    }

    fn flush(&self) -> PyResult<String> {
        let mut guard = self.inner.lock().unwrap();
        let res = self
            .rt
            .block_on(guard.flush())
            .map_err(|e| PyRuntimeError::new_err(format!("{}: {e}", e.code())))?;
        serde_json::to_string(&res).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    fn delete(&self, ids_json: String) -> PyResult<String> {
        let ids: Vec<String> = serde_json::from_str(&ids_json)
            .map_err(|e| PyRuntimeError::new_err(format!("ERR_INVALID_QUERY: {e}")))?;
        let mut guard = self.inner.lock().unwrap();
        let res = self
            .rt
            .block_on(guard.delete(&ids))
            .map_err(|e| PyRuntimeError::new_err(format!("{}: {e}", e.code())))?;
        serde_json::to_string(&res).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    fn search(&self, query_json: String) -> PyResult<String> {
        let q: SearchQuery = serde_json::from_str(&query_json)
            .map_err(|e| PyRuntimeError::new_err(format!("ERR_INVALID_QUERY: {e}")))?;
        let mut guard = self.inner.lock().unwrap();
        let hits = self
            .rt
            .block_on(guard.search(&q))
            .map_err(|e| PyRuntimeError::new_err(format!("{}: {e}", e.code())))?;
        serde_json::to_string(&hits).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    fn refresh(&self) -> PyResult<bool> {
        let mut guard = self.inner.lock().unwrap();
        self.rt
            .block_on(guard.refresh())
            .map_err(|e| PyRuntimeError::new_err(format!("{}: {e}", e.code())))
    }

    fn compact(&self) -> PyResult<String> {
        let mut guard = self.inner.lock().unwrap();
        let res = self
            .rt
            .block_on(guard.compact())
            .map_err(|e| PyRuntimeError::new_err(format!("{}: {e}", e.code())))?;
        serde_json::to_string(&res).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    fn wait_for_compaction(&self) -> PyResult<Option<String>> {
        let mut guard = self.inner.lock().unwrap();
        match self
            .rt
            .block_on(guard.wait_for_compaction())
            .map_err(|e| PyRuntimeError::new_err(format!("{}: {e}", e.code())))?
        {
            Some(res) => Ok(Some(
                serde_json::to_string(&res).map_err(|e| PyRuntimeError::new_err(e.to_string()))?,
            )),
            None => Ok(None),
        }
    }
}

#[pymodule]
fn _buckseek(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<PyIndex>()?;
    Ok(())
}
