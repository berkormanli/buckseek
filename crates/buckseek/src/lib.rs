//! High-level unified Buckseek Rust SDK.

pub use buckseek_core::{
    BuckseekError, CompactResult, DeleteResult, Document, FormatConfig, FusionMode, Manifest,
    MetadataMap, Metric, Quantization, Result, SearchHit, SearchQuery, TextAnalyzer, UpsertResult,
    DEFAULT_NATIVE_CACHE_BYTES, DEFAULT_WORKERS_CACHE_BYTES,
};
pub use buckseek_storage::{CoalescingCachedStore, MemoryStore, RangeStore, StorageStats, StoredObject};

#[cfg(not(target_arch = "wasm32"))]
pub use buckseek_storage::LocalFsStore;

#[cfg(all(feature = "s3", not(target_arch = "wasm32")))]
pub use buckseek_storage::s3::ObjectStoreBackend;

#[cfg(all(feature = "http", not(target_arch = "wasm32")))]
pub use buckseek_storage::http::HttpRangeStore;

use async_trait::async_trait;
use buckseek_index::IndexManager;
use buckseek_query::QueryEngine;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Unified runtime-dispatched storage backend enabling URI-based `open_uri()`.
pub enum AnyStore {
    Memory(MemoryStore),
    #[cfg(not(target_arch = "wasm32"))]
    LocalFs(LocalFsStore),
    #[cfg(all(feature = "s3", not(target_arch = "wasm32")))]
    S3(ObjectStoreBackend),
    #[cfg(all(feature = "http", not(target_arch = "wasm32")))]
    Http(HttpRangeStore),
}

