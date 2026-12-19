//! WASM bindings for Cloudflare Workers (`R2Bucket` binding), browsers, and Node/Bun/Deno.

#[cfg(target_arch = "wasm32")]
use buckseek::{
    open_index, Document, Index, IndexConfig, MemoryStore, Metric, Quantization, SearchQuery,
    TextAnalyzer,
};
#[cfg(target_arch = "wasm32")]
use buckseek_core::{BuckseekError, Result as BResult};
#[cfg(target_arch = "wasm32")]
use buckseek_storage::{RangeStore, StoredObject};
#[cfg(target_arch = "wasm32")]
use js_sys::{Function, Object, Reflect, Uint8Array};
#[cfg(target_arch = "wasm32")]
use std::sync::Arc;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::JsFuture;

/// JavaScript R2Bucket adapter calling native Cloudflare Workers R2 methods:
/// `bucket.get(key, { range: { offset, length } })` and `bucket.put(key, data, { onlyIf })`.
#[cfg(target_arch = "wasm32")]
pub struct JsR2Store {
    bucket: JsValue,
    prefix: String,
    read_only: bool,
}

#[cfg(target_arch = "wasm32")]
impl JsR2Store {
    pub fn new(bucket: JsValue, prefix: String, read_only: bool) -> Self {
        Self {
            bucket,
            prefix: prefix.trim_matches('/').to_string(),
            read_only,
        }
    }

    fn full_key(&self, key: &str) -> String {
        if self.prefix.is_empty() {
            key.to_string()
        } else {
            format!("{}/{}", self.prefix, key.trim_start_matches('/'))
        }
    }

    fn method(&self, name: &str) -> BResult<Function> {
        let val = Reflect::get(&self.bucket, &JsValue::from_str(name))
            .map_err(|e| BuckseekError::Storage(format!("missing R2 method {name}: {e:?}")))?;
        val.dyn_into::<Function>()
            .map_err(|_| BuckseekError::Storage(format!("R2 property {name} is not a function")))
    }

    async fn read_body_bytes(obj: &JsValue) -> BResult<Vec<u8>> {
        let ab_fn = Reflect::get(obj, &JsValue::from_str("arrayBuffer"))
            .map_err(|e| BuckseekError::Storage(format!("R2 object missing arrayBuffer: {e:?}")))?
            .dyn_into::<Function>()
            .map_err(|_| BuckseekError::Storage("arrayBuffer is not callable".into()))?;
        let promise = ab_fn
            .call0(obj)
            .map_err(|e| BuckseekError::Storage(format!("arrayBuffer call failed: {e:?}")))?;
        let ab = JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("arrayBuffer reject: {e:?}")))?;
        Ok(Uint8Array::new(&ab).to_vec())
    }

    fn read_etag(obj: &JsValue) -> String {
        Reflect::get(obj, &JsValue::from_str("httpEtag"))
            .or_else(|_| Reflect::get(obj, &JsValue::from_str("etag")))
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_default()
    }
}

