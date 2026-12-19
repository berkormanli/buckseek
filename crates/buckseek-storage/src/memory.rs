use crate::{RangeStore, StorageStats, StoredObject};
use async_trait::async_trait;
use buckseek_core::{BuckseekError, Result};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

struct Inner {
    objects: HashMap<String, StoredObject>,
    etag_seq: u64,
}

#[derive(Clone, Default)]
pub struct MemoryStore {
    inner: Arc<Mutex<Inner>>,
    get_count: Arc<AtomicU64>,
    range_get_count: Arc<AtomicU64>,
    bytes_read: Arc<AtomicU64>,
    read_only: bool,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            objects: HashMap::new(),
            etag_seq: 1,
        }
    }
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn new_read_only(self) -> Self {
        Self {
            read_only: true,
            ..self
        }
    }

    pub fn get_count(&self) -> u64 {
        self.get_count.load(Ordering::Relaxed)
    }

    pub fn range_get_count(&self) -> u64 {
        self.range_get_count.load(Ordering::Relaxed)
    }

    pub fn bytes_read(&self) -> u64 {
        self.bytes_read.load(Ordering::Relaxed)
    }

    pub fn keys(&self) -> Vec<String> {
        self.inner.lock().unwrap().objects.keys().cloned().collect()
    }

    pub fn total_bytes(&self) -> usize {
        self.inner
            .lock()
            .unwrap()
            .objects
            .values()
            .map(|o| o.bytes.len())
            .sum()
    }

    pub fn mutate_raw<F: FnOnce(&mut Vec<u8>)>(&self, key: &str, f: F) {
        let mut g = self.inner.lock().unwrap();
        if let Some(obj) = g.objects.get_mut(key) {
            f(&mut obj.bytes);
        }
    }

    fn next_etag(inner: &mut Inner) -> String {
        let seq = inner.etag_seq;
        inner.etag_seq += 1;
        format!("\"etag-{seq:08x}\"")
    }

    fn impl_get(&self, key: &str) -> Result<Option<StoredObject>> {
        self.get_count.fetch_add(1, Ordering::Relaxed);
        let g = self.inner.lock().unwrap();
        let obj = g.objects.get(key).cloned();
        if let Some(ref o) = obj {
            self.bytes_read.fetch_add(o.bytes.len() as u64, Ordering::Relaxed);
        }
        Ok(obj)
    }

    fn impl_get_if_none_match(&self, key: &str, etag: &str) -> Result<Option<StoredObject>> {
        self.get_count.fetch_add(1, Ordering::Relaxed);
        let g = self.inner.lock().unwrap();
        match g.objects.get(key) {
            Some(obj) if obj.etag == etag => Ok(None),
            Some(obj) => {
                self.bytes_read.fetch_add(obj.bytes.len() as u64, Ordering::Relaxed);
                Ok(Some(obj.clone()))
            }
            None => Ok(None),
        }
    }

    fn impl_get_range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.range_get_count.fetch_add(1, Ordering::Relaxed);
        let g = self.inner.lock().unwrap();
        let obj = g
            .objects
            .get(key)
            .ok_or_else(|| BuckseekError::Storage(format!("object not found: {key}")))?;
        let start = offset as usize;
        if start > obj.bytes.len() {
            return Err(BuckseekError::Storage(format!(
                "range offset {start} past EOF {} for {key}",
                obj.bytes.len()
            )));
        }
        let end = start.saturating_add(len as usize).min(obj.bytes.len());
        let slice = obj.bytes[start..end].to_vec();
        self.bytes_read.fetch_add(slice.len() as u64, Ordering::Relaxed);
        Ok(slice)
    }

    fn impl_get_suffix(&self, key: &str, suffix_len: u64) -> Result<Vec<u8>> {
        self.range_get_count.fetch_add(1, Ordering::Relaxed);
        let g = self.inner.lock().unwrap();
        let obj = g
            .objects
            .get(key)
            .ok_or_else(|| BuckseekError::Storage(format!("object not found: {key}")))?;
        let n = (suffix_len as usize).min(obj.bytes.len());
        let slice = obj.bytes[obj.bytes.len() - n..].to_vec();
        self.bytes_read.fetch_add(slice.len() as u64, Ordering::Relaxed);
        Ok(slice)
    }

    fn impl_put(&self, key: &str, data: Vec<u8>) -> Result<String> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("memory store is read-only".into()));
        }
        let mut g = self.inner.lock().unwrap();
        let etag = Self::next_etag(&mut g);
        g.objects.insert(key.to_string(), StoredObject { bytes: data, etag: etag.clone() });
        Ok(etag)
    }

    fn impl_put_if_not_exists(&self, key: &str, data: Vec<u8>) -> Result<Option<String>> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("memory store is read-only".into()));
        }
        let mut g = self.inner.lock().unwrap();
        if g.objects.contains_key(key) {
            return Ok(None);
        }
        let etag = Self::next_etag(&mut g);
        g.objects.insert(key.to_string(), StoredObject { bytes: data, etag: etag.clone() });
        Ok(Some(etag))
    }

    fn impl_put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> Result<Option<String>> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("memory store is read-only".into()));
        }
        let mut g = self.inner.lock().unwrap();
        match g.objects.get(key) {
            Some(existing) if existing.etag == etag => {
                let new_etag = Self::next_etag(&mut g);
                g.objects.insert(key.to_string(), StoredObject { bytes: data, etag: new_etag.clone() });
                Ok(Some(new_etag))
            }
            _ => Ok(None),
        }
    }

    fn impl_delete(&self, key: &str) -> Result<()> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("memory store is read-only".into()));
        }
        let mut g = self.inner.lock().unwrap();
        g.objects.remove(key);
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[async_trait]
impl RangeStore for MemoryStore {
    async fn get(&self, key: &str) -> Result<Option<StoredObject>> {
        self.impl_get(key)
    }
    async fn get_if_none_match(&self, key: &str, etag: &str) -> Result<Option<StoredObject>> {
        self.impl_get_if_none_match(key, etag)
    }
    async fn get_range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.impl_get_range(key, offset, len)
    }
    async fn get_suffix(&self, key: &str, suffix_len: u64) -> Result<Vec<u8>> {
        self.impl_get_suffix(key, suffix_len)
    }
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<String> {
        self.impl_put(key, data)
    }
    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> Result<Option<String>> {
        self.impl_put_if_not_exists(key, data)
    }
    async fn put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> Result<Option<String>> {
        self.impl_put_if_match(key, etag, data)
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.impl_delete(key)
    }
    fn is_read_only(&self) -> bool {
        self.read_only
    }
    fn stats(&self) -> StorageStats {
        StorageStats {
            get_count: self.get_count(),
            range_get_count: self.range_get_count(),
            bytes_read: self.bytes_read(),
        }
    }
    fn reset_stats(&self) {
        self.get_count.store(0, Ordering::Relaxed);
        self.range_get_count.store(0, Ordering::Relaxed);
        self.bytes_read.store(0, Ordering::Relaxed);
    }
}