#[cfg(not(target_arch = "wasm32"))]
#[async_trait]
impl RangeStore for AnyStore {
    async fn get(&self, key: &str) -> Result<Option<StoredObject>> {
        match self {
            Self::Memory(s) => s.get(key).await,
            Self::LocalFs(s) => s.get(key).await,
            #[cfg(feature = "s3")]
            Self::S3(s) => s.get(key).await,
            #[cfg(feature = "http")]
            Self::Http(s) => s.get(key).await,
        }
    }
    async fn get_if_none_match(&self, key: &str, etag: &str) -> Result<Option<StoredObject>> {
        match self {
            Self::Memory(s) => s.get_if_none_match(key, etag).await,
            Self::LocalFs(s) => s.get_if_none_match(key, etag).await,
            #[cfg(feature = "s3")]
            Self::S3(s) => s.get_if_none_match(key, etag).await,
            #[cfg(feature = "http")]
            Self::Http(s) => s.get_if_none_match(key, etag).await,
        }
    }
    async fn get_range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        match self {
            Self::Memory(s) => s.get_range(key, offset, len).await,
            Self::LocalFs(s) => s.get_range(key, offset, len).await,
            #[cfg(feature = "s3")]
            Self::S3(s) => s.get_range(key, offset, len).await,
            #[cfg(feature = "http")]
            Self::Http(s) => s.get_range(key, offset, len).await,
        }
    }
    async fn get_suffix(&self, key: &str, suffix_len: u64) -> Result<Vec<u8>> {
        match self {
            Self::Memory(s) => s.get_suffix(key, suffix_len).await,
            Self::LocalFs(s) => s.get_suffix(key, suffix_len).await,
            #[cfg(feature = "s3")]
            Self::S3(s) => s.get_suffix(key, suffix_len).await,
            #[cfg(feature = "http")]
            Self::Http(s) => s.get_suffix(key, suffix_len).await,
        }
    }
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<String> {
        match self {
            Self::Memory(s) => s.put(key, data).await,
            Self::LocalFs(s) => s.put(key, data).await,
            #[cfg(feature = "s3")]
            Self::S3(s) => s.put(key, data).await,
            #[cfg(feature = "http")]
            Self::Http(s) => s.put(key, data).await,
        }
    }
    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> Result<Option<String>> {
        match self {
            Self::Memory(s) => s.put_if_not_exists(key, data).await,
            Self::LocalFs(s) => s.put_if_not_exists(key, data).await,
            #[cfg(feature = "s3")]
            Self::S3(s) => s.put_if_not_exists(key, data).await,
            #[cfg(feature = "http")]
            Self::Http(s) => s.put_if_not_exists(key, data).await,
        }
    }
    async fn put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> Result<Option<String>> {
        match self {
            Self::Memory(s) => s.put_if_match(key, etag, data).await,
            Self::LocalFs(s) => s.put_if_match(key, etag, data).await,
            #[cfg(feature = "s3")]
            Self::S3(s) => s.put_if_match(key, etag, data).await,
            #[cfg(feature = "http")]
            Self::Http(s) => s.put_if_match(key, etag, data).await,
        }
    }
    async fn delete(&self, key: &str) -> Result<()> {
        match self {
            Self::Memory(s) => s.delete(key).await,
            Self::LocalFs(s) => s.delete(key).await,
            #[cfg(feature = "s3")]
            Self::S3(s) => s.delete(key).await,
            #[cfg(feature = "http")]
            Self::Http(s) => s.delete(key).await,
        }
    }
    fn is_read_only(&self) -> bool {
        match self {
            Self::Memory(s) => s.is_read_only(),
            Self::LocalFs(s) => s.is_read_only(),
            #[cfg(feature = "s3")]
            Self::S3(s) => s.is_read_only(),
            #[cfg(feature = "http")]
            Self::Http(s) => s.is_read_only(),
        }
    }
    fn stats(&self) -> StorageStats {
        match self {
            Self::Memory(s) => s.stats(),
            Self::LocalFs(s) => s.stats(),
            #[cfg(feature = "s3")]
            Self::S3(s) => s.stats(),
            #[cfg(feature = "http")]
            Self::Http(s) => s.stats(),
        }
    }
    fn reset_stats(&self) {
        match self {
            Self::Memory(s) => s.reset_stats(),
            Self::LocalFs(s) => s.reset_stats(),
            #[cfg(feature = "s3")]
            Self::S3(s) => s.reset_stats(),
            #[cfg(feature = "http")]
            Self::Http(s) => s.reset_stats(),
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[async_trait(?Send)]
impl RangeStore for AnyStore {
    async fn get(&self, key: &str) -> Result<Option<StoredObject>> {
        match self {
            Self::Memory(s) => s.get(key).await,
        }
    }
    async fn get_if_none_match(&self, key: &str, etag: &str) -> Result<Option<StoredObject>> {
        match self {
            Self::Memory(s) => s.get_if_none_match(key, etag).await,
        }
    }
    async fn get_range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        match self {
            Self::Memory(s) => s.get_range(key, offset, len).await,
        }
    }
    async fn get_suffix(&self, key: &str, suffix_len: u64) -> Result<Vec<u8>> {
        match self {
            Self::Memory(s) => s.get_suffix(key, suffix_len).await,
        }
    }
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<String> {
        match self {
            Self::Memory(s) => s.put(key, data).await,
        }
    }
    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> Result<Option<String>> {
        match self {
            Self::Memory(s) => s.put_if_not_exists(key, data).await,
        }
    }
    async fn put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> Result<Option<String>> {
        match self {
            Self::Memory(s) => s.put_if_match(key, etag, data).await,
        }
    }
    async fn delete(&self, key: &str) -> Result<()> {
        match self {
            Self::Memory(s) => s.delete(key).await,
        }
    }
    fn is_read_only(&self) -> bool {
        match self {
            Self::Memory(s) => s.is_read_only(),
        }
    }
    fn stats(&self) -> StorageStats {
        match self {
            Self::Memory(s) => s.stats(),
        }
    }
    fn reset_stats(&self) {
        match self {
            Self::Memory(s) => s.reset_stats(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct IndexConfig {
    pub bucket: Option<String>,
    pub endpoint: Option<String>,
    pub dimensions: Option<usize>,
    pub metric: Metric,
    pub quantization: Quantization,
    pub analyzer: TextAnalyzer,
    pub max_cache_bytes: usize,
    pub read_only: bool,
    pub small_segment_threshold: usize,
    pub compaction_threshold: usize,
    pub auto_compact: bool,
    pub write_batch_size: usize,
    pub cas_retries: usize,
}

impl Default for IndexConfig {
    fn default() -> Self {
        Self {
            bucket: None,
            endpoint: None,
            dimensions: None,
            metric: Metric::Cosine,
            quantization: Quantization::Sq8,
            analyzer: TextAnalyzer::English,
            max_cache_bytes: DEFAULT_NATIVE_CACHE_BYTES,
            read_only: false,
            small_segment_threshold: buckseek_core::DEFAULT_SMALL_SEGMENT_THRESHOLD,
            compaction_threshold: buckseek_core::DEFAULT_COMPACTION_THRESHOLD,
            auto_compact: true,
            write_batch_size: 0,
            cas_retries: 32,
        }
    }
}

impl IndexConfig {
    pub fn s3(uri: impl Into<String>) -> Self {
        Self {
            bucket: Some(uri.into()),
            ..Self::default()
        }
    }

    pub fn http(url: impl Into<String>) -> Self {
        Self {
            bucket: Some(url.into()),
            read_only: true,
            ..Self::default()
        }
    }

    pub fn file(path: impl Into<String>) -> Self {
        let p = path.into();
        let uri = if p.starts_with("file://") {
            p
        } else {
            format!("file://{p}")
        };
        Self {
            bucket: Some(uri),
            ..Self::default()
        }
    }

    pub fn memory() -> Self {
        Self {
            bucket: Some("memory://default".to_string()),
            ..Self::default()
        }
    }

    pub fn bucket(mut self, uri: impl Into<String>) -> Self {
        self.bucket = Some(uri.into());
        self
    }

    pub fn endpoint(mut self, ep: impl Into<String>) -> Self {
        self.endpoint = Some(ep.into());
        self
    }

    pub fn dimensions(mut self, dims: usize) -> Self {
        self.dimensions = Some(dims);
        self
    }

    pub fn metric(mut self, metric: Metric) -> Self {
        self.metric = metric;
        self
    }

    pub fn quantization(mut self, quant: Quantization) -> Self {
        self.quantization = quant;
        self
    }

    pub fn analyzer(mut self, analyzer: TextAnalyzer) -> Self {
        self.analyzer = analyzer;
        self
    }

    pub fn max_cache_bytes(mut self, bytes: usize) -> Self {
        self.max_cache_bytes = bytes;
        self
    }

    pub fn read_only(mut self, ro: bool) -> Self {
        self.read_only = ro;
        self
    }

    pub fn small_segment_threshold(mut self, n: usize) -> Self {
        self.small_segment_threshold = n;
        self
    }

    pub fn compaction_threshold(mut self, n: usize) -> Self {
        self.compaction_threshold = n;
        self
    }

    pub fn auto_compact(mut self, enabled: bool) -> Self {
        self.auto_compact = enabled;
        self
    }

    pub fn write_batch_size(mut self, n: usize) -> Self {
        self.write_batch_size = n;
        self
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct ResetFlagOnDrop(Arc<AtomicBool>);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for ResetFlagOnDrop {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub struct Index<S: RangeStore + 'static> {
    store: CoalescingCachedStore<S>,
    manager: IndexManager,
    query: QueryEngine,
    read_only: bool,
    write_batch_size: usize,
    pending_docs: Vec<Document>,
    compaction_in_progress: Arc<AtomicBool>,
    #[cfg(not(target_arch = "wasm32"))]
    bg_compaction: Option<tokio::task::JoinHandle<Result<CompactResult>>>,
}

impl<S: RangeStore + 'static> Index<S> {
    pub async fn open(store: Arc<S>, config: IndexConfig) -> Result<Self> {
        let desired_fmt = config.dimensions.map(|d| {
            FormatConfig::new(d, config.metric, config.quantization).with_analyzer(config.analyzer)
        });
        let mut manager = IndexManager::open_or_init(&*store, desired_fmt, config.read_only).await?;
        manager.small_segment_threshold = config.small_segment_threshold;
        manager.compaction_threshold = config.compaction_threshold;
        manager.auto_compact = config.auto_compact;
        manager.cas_retries = config.cas_retries;
        let read_only = config.read_only || store.is_read_only();
        Ok(Self {
            store: CoalescingCachedStore::new(store, config.max_cache_bytes),
            manager,
            query: QueryEngine::new(),
            read_only,
            write_batch_size: config.write_batch_size,
            pending_docs: Vec::new(),
            compaction_in_progress: Arc::new(AtomicBool::new(false)),
            #[cfg(not(target_arch = "wasm32"))]
            bg_compaction: None,
        })
    }

    pub fn format(&self) -> &FormatConfig {
        &self.manager.format
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manager.manifest
    }

    pub fn stats(&self) -> StorageStats {
        self.store.stats()
    }

    pub fn reset_stats(&self) {
        self.store.reset_stats();
    }

    pub fn is_compacting(&self) -> bool {
        self.compaction_in_progress.load(Ordering::Acquire)
    }

    pub fn needs_compaction(&self) -> bool {
        self.manager.auto_compact
            && self.manager.compaction_threshold > 0
            && self.manager.manifest.delta_segments.len() > self.manager.compaction_threshold
    }

    pub async fn upsert(&mut self, docs: &[Document]) -> Result<UpsertResult> {
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut res = self
            .manager
            .upsert(self.store.inner().as_ref(), docs, self.read_only)
            .await?;

        #[cfg(not(target_arch = "wasm32"))]
        if res.needs_compaction && !self.read_only {
            // Reap any previously finished task handle before deciding whether to schedule.
            if let Some(handle) = self.bg_compaction.as_ref() {
                if handle.is_finished() {
                    if let Some(done) = self.bg_compaction.take() {
                        let _ = done.await;
                    }
                }
            }
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                if self
                    .compaction_in_progress
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    let flag = self.compaction_in_progress.clone();
                    let store = self.store.inner().clone();
                    let fmt = self.manager.format.clone();
                    let small_thresh = self.manager.small_segment_threshold;
                    let cas_retries = self.manager.cas_retries;
                    let handle = rt.spawn(async move {
                        let _guard = ResetFlagOnDrop(flag);
                        buckseek_index::manager::run_background_compact(
                            store,
                            fmt,
                            small_thresh,
                            cas_retries,
                        )
                        .await
                    });
                    self.bg_compaction = Some(handle);
                    res.compaction_scheduled = true;
                }
            }
        }

        Ok(res)
    }

    /// Await any in-flight background auto-compaction task and refresh the local manifest.
    /// Returns `Ok(None)` if no background compaction was running or if it lost a CAS race.
    pub async fn wait_for_compaction(&mut self) -> Result<Option<CompactResult>> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(handle) = self.bg_compaction.take() {
                let join_res = handle
                    .await
                    .map_err(|e| BuckseekError::Storage(format!("background compaction failed: {e}")))?;
                match join_res {
                    Ok(c) => {
                        let _ = self.refresh().await?;
                        return Ok(Some(c));
                    }
                    Err(BuckseekError::CasConflict(_)) => {
                        let _ = self.refresh().await?;
                        return Ok(None);
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(None)
    }

    /// Number of documents buffered via `queue_upsert()` waiting to be flushed.
    pub fn pending_count(&self) -> usize {
        self.pending_docs.len()
    }

    /// Buffer documents for batched segment writes.
    /// When `write_batch_size > 0` and buffered docs reach the threshold, flushes automatically.
    /// When `write_batch_size == 0`, flushes immediately in a single call.
    pub async fn queue_upsert(&mut self, docs: &[Document]) -> Result<Option<UpsertResult>> {
        if self.read_only || self.store.inner().is_read_only() {
            return Err(BuckseekError::ReadOnly(
                "cannot upsert into read-only index".into(),
            ));
        }
        if docs.is_empty() {
            return Ok(None);
        }
        self.pending_docs.extend_from_slice(docs);
        if self.write_batch_size == 0 || self.pending_docs.len() >= self.write_batch_size {
            let res = self.flush().await?;
            return Ok(Some(res));
        }
        Ok(None)
    }

    /// Flush all buffered `queue_upsert()` documents as a single `.bidx` delta segment.
    pub async fn flush(&mut self) -> Result<UpsertResult> {
        if self.pending_docs.is_empty() {
            return Ok(UpsertResult {
                generation: self.manager.manifest.generation,
                segment_key: String::new(),
                docs_indexed: 0,
                total_docs: self.manager.manifest.total_docs,
                compaction_scheduled: false,
                needs_compaction: self.needs_compaction(),
            });
        }
        let batch = std::mem::take(&mut self.pending_docs);
        self.upsert(&batch).await
    }

    pub async fn delete(&mut self, ids: &[String]) -> Result<DeleteResult> {
        self.manager
            .delete(self.store.inner().as_ref(), ids, self.read_only)
            .await
    }

    pub async fn search(&mut self, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        self.query
            .search(&self.store, &self.manager.format, &self.manager.manifest, query)
            .await
    }

    pub async fn refresh(&mut self) -> Result<bool> {
        let updated = self.manager.refresh(self.store.inner().as_ref()).await?;
        if updated {
            self.query.clear_stale_segments(&self.manager.manifest);
        }
        Ok(updated)
    }

    pub async fn compact(&mut self) -> Result<CompactResult> {
        let res = self
            .manager
            .compact(self.store.inner().as_ref(), self.read_only)
            .await?;
        self.query.clear_stale_segments(&self.manager.manifest);
        Ok(res)
    }
}

pub async fn open_index<S: RangeStore + 'static>(store: Arc<S>, config: IndexConfig) -> Result<Index<S>> {
    Index::open(store, config).await
}

/// Parse `config.bucket` URI and open the appropriate backend (`memory://`, `file://`,
/// `s3://`, or read-only `http://`/`https://`).
#[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
pub async fn open_uri(mut config: IndexConfig) -> Result<Index<AnyStore>> {
    let uri = config
        .bucket
        .clone()
        .unwrap_or_else(|| "memory://default".to_string());

    if uri.is_empty() || uri.starts_with("memory://") {
        let store = Arc::new(AnyStore::Memory(MemoryStore::new()));
        return Index::open(store, config).await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    if let Some(rest) = uri.strip_prefix("file://") {
        let fs_store = LocalFsStore::new(rest, config.read_only)?;
        return Index::open(Arc::new(AnyStore::LocalFs(fs_store)), config).await;
    }

    if uri.starts_with("s3://") {
        #[cfg(all(feature = "s3", not(target_arch = "wasm32")))]
        {
            let backend = ObjectStoreBackend::from_s3_uri(
                &uri,
                config.endpoint.as_deref(),
                config.read_only,
            )?;
            return Index::open(Arc::new(AnyStore::S3(backend)), config).await;
        }
        #[cfg(not(all(feature = "s3", not(target_arch = "wasm32"))))]
        {
            return Err(BuckseekError::Storage(
                "s3:// backend requires `s3` feature on native targets".into(),
            ));
        }
    }

    if uri.starts_with("http://") || uri.starts_with("https://") {
        #[cfg(all(feature = "http", not(target_arch = "wasm32")))]
        {
            config.read_only = true;
            let backend = HttpRangeStore::new(uri);
            return Index::open(Arc::new(AnyStore::Http(backend)), config).await;
        }
        #[cfg(not(all(feature = "http", not(target_arch = "wasm32"))))]
        {
            return Err(BuckseekError::Storage(
                "http(s):// backend requires `http` feature on native targets".into(),
            ));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let fs_store = LocalFsStore::new(&uri, config.read_only)?;
        Index::open(Arc::new(AnyStore::LocalFs(fs_store)), config).await
    }

    #[cfg(target_arch = "wasm32")]
    Err(BuckseekError::InvalidFormat(format!("unsupported bucket URI: {uri}")))
}
