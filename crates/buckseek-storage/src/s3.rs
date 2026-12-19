use crate::{RangeStore, StorageStats, StoredObject};
use async_trait::async_trait;
use buckseek_core::{BuckseekError, Result};
use bytes::Bytes;
use object_store::aws::{AmazonS3Builder, S3ConditionalPut};
use object_store::path::Path as ObjPath;
use object_store::{GetOptions, ObjectStore, PutMode, PutOptions, PutPayload, UpdateVersion};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub struct ObjectStoreBackend {
    store: Arc<dyn ObjectStore>,
    prefix: String,
    read_only: bool,
    get_count: AtomicU64,
    range_get_count: AtomicU64,
    bytes_read: AtomicU64,
}

impl ObjectStoreBackend {
    pub fn from_s3_uri(uri: &str, endpoint: Option<&str>, read_only: bool) -> Result<Self> {
        let stripped = uri
            .strip_prefix("s3://")
            .ok_or_else(|| BuckseekError::InvalidFormat(format!("expected s3:// URI, got {uri}")))?;
        let (bucket, prefix) = match stripped.split_once('/') {
            Some((b, p)) => (b, p.trim_matches('/').to_string()),
            None => (stripped, String::new()),
        };

        let mut builder = AmazonS3Builder::from_env()
            .with_bucket_name(bucket)
            .with_conditional_put(S3ConditionalPut::ETagMatch);
        if let Some(ep) = endpoint {
            builder = builder.with_endpoint(ep).with_allow_http(ep.starts_with("http://"));
        }
        let store = builder
            .build()
            .map_err(|e| BuckseekError::Storage(format!("failed to build S3 store: {e}")))?;

        Ok(Self {
            store: Arc::new(store),
            prefix,
            read_only,
            get_count: AtomicU64::new(0),
            range_get_count: AtomicU64::new(0),
            bytes_read: AtomicU64::new(0),
        })
    }

    fn full_path(&self, key: &str) -> ObjPath {
        if self.prefix.is_empty() {
            ObjPath::from(key)
        } else {
            ObjPath::from(format!("{}/{}", self.prefix, key.trim_start_matches('/')))
        }
    }
}

#[async_trait]
impl RangeStore for ObjectStoreBackend {
    async fn get(&self, key: &str) -> Result<Option<StoredObject>> {
        self.get_count.fetch_add(1, Ordering::Relaxed);
        let path = self.full_path(key);
        match self.store.get(&path).await {
            Ok(res) => {
                let etag = res.meta.e_tag.clone().unwrap_or_default();
                let data = res
                    .bytes()
                    .await
                    .map_err(|e| BuckseekError::Storage(format!("s3 read failed: {e}")))?;
                self.bytes_read.fetch_add(data.len() as u64, Ordering::Relaxed);
                Ok(Some(StoredObject {
                    bytes: data.to_vec(),
                    etag,
                }))
            }
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(BuckseekError::Storage(format!("s3 get failed: {e}"))),
        }
    }

    async fn get_if_none_match(&self, key: &str, etag: &str) -> Result<Option<StoredObject>> {
        self.get_count.fetch_add(1, Ordering::Relaxed);
        let path = self.full_path(key);
        let opts = GetOptions {
            if_none_match: Some(etag.to_string()),
            ..Default::default()
        };
        match self.store.get_opts(&path, opts).await {
            Ok(res) => {
                let new_etag = res.meta.e_tag.clone().unwrap_or_default();
                let data = res
                    .bytes()
                    .await
                    .map_err(|e| BuckseekError::Storage(format!("s3 read failed: {e}")))?;
                self.bytes_read.fetch_add(data.len() as u64, Ordering::Relaxed);
                Ok(Some(StoredObject {
                    bytes: data.to_vec(),
                    etag: new_etag,
                }))
            }
            Err(object_store::Error::NotModified { .. })
            | Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(BuckseekError::Storage(format!("s3 conditional get failed: {e}"))),
        }
    }

    async fn get_range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.range_get_count.fetch_add(1, Ordering::Relaxed);
        let path = self.full_path(key);
        let range: Range<usize> = offset as usize..(offset + len) as usize;
        let data = self
            .store
            .get_range(&path, range)
            .await
            .map_err(|e| BuckseekError::Storage(format!("s3 get_range failed: {e}")))?;
        self.bytes_read.fetch_add(data.len() as u64, Ordering::Relaxed);
        Ok(data.to_vec())
    }

    async fn get_suffix(&self, key: &str, suffix_len: u64) -> Result<Vec<u8>> {
        self.range_get_count.fetch_add(1, Ordering::Relaxed);
        let path = self.full_path(key);
        let opts = GetOptions {
            range: Some(object_store::GetRange::Suffix(suffix_len as usize)),
            ..Default::default()
        };
        let res = self
            .store
            .get_opts(&path, opts)
            .await
            .map_err(|e| BuckseekError::Storage(format!("s3 get_suffix failed: {e}")))?;
        let data = res
            .bytes()
            .await
            .map_err(|e| BuckseekError::Storage(format!("s3 suffix read failed: {e}")))?;
        self.bytes_read.fetch_add(data.len() as u64, Ordering::Relaxed);
        Ok(data.to_vec())
    }

    async fn put(&self, key: &str, data: Vec<u8>) -> Result<String> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("s3 store is read-only".into()));
        }
        let path = self.full_path(key);
        let res = self
            .store
            .put(&path, PutPayload::from_bytes(Bytes::from(data)))
            .await
            .map_err(|e| BuckseekError::Storage(format!("s3 put failed: {e}")))?;
        Ok(res.e_tag.unwrap_or_default())
    }

    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> Result<Option<String>> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("s3 store is read-only".into()));
        }
        let path = self.full_path(key);
        let opts = PutOptions {
            mode: PutMode::Create,
            ..Default::default()
        };
        match self
            .store
            .put_opts(&path, PutPayload::from_bytes(Bytes::from(data)), opts)
            .await
        {
            Ok(res) => Ok(Some(res.e_tag.unwrap_or_default())),
            Err(object_store::Error::AlreadyExists { .. }) => Ok(None),
            Err(e) => Err(BuckseekError::Storage(format!("s3 put_if_not_exists failed: {e}"))),
        }
    }

    async fn put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> Result<Option<String>> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("s3 store is read-only".into()));
        }
        let path = self.full_path(key);
        let opts = PutOptions {
            mode: PutMode::Update(UpdateVersion {
                e_tag: Some(etag.to_string()),
                version: None,
            }),
            ..Default::default()
        };
        match self
            .store
            .put_opts(&path, PutPayload::from_bytes(Bytes::from(data)), opts)
            .await
        {
            Ok(res) => Ok(Some(res.e_tag.unwrap_or_default())),
            Err(object_store::Error::Precondition { .. }) => Ok(None),
            Err(e) => Err(BuckseekError::Storage(format!("s3 put_if_match failed: {e}"))),
        }
    }

    async fn delete(&self, key: &str) -> Result<()> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("s3 store is read-only".into()));
        }
        let path = self.full_path(key);
        self.store
            .delete(&path)
            .await
            .map_err(|e| BuckseekError::Storage(format!("s3 delete failed: {e}")))
    }

    fn is_read_only(&self) -> bool {
        self.read_only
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