#[cfg(target_arch = "wasm32")]
#[async_trait(?Send)]
impl RangeStore for MemoryStore {
    async fn get(&self, key: &str) -> Result<Option<StoredObject>> {
        self.impl_get(key)
    }
    async fn get_if_none_match(&self, key: &str, etag: &str) -> Result<Option<StoredObject>> {
        self.impl_get_if_none_match(key, etag)
    }
    async fn get_range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.impl_get_range(key, offset, len)
    }
    async fn get_suffix(&self, key: &str, suffix_len: u64) -> Result<Vec<u8>> {
        self.impl_get_suffix(key, suffix_len)
    }
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<String> {
        self.impl_put(key, data)
    }
    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> Result<Option<String>> {
        self.impl_put_if_not_exists(key, data)
    }
    async fn put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> Result<Option<String>> {
        self.impl_put_if_match(key, etag, data)
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.impl_delete(key)
    }
    fn is_read_only(&self) -> bool {
        self.read_only
    }
    fn stats(&self) -> StorageStats {
        StorageStats {
            get_count: self.get_count(),
            range_get_count: self.range_get_count(),
            bytes_read: self.bytes_read(),
        }
    }
    fn reset_stats(&self) {
        self.get_count.store(0, Ordering::Relaxed);
        self.range_get_count.store(0, Ordering::Relaxed);
        self.bytes_read.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_memory_store_cas_ranges_and_readonly() {
        futures::executor::block_on(async {
            let s = MemoryStore::new();

            // put_if_not_exists
            let e1 = s.put_if_not_exists("a", b"hello world".to_vec()).await.unwrap().unwrap();
            assert!(s.put_if_not_exists("a", b"other".to_vec()).await.unwrap().is_none());

            // get_if_none_match
            assert!(s.get_if_none_match("a", &e1).await.unwrap().is_none());
            assert_eq!(s.get_if_none_match("a", "stale").await.unwrap().unwrap().bytes, b"hello world");

            // put_if_match success & conflict
            assert!(s.put_if_match("a", "wrong", b"x".to_vec()).await.unwrap().is_none());
            let e2 = s.put_if_match("a", &e1, b"0123456789ABCDEF".to_vec()).await.unwrap().unwrap();
            assert_ne!(e1, e2);

            // get_range, get_suffix & bounds error
            s.reset_stats();
            assert_eq!(s.get_range("a", 4, 4).await.unwrap(), b"4567");
            assert_eq!(s.get_suffix("a", 4).await.unwrap(), b"CDEF");
            assert_eq!(s.range_get_count(), 2);
            assert_eq!(s.bytes_read(), 8);
            assert_eq!(s.get_range("a", 999, 4).await.unwrap_err().code(), "ERR_STORAGE");
            assert_eq!(s.get_range("missing", 0, 1).await.unwrap_err().code(), "ERR_STORAGE");

            // Read-only enforcement
            let ro = s.clone().new_read_only();
            assert!(ro.is_read_only());
            assert_eq!(ro.put("b", vec![1]).await.unwrap_err().code(), "ERR_READ_ONLY");
            assert_eq!(ro.put_if_not_exists("b", vec![1]).await.unwrap_err().code(), "ERR_READ_ONLY");
            assert_eq!(ro.put_if_match("a", &e2, vec![1]).await.unwrap_err().code(), "ERR_READ_ONLY");
            assert_eq!(ro.delete("a").await.unwrap_err().code(), "ERR_READ_ONLY");

            s.delete("a").await.unwrap();
            assert!(s.get("a").await.unwrap().is_none());
        });
    }
}