#[cfg(target_arch = "wasm32")]
#[async_trait::async_trait(?Send)]
impl RangeStore for JsR2Store {
    async fn get(&self, key: &str) -> BResult<Option<StoredObject>> {
        let f = self.method("get")?;
        let promise = f
            .call1(&self.bucket, &JsValue::from_str(&self.full_key(key)))
            .map_err(|e| BuckseekError::Storage(format!("R2 get threw: {e:?}")))?;
        let res = JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("R2 get rejected: {e:?}")))?;
        if res.is_null() || res.is_undefined() {
            return Ok(None);
        }
        let etag = Self::read_etag(&res);
        let bytes = Self::read_body_bytes(&res).await?;
        Ok(Some(StoredObject { bytes, etag }))
    }

    async fn get_if_none_match(&self, key: &str, etag: &str) -> BResult<Option<StoredObject>> {
        let f = self.method("get")?;
        let opts = Object::new();
        let only_if = Object::new();
        let _ = Reflect::set(&only_if, &JsValue::from_str("etagDoesNotMatch"), &JsValue::from_str(etag));
        let _ = Reflect::set(&opts, &JsValue::from_str("onlyIf"), &only_if);
        let promise = f
            .call2(&self.bucket, &JsValue::from_str(&self.full_key(key)), &opts)
            .map_err(|e| BuckseekError::Storage(format!("R2 conditional get threw: {e:?}")))?;
        let res = JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("R2 conditional get rejected: {e:?}")))?;
        if res.is_null() || res.is_undefined() {
            return Ok(None);
        }
        // R2 returns an R2Object (without `arrayBuffer`) when onlyIf did not match.
        let has_body = Reflect::get(&res, &JsValue::from_str("arrayBuffer"))
            .map(|v| v.is_function())
            .unwrap_or(false);
        if !has_body {
            return Ok(None);
        }
        let new_etag = Self::read_etag(&res);
        if new_etag == etag {
            return Ok(None);
        }
        let bytes = Self::read_body_bytes(&res).await?;
        Ok(Some(StoredObject {
            bytes,
            etag: new_etag,
        }))
    }

    async fn get_range(&self, key: &str, offset: u64, len: u64) -> BResult<Vec<u8>> {
        let f = self.method("get")?;
        let opts = Object::new();
        let range = Object::new();
        let _ = Reflect::set(&range, &JsValue::from_str("offset"), &JsValue::from_f64(offset as f64));
        let _ = Reflect::set(&range, &JsValue::from_str("length"), &JsValue::from_f64(len as f64));
        let _ = Reflect::set(&opts, &JsValue::from_str("range"), &range);
        let promise = f
            .call2(&self.bucket, &JsValue::from_str(&self.full_key(key)), &opts)
            .map_err(|e| BuckseekError::Storage(format!("R2 get_range threw: {e:?}")))?;
        let res = JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("R2 get_range rejected: {e:?}")))?;
        if res.is_null() || res.is_undefined() {
            return Err(BuckseekError::Storage(format!("object not found: {key}")));
        }
        Self::read_body_bytes(&res).await
    }

    async fn get_suffix(&self, key: &str, suffix_len: u64) -> BResult<Vec<u8>> {
        let f = self.method("get")?;
        let opts = Object::new();
        let range = Object::new();
        let _ = Reflect::set(&range, &JsValue::from_str("suffix"), &JsValue::from_f64(suffix_len as f64));
        let _ = Reflect::set(&opts, &JsValue::from_str("range"), &range);
        let promise = f
            .call2(&self.bucket, &JsValue::from_str(&self.full_key(key)), &opts)
            .map_err(|e| BuckseekError::Storage(format!("R2 get_suffix threw: {e:?}")))?;
        let res = JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("R2 get_suffix rejected: {e:?}")))?;
        if res.is_null() || res.is_undefined() {
            return Err(BuckseekError::Storage(format!("object not found: {key}")));
        }
        Self::read_body_bytes(&res).await
    }

    async fn put(&self, key: &str, data: Vec<u8>) -> BResult<String> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("R2 store is read-only".into()));
        }
        let f = self.method("put")?;
        let buf = Uint8Array::from(data.as_slice());
        let promise = f
            .call2(&self.bucket, &JsValue::from_str(&self.full_key(key)), &buf)
            .map_err(|e| BuckseekError::Storage(format!("R2 put threw: {e:?}")))?;
        let res = JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("R2 put rejected: {e:?}")))?;
        Ok(Self::read_etag(&res))
    }

    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> BResult<Option<String>> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("R2 store is read-only".into()));
        }
        let f = self.method("put")?;
        let buf = Uint8Array::from(data.as_slice());
        let opts = Object::new();
        let only_if = Object::new();
        let _ = Reflect::set(&only_if, &JsValue::from_str("etagDoesNotMatch"), &JsValue::from_str("*"));
        let _ = Reflect::set(&opts, &JsValue::from_str("onlyIf"), &only_if);
        let promise = f
            .call3(&self.bucket, &JsValue::from_str(&self.full_key(key)), &buf, &opts)
            .map_err(|e| BuckseekError::Storage(format!("R2 conditional put threw: {e:?}")))?;
        let res = JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("R2 conditional put rejected: {e:?}")))?;
        if res.is_null() || res.is_undefined() {
            return Ok(None);
        }
        Ok(Some(Self::read_etag(&res)))
    }

    async fn put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> BResult<Option<String>> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("R2 store is read-only".into()));
        }
        let f = self.method("put")?;
        let buf = Uint8Array::from(data.as_slice());
        let opts = Object::new();
        let only_if = Object::new();
        let _ = Reflect::set(&only_if, &JsValue::from_str("etagMatches"), &JsValue::from_str(etag));
        let _ = Reflect::set(&opts, &JsValue::from_str("onlyIf"), &only_if);
        let promise = f
            .call3(&self.bucket, &JsValue::from_str(&self.full_key(key)), &buf, &opts)
            .map_err(|e| BuckseekError::Storage(format!("R2 put_if_match threw: {e:?}")))?;
        let res = JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("R2 put_if_match rejected: {e:?}")))?;
        if res.is_null() || res.is_undefined() {
            return Ok(None);
        }
        Ok(Some(Self::read_etag(&res)))
    }

    async fn delete(&self, key: &str) -> BResult<()> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("R2 store is read-only".into()));
        }
        let f = self.method("delete")?;
        let promise = f
            .call1(&self.bucket, &JsValue::from_str(&self.full_key(key)))
            .map_err(|e| BuckseekError::Storage(format!("R2 delete threw: {e:?}")))?;
        let _ = JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("R2 delete rejected: {e:?}")))?;
        Ok(())
    }

    fn is_read_only(&self) -> bool {
        self.read_only
    }
}

