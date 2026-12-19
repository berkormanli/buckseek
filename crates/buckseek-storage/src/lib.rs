pub mod cache;
pub mod memory;

#[cfg(not(target_arch = "wasm32"))]
pub mod fs;

#[cfg(all(feature = "s3", not(target_arch = "wasm32")))]
pub mod s3;

#[cfg(all(feature = "http", not(target_arch = "wasm32")))]
pub mod http;

use async_trait::async_trait;
use buckseek_core::Result;

#[derive(Debug, Clone)]
pub struct StoredObject {
    pub bytes: Vec<u8>,
    pub etag: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub offset: u64,
    pub len: u64,
}

impl ByteRange {
    pub fn end(&self) -> u64 {
        self.offset + self.len
    }
}

#[derive(Debug, Clone, Default)]
pub struct StorageStats {
    pub get_count: u64,
    pub range_get_count: u64,
    pub bytes_read: u64,
}

#[cfg(not(target_arch = "wasm32"))]
#[async_trait]
pub trait RangeStore: Send + Sync {
    async fn get(&self, key: &str) -> Result<Option<StoredObject>>;
    async fn get_if_none_match(&self, key: &str, etag: &str) -> Result<Option<StoredObject>>;
    async fn get_range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>>;
    async fn get_suffix(&self, key: &str, suffix_len: u64) -> Result<Vec<u8>>;
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<String>;
    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> Result<Option<String>>;
    async fn put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> Result<Option<String>>;
    async fn delete(&self, key: &str) -> Result<()>;
    fn is_read_only(&self) -> bool {
        false
    }
    fn stats(&self) -> StorageStats {
        StorageStats::default()
    }
    fn reset_stats(&self) {}
}

#[cfg(target_arch = "wasm32")]
#[async_trait(?Send)]
pub trait RangeStore {
    async fn get(&self, key: &str) -> Result<Option<StoredObject>>;
    async fn get_if_none_match(&self, key: &str, etag: &str) -> Result<Option<StoredObject>>;
    async fn get_range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>>;
    async fn get_suffix(&self, key: &str, suffix_len: u64) -> Result<Vec<u8>>;
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<String>;
    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> Result<Option<String>>;
    async fn put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> Result<Option<String>>;
    async fn delete(&self, key: &str) -> Result<()>;
    fn is_read_only(&self) -> bool {
        false
    }
    fn stats(&self) -> StorageStats {
        StorageStats::default()
    }
    fn reset_stats(&self) {}
}

pub use cache::{coalesce_ranges, CoalescedRange, CoalescingCachedStore, DEFAULT_COALESCE_GAP_BYTES};
pub use memory::MemoryStore;
#[cfg(not(target_arch = "wasm32"))]
pub use fs::LocalFsStore;
