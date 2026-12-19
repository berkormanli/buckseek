use crate::{RangeStore, StorageStats, StoredObject};
use async_trait::async_trait;
use buckseek_core::{BuckseekError, Result};
use reqwest::header::{ETAG, IF_NONE_MATCH, RANGE};
use reqwest::{Client, StatusCode};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct HttpRangeStore {
    client: Client,
    base_url: String,
    get_count: AtomicU64,
    range_get_count: AtomicU64,
    bytes_read: AtomicU64,
}

impl HttpRangeStore {
    pub fn new(base_url: impl Into<String>) -> Self {
        let base = base_url.into().trim_end_matches('/').to_string();
        Self {
            client: Client::new(),
            base_url: base,
            get_count: AtomicU64::new(0),
            range_get_count: AtomicU64::new(0),
            bytes_read: AtomicU64::new(0),
        }
    }

    fn url(&self, key: &str) -> String {
        format!("{}/{}", self.base_url, key.trim_start_matches('/'))
    }
}

#[async_trait]
impl RangeStore for HttpRangeStore {
    async fn get(&self, key: &str) -> Result<Option<StoredObject>> {
        self.get_count.fetch_add(1, Ordering::Relaxed);
        let resp = self
            .client
            .get(self.url(key))
            .send()
            .await
            .map_err(|e| BuckseekError::Storage(format!("http get failed: {e}")))?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(BuckseekError::Storage(format!(
                "http get returned status {}",
                resp.status()
            )));
        }
        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| BuckseekError::Storage(format!("http body read failed: {e}")))?
            .to_vec();
        self.bytes_read.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(Some(StoredObject { bytes, etag }))
    }

    async fn get_if_none_match(&self, key: &str, etag: &str) -> Result<Option<StoredObject>> {
        self.get_count.fetch_add(1, Ordering::Relaxed);
        let resp = self
            .client
            .get(self.url(key))
            .header(IF_NONE_MATCH, etag)
            .send()
            .await
            .map_err(|e| BuckseekError::Storage(format!("http conditional get failed: {e}")))?;
        if resp.status() == StatusCode::NOT_MODIFIED || resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(BuckseekError::Storage(format!(
                "http get returned status {}",
                resp.status()
            )));
        }
        let new_etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| BuckseekError::Storage(format!("http body read failed: {e}")))?
            .to_vec();
        self.bytes_read.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(Some(StoredObject {
            bytes,
            etag: new_etag,
        }))
    }

    async fn get_range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.range_get_count.fetch_add(1, Ordering::Relaxed);
        let end = offset + len.saturating_sub(1);
        let resp = self
            .client
            .get(self.url(key))
            .header(RANGE, format!("bytes={offset}-{end}"))
            .send()
            .await
            .map_err(|e| BuckseekError::Storage(format!("http range get failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(BuckseekError::Storage(format!(
                "http range get returned status {}",
                resp.status()
            )));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| BuckseekError::Storage(format!("http range body failed: {e}")))?
            .to_vec();
        self.bytes_read.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(bytes)
    }

    async fn get_suffix(&self, key: &str, suffix_len: u64) -> Result<Vec<u8>> {
        self.range_get_count.fetch_add(1, Ordering::Relaxed);
        let resp = self
            .client
            .get(self.url(key))
            .header(RANGE, format!("bytes=-{suffix_len}"))
            .send()
            .await
            .map_err(|e| BuckseekError::Storage(format!("http suffix get failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(BuckseekError::Storage(format!(
                "http suffix get returned status {}",
                resp.status()
            )));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| BuckseekError::Storage(format!("http suffix body failed: {e}")))?
            .to_vec();
        self.bytes_read.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(bytes)
    }

    async fn put(&self, _key: &str, _data: Vec<u8>) -> Result<String> {
        Err(BuckseekError::ReadOnly("HTTP range store is read-only".into()))
    }

    async fn put_if_not_exists(&self, _key: &str, _data: Vec<u8>) -> Result<Option<String>> {
        Err(BuckseekError::ReadOnly("HTTP range store is read-only".into()))
    }

    async fn put_if_match(&self, _key: &str, _etag: &str, _data: Vec<u8>) -> Result<Option<String>> {
        Err(BuckseekError::ReadOnly("HTTP range store is read-only".into()))
    }

    async fn delete(&self, _key: &str) -> Result<()> {
        Err(BuckseekError::ReadOnly("HTTP range store is read-only".into()))
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn stats(&self) -> StorageStats {
        StorageStats {
            get_count: self.get_count.load(Ordering::Relaxed),
            range_get_count: self.range_get_count.load(Ordering::Relaxed),
            bytes_read: self.bytes_read.load(Ordering::Relaxed),
        }
    }

    fn reset_stats(&self) {
        self.get_count.store(0, Ordering::Relaxed);
        self.range_get_count.store(0, Ordering::Relaxed);
        self.bytes_read.store(0, Ordering::Relaxed);
    }
}