#[cfg(target_arch = "wasm32")]
fn parse_config(config_json: &str) -> BResult<IndexConfig> {
    let val: serde_json::Value = serde_json::from_str(config_json)
        .map_err(|e| BuckseekError::InvalidFormat(format!("invalid config json: {e}")))?;
    let mut cfg = IndexConfig::default().max_cache_bytes(buckseek::DEFAULT_WORKERS_CACHE_BYTES);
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
            BuckseekError::InvalidFormat(format!("unknown analyzer '{a}'"))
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
    Ok(cfg)
}

#[cfg(target_arch = "wasm32")]
fn to_js_err(e: BuckseekError) -> JsValue {
    let obj = Object::new();
    let _ = Reflect::set(&obj, &JsValue::from_str("code"), &JsValue::from_str(e.code()));
    let _ = Reflect::set(&obj, &JsValue::from_str("message"), &JsValue::from_str(&e.to_string()));
    obj.into()
}

#[cfg(target_arch = "wasm32")]
pub struct JsHttpRangeStore {
    base_url: String,
}

#[cfg(target_arch = "wasm32")]
impl JsHttpRangeStore {
    pub fn new(base_url: String) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
        }
    }

    fn url(&self, key: &str) -> String {
        format!("{}/{}", self.base_url, key.trim_start_matches('/'))
    }

    async fn fetch_with_headers(url: &str, headers: &[(&str, &str)]) -> BResult<(u16, String, Vec<u8>)> {
        let global = js_sys::global();
        let fetch_val = Reflect::get(&global, &JsValue::from_str("fetch"))
            .map_err(|e| BuckseekError::Storage(format!("global fetch unavailable: {e:?}")))?;
        let fetch_fn = fetch_val
            .dyn_into::<Function>()
            .map_err(|_| BuckseekError::Storage("global fetch is not callable".into()))?;

        let init = Object::new();
        let hdrs = Object::new();
        for &(k, v) in headers {
            let _ = Reflect::set(&hdrs, &JsValue::from_str(k), &JsValue::from_str(v));
        }
        let _ = Reflect::set(&init, &JsValue::from_str("headers"), &hdrs);

        let promise = fetch_fn
            .call2(&global, &JsValue::from_str(url), &init)
            .map_err(|e| BuckseekError::Storage(format!("fetch threw: {e:?}")))?;
        let resp = JsFuture::from(js_sys::Promise::from(promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("fetch rejected: {e:?}")))?;

        let status = Reflect::get(&resp, &JsValue::from_str("status"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as u16;

        let mut etag = String::new();
        if let Ok(resp_hdrs) = Reflect::get(&resp, &JsValue::from_str("headers")) {
            if let Ok(get_fn) = Reflect::get(&resp_hdrs, &JsValue::from_str("get")) {
                if let Ok(f) = get_fn.dyn_into::<Function>() {
                    if let Ok(val) = f.call1(&resp_hdrs, &JsValue::from_str("etag")) {
                        etag = val.as_string().unwrap_or_default();
                    }
                }
            }
        }

        if status == 304 || status == 404 {
            return Ok((status, etag, Vec::new()));
        }
        if !(200..300).contains(&status) {
            return Err(BuckseekError::Storage(format!("http fetch returned status {status} for {url}")));
        }

        let ab_fn = Reflect::get(&resp, &JsValue::from_str("arrayBuffer"))
            .map_err(|e| BuckseekError::Storage(format!("response missing arrayBuffer: {e:?}")))?
            .dyn_into::<Function>()
            .map_err(|_| BuckseekError::Storage("arrayBuffer not callable".into()))?;
        let ab_promise = ab_fn
            .call0(&resp)
            .map_err(|e| BuckseekError::Storage(format!("arrayBuffer call failed: {e:?}")))?;
        let ab = JsFuture::from(js_sys::Promise::from(ab_promise))
            .await
            .map_err(|e| BuckseekError::Storage(format!("arrayBuffer reject: {e:?}")))?;
        Ok((status, etag, Uint8Array::new(&ab).to_vec()))
    }
}

#[cfg(target_arch = "wasm32")]
#[async_trait::async_trait(?Send)]
impl RangeStore for JsHttpRangeStore {
    async fn get(&self, key: &str) -> BResult<Option<StoredObject>> {
        let (status, etag, bytes) = Self::fetch_with_headers(&self.url(key), &[]).await?;
        if status == 404 {
            return Ok(None);
        }
        Ok(Some(StoredObject { bytes, etag }))
    }

    async fn get_if_none_match(&self, key: &str, etag: &str) -> BResult<Option<StoredObject>> {
        let (status, new_etag, bytes) =
            Self::fetch_with_headers(&self.url(key), &[("If-None-Match", etag)]).await?;
        if status == 304 || status == 404 {
            return Ok(None);
        }
        Ok(Some(StoredObject {
            bytes,
            etag: new_etag,
        }))
    }

    async fn get_range(&self, key: &str, offset: u64, len: u64) -> BResult<Vec<u8>> {
        let end = offset + len.saturating_sub(1);
        let range_val = format!("bytes={offset}-{end}");
        let (status, _, bytes) =
            Self::fetch_with_headers(&self.url(key), &[("Range", &range_val)]).await?;
        if status == 404 {
            return Err(BuckseekError::Storage(format!("object not found: {key}")));
        }
        Ok(bytes)
    }

    async fn get_suffix(&self, key: &str, suffix_len: u64) -> BResult<Vec<u8>> {
        let range_val = format!("bytes=-{suffix_len}");
        let (status, _, bytes) =
            Self::fetch_with_headers(&self.url(key), &[("Range", &range_val)]).await?;
        if status == 404 {
            return Err(BuckseekError::Storage(format!("object not found: {key}")));
        }
        Ok(bytes)
    }

    async fn put(&self, _key: &str, _data: Vec<u8>) -> BResult<String> {
        Err(BuckseekError::ReadOnly("WASM HTTP range store is read-only".into()))
    }
    async fn put_if_not_exists(&self, _key: &str, _data: Vec<u8>) -> BResult<Option<String>> {
        Err(BuckseekError::ReadOnly("WASM HTTP range store is read-only".into()))
    }
    async fn put_if_match(&self, _key: &str, _etag: &str, _data: Vec<u8>) -> BResult<Option<String>> {
        Err(BuckseekError::ReadOnly("WASM HTTP range store is read-only".into()))
    }
    async fn delete(&self, _key: &str) -> BResult<()> {
        Err(BuckseekError::ReadOnly("WASM HTTP range store is read-only".into()))
    }
    fn is_read_only(&self) -> bool {
        true
    }
}

#[cfg(target_arch = "wasm32")]
enum BackendIndex {
    Memory(Index<MemoryStore>),
    R2(Index<JsR2Store>),
    Http(Index<JsHttpRangeStore>),
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub struct WasmIndex {
    inner: BackendIndex,
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl WasmIndex {
    #[wasm_bindgen(js_name = openMemory)]
    pub async fn open_memory(config_json: String) -> std::result::Result<WasmIndex, JsValue> {
        let cfg = parse_config(&config_json).map_err(to_js_err)?;
        let store = Arc::new(MemoryStore::new());
        let idx = open_index(store, cfg).await.map_err(to_js_err)?;
        Ok(WasmIndex {
            inner: BackendIndex::Memory(idx),
        })
    }

    #[wasm_bindgen(js_name = openR2)]
    pub async fn open_r2(
        bucket: JsValue,
        prefix: String,
        config_json: String,
    ) -> std::result::Result<WasmIndex, JsValue> {
        let cfg = parse_config(&config_json).map_err(to_js_err)?;
        let store = Arc::new(JsR2Store::new(bucket, prefix, cfg.read_only));
        let idx = open_index(store, cfg).await.map_err(to_js_err)?;
        Ok(WasmIndex {
            inner: BackendIndex::R2(idx),
        })
    }

    #[wasm_bindgen(js_name = openHttp)]
    pub async fn open_http(
        base_url: String,
        config_json: String,
    ) -> std::result::Result<WasmIndex, JsValue> {
        let mut cfg = parse_config(&config_json).map_err(to_js_err)?;
        cfg.read_only = true;
        let store = Arc::new(JsHttpRangeStore::new(base_url));
        let idx = open_index(store, cfg).await.map_err(to_js_err)?;
        Ok(WasmIndex {
            inner: BackendIndex::Http(idx),
        })
    }

    pub async fn upsert(&mut self, docs_json: String) -> std::result::Result<String, JsValue> {
        let docs: Vec<Document> = serde_json::from_str(&docs_json)
            .map_err(|e| to_js_err(BuckseekError::InvalidQuery(e.to_string())))?;
        let res = match &mut self.inner {
            BackendIndex::Memory(i) => i.upsert(&docs).await,
            BackendIndex::R2(i) => i.upsert(&docs).await,
            BackendIndex::Http(i) => i.upsert(&docs).await,
        }
        .map_err(to_js_err)?;
        serde_json::to_string(&res).map_err(|e| to_js_err(BuckseekError::InvalidFormat(e.to_string())))
    }

    #[wasm_bindgen(js_name = queueUpsert)]
    pub async fn queue_upsert(&mut self, docs_json: String) -> std::result::Result<JsValue, JsValue> {
        let docs: Vec<Document> = serde_json::from_str(&docs_json)
            .map_err(|e| to_js_err(BuckseekError::InvalidQuery(e.to_string())))?;
        let res = match &mut self.inner {
            BackendIndex::Memory(i) => i.queue_upsert(&docs).await,
            BackendIndex::R2(i) => i.queue_upsert(&docs).await,
            BackendIndex::Http(i) => i.queue_upsert(&docs).await,
        }
        .map_err(to_js_err)?;
        match res {
            Some(r) => {
                let s = serde_json::to_string(&r)
                    .map_err(|e| to_js_err(BuckseekError::InvalidFormat(e.to_string())))?;
                Ok(JsValue::from_str(&s))
            }
            None => Ok(JsValue::NULL),
        }
    }

    pub async fn flush(&mut self) -> std::result::Result<String, JsValue> {
        let res = match &mut self.inner {
            BackendIndex::Memory(i) => i.flush().await,
            BackendIndex::R2(i) => i.flush().await,
            BackendIndex::Http(i) => i.flush().await,
        }
        .map_err(to_js_err)?;
        serde_json::to_string(&res).map_err(|e| to_js_err(BuckseekError::InvalidFormat(e.to_string())))
    }

    #[wasm_bindgen(js_name = pendingCount)]
    pub fn pending_count(&self) -> u32 {
        match &self.inner {
            BackendIndex::Memory(i) => i.pending_count() as u32,
            BackendIndex::R2(i) => i.pending_count() as u32,
            BackendIndex::Http(i) => i.pending_count() as u32,
        }
    }

    pub async fn delete(&mut self, ids_json: String) -> std::result::Result<String, JsValue> {
        let ids: Vec<String> = serde_json::from_str(&ids_json)
            .map_err(|e| to_js_err(BuckseekError::InvalidQuery(e.to_string())))?;
        let res = match &mut self.inner {
            BackendIndex::Memory(i) => i.delete(&ids).await,
            BackendIndex::R2(i) => i.delete(&ids).await,
            BackendIndex::Http(i) => i.delete(&ids).await,
        }
        .map_err(to_js_err)?;
        serde_json::to_string(&res).map_err(|e| to_js_err(BuckseekError::InvalidFormat(e.to_string())))
    }

    pub async fn search(&mut self, query_json: String) -> std::result::Result<String, JsValue> {
        let query: SearchQuery = serde_json::from_str(&query_json)
            .map_err(|e| to_js_err(BuckseekError::InvalidQuery(e.to_string())))?;
        let hits = match &mut self.inner {
            BackendIndex::Memory(i) => i.search(&query).await,
            BackendIndex::R2(i) => i.search(&query).await,
            BackendIndex::Http(i) => i.search(&query).await,
        }
        .map_err(to_js_err)?;
        serde_json::to_string(&hits).map_err(|e| to_js_err(BuckseekError::InvalidFormat(e.to_string())))
    }

    pub async fn refresh(&mut self) -> std::result::Result<bool, JsValue> {
        match &mut self.inner {
            BackendIndex::Memory(i) => i.refresh().await,
            BackendIndex::R2(i) => i.refresh().await,
            BackendIndex::Http(i) => i.refresh().await,
        }
        .map_err(to_js_err)
    }

    pub async fn compact(&mut self) -> std::result::Result<String, JsValue> {
        let res = match &mut self.inner {
            BackendIndex::Memory(i) => i.compact().await,
            BackendIndex::R2(i) => i.compact().await,
            BackendIndex::Http(i) => i.compact().await,
        }
        .map_err(to_js_err)?;
        serde_json::to_string(&res).map_err(|e| to_js_err(BuckseekError::InvalidFormat(e.to_string())))
    }

    #[wasm_bindgen(js_name = waitForCompaction)]
    pub async fn wait_for_compaction(&mut self) -> std::result::Result<JsValue, JsValue> {
        Ok(JsValue::NULL)
    }

    #[wasm_bindgen(js_name = isCompacting)]
    pub fn is_compacting(&self) -> bool {
        false
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn wasm_target_note() -> &'static str {
    "Compile buckseek-wasm with wasm-pack for wasm32-unknown-unknown"
}
