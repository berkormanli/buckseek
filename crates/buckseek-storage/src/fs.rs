//! Local filesystem `RangeStore` with atomic temp-file renames, persisted ETags for
//! `If-Match` / `If-None-Match` CAS, and true partial byte-range reads (`Seek` + `Read`).

use crate::{RangeStore, StorageStats, StoredObject};
use async_trait::async_trait;
use buckseek_core::{BuckseekError, Result};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const ETAG_FILE: &str = ".buckseek-etags.json";

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct EtagTable {
    seq: u64,
    etags: HashMap<String, String>,
}

pub struct LocalFsStore {
    root: PathBuf,
    read_only: bool,
    lock: Arc<Mutex<()>>,
    get_count: AtomicU64,
    range_get_count: AtomicU64,
    bytes_read: AtomicU64,
}

impl LocalFsStore {
    pub fn new(root: impl Into<PathBuf>, read_only: bool) -> Result<Self> {
        let root = root.into();
        if !read_only {
            fs::create_dir_all(&root)
                .map_err(|e| BuckseekError::Storage(format!("failed to create dir {root:?}: {e}")))?;
        }
        Ok(Self {
            root,
            read_only,
            lock: Arc::new(Mutex::new(())),
            get_count: AtomicU64::new(0),
            range_get_count: AtomicU64::new(0),
            bytes_read: AtomicU64::new(0),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn key_path(&self, key: &str) -> Result<PathBuf> {
        let clean = key.trim_start_matches('/');
        if clean.contains("..") {
            return Err(BuckseekError::InvalidFormat(format!("invalid object key: {key}")));
        }
        Ok(self.root.join(clean))
    }

    fn etag_path(&self) -> PathBuf {
        self.root.join(ETAG_FILE)
    }

    fn load_etags(&self) -> EtagTable {
        fs::read(self.etag_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save_etags(&self, table: &EtagTable) -> Result<()> {
        let bytes = serde_json::to_vec(table)
            .map_err(|e| BuckseekError::Storage(format!("etag encode failed: {e}")))?;
        let tmp = self.root.join(format!("{ETAG_FILE}.tmp"));
        fs::write(&tmp, bytes)
            .map_err(|e| BuckseekError::Storage(format!("etag tmp write failed: {e}")))?;
        fs::rename(&tmp, self.etag_path())
            .map_err(|e| BuckseekError::Storage(format!("etag rename failed: {e}")))?;
        Ok(())
    }

    fn write_atomic(&self, path: &Path, data: &[u8]) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| BuckseekError::Storage(format!("mkdir {parent:?}: {e}")))?;
        }
        let tmp = path.with_extension("tmp.buckseek");
        {
            let mut f = File::create(&tmp)
                .map_err(|e| BuckseekError::Storage(format!("create tmp {tmp:?}: {e}")))?;
            f.write_all(data)
                .map_err(|e| BuckseekError::Storage(format!("write tmp {tmp:?}: {e}")))?;
            f.sync_all()
                .map_err(|e| BuckseekError::Storage(format!("fsync tmp {tmp:?}: {e}")))?;
        }
        fs::rename(&tmp, path)
            .map_err(|e| BuckseekError::Storage(format!("rename {tmp:?} -> {path:?}: {e}")))?;
        Ok(())
    }

    fn current_etag_for(table: &EtagTable, path: &Path, key: &str) -> String {
        if let Some(e) = table.etags.get(key) {
            return e.clone();
        }
        let len = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        format!("\"fs-size-{len}\"")
    }
}

#[async_trait]
impl RangeStore for LocalFsStore {
    async fn get(&self, key: &str) -> Result<Option<StoredObject>> {
        self.get_count.fetch_add(1, Ordering::Relaxed);
        let path = self.key_path(key)?;
        let _g = self.lock.lock().unwrap();
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&path)
            .map_err(|e| BuckseekError::Storage(format!("fs read {key}: {e}")))?;
        let table = self.load_etags();
        let etag = Self::current_etag_for(&table, &path, key);
        self.bytes_read.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(Some(StoredObject { bytes, etag }))
    }

    async fn get_if_none_match(&self, key: &str, etag: &str) -> Result<Option<StoredObject>> {
        self.get_count.fetch_add(1, Ordering::Relaxed);
        let path = self.key_path(key)?;
        let _g = self.lock.lock().unwrap();
        if !path.exists() {
            return Ok(None);
        }
        let table = self.load_etags();
        let cur = Self::current_etag_for(&table, &path, key);
        if cur == etag {
            return Ok(None);
        }
        let bytes = fs::read(&path)
            .map_err(|e| BuckseekError::Storage(format!("fs read {key}: {e}")))?;
        self.bytes_read.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(Some(StoredObject { bytes, etag: cur }))
    }

    async fn get_range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.range_get_count.fetch_add(1, Ordering::Relaxed);
        let path = self.key_path(key)?;
        let mut f = File::open(&path)
            .map_err(|e| BuckseekError::Storage(format!("object not found {key}: {e}")))?;
        let file_len = f
            .metadata()
            .map_err(|e| BuckseekError::Storage(format!("stat {key}: {e}")))?
            .len();
        if offset > file_len {
            return Err(BuckseekError::Storage(format!(
                "range offset {offset} past EOF {file_len} for {key}"
            )));
        }
        let to_read = len.min(file_len - offset) as usize;
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| BuckseekError::Storage(format!("seek {key}: {e}")))?;
        let mut buf = vec![0u8; to_read];
        f.read_exact(&mut buf)
            .map_err(|e| BuckseekError::Storage(format!("read_exact {key}: {e}")))?;
        self.bytes_read.fetch_add(buf.len() as u64, Ordering::Relaxed);
        Ok(buf)
    }

    async fn get_suffix(&self, key: &str, suffix_len: u64) -> Result<Vec<u8>> {
        self.range_get_count.fetch_add(1, Ordering::Relaxed);
        let path = self.key_path(key)?;
        let mut f = File::open(&path)
            .map_err(|e| BuckseekError::Storage(format!("object not found {key}: {e}")))?;
        let file_len = f
            .metadata()
            .map_err(|e| BuckseekError::Storage(format!("stat {key}: {e}")))?
            .len();
        let to_read = suffix_len.min(file_len);
        f.seek(SeekFrom::Start(file_len - to_read))
            .map_err(|e| BuckseekError::Storage(format!("seek suffix {key}: {e}")))?;
        let mut buf = vec![0u8; to_read as usize];
        f.read_exact(&mut buf)
            .map_err(|e| BuckseekError::Storage(format!("read suffix {key}: {e}")))?;
        self.bytes_read.fetch_add(buf.len() as u64, Ordering::Relaxed);
        Ok(buf)
    }

    async fn put(&self, key: &str, data: Vec<u8>) -> Result<String> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("local fs store is read-only".into()));
        }
        let path = self.key_path(key)?;
        let _g = self.lock.lock().unwrap();
        self.write_atomic(&path, &data)?;
        let mut table = self.load_etags();
        table.seq += 1;
        let etag = format!("\"fs-{:08x}\"", table.seq);
        table.etags.insert(key.to_string(), etag.clone());
        self.save_etags(&table)?;
        Ok(etag)
    }

    async fn put_if_not_exists(&self, key: &str, data: Vec<u8>) -> Result<Option<String>> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("local fs store is read-only".into()));
        }
        let path = self.key_path(key)?;
        let _g = self.lock.lock().unwrap();
        if path.exists() {
            return Ok(None);
        }
        self.write_atomic(&path, &data)?;
        let mut table = self.load_etags();
        table.seq += 1;
        let etag = format!("\"fs-{:08x}\"", table.seq);
        table.etags.insert(key.to_string(), etag.clone());
        self.save_etags(&table)?;
        Ok(Some(etag))
    }

    async fn put_if_match(&self, key: &str, etag: &str, data: Vec<u8>) -> Result<Option<String>> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("local fs store is read-only".into()));
        }
        let path = self.key_path(key)?;
        let _g = self.lock.lock().unwrap();
        if !path.exists() {
            return Ok(None);
        }
        let mut table = self.load_etags();
        let cur = Self::current_etag_for(&table, &path, key);
        if cur != etag {
            return Ok(None);
        }
        self.write_atomic(&path, &data)?;
        table.seq += 1;
        let new_etag = format!("\"fs-{:08x}\"", table.seq);
        table.etags.insert(key.to_string(), new_etag.clone());
        self.save_etags(&table)?;
        Ok(Some(new_etag))
    }

    async fn delete(&self, key: &str) -> Result<()> {
        if self.read_only {
            return Err(BuckseekError::ReadOnly("local fs store is read-only".into()));
        }
        let path = self.key_path(key)?;
        let _g = self.lock.lock().unwrap();
        if path.exists() {
            fs::remove_file(&path)
                .map_err(|e| BuckseekError::Storage(format!("fs delete {key}: {e}")))?;
        }
        let mut table = self.load_etags();
        if table.etags.remove(key).is_some() {
            let _ = self.save_etags(&table);
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_local_fs_store_cas_partial_ranges_and_guards() {
        let dir = std::env::temp_dir().join(format!(
            "buckseek-fs-unit-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        futures::executor::block_on(async {
            let store = LocalFsStore::new(&dir, false).unwrap();

            // Path traversal guard
            assert_eq!(store.put("../escape", vec![1]).await.unwrap_err().code(), "ERR_INVALID_FORMAT");

            // Conditional create & update
            let e1 = store
                .put_if_not_exists("seg/data.bin", b"abcdefghijklmnopqrstuvwxyz".to_vec())
                .await
                .unwrap()
                .unwrap();
            assert!(store.put_if_not_exists("seg/data.bin", b"nope".to_vec()).await.unwrap().is_none());
            assert!(store.get_if_none_match("seg/data.bin", &e1).await.unwrap().is_none());
            assert!(store.put_if_match("seg/data.bin", "\"wrong\"", b"nope".to_vec()).await.unwrap().is_none());

            // True partial range read: bytes_read MUST equal requested slice length, not full file
            store.reset_stats();
            assert_eq!(store.get_range("seg/data.bin", 2, 5).await.unwrap(), b"cdefg");
            assert_eq!(store.stats().bytes_read, 5);
            assert_eq!(store.get_suffix("seg/data.bin", 3).await.unwrap(), b"xyz");
            assert_eq!(store.stats().bytes_read, 8);
            assert_eq!(store.stats().range_get_count, 2);

            let e2 = store
                .put_if_match("seg/data.bin", &e1, b"updated!".to_vec())
                .await
                .unwrap()
                .unwrap();
            assert_ne!(e1, e2);

            // Read-only enforcement
            let ro = LocalFsStore::new(&dir, true).unwrap();
            assert_eq!(ro.put("x", vec![1]).await.unwrap_err().code(), "ERR_READ_ONLY");
            assert_eq!(ro.delete("seg/data.bin").await.unwrap_err().code(), "ERR_READ_ONLY");

            store.delete("seg/data.bin").await.unwrap();
            assert!(store.get("seg/data.bin").await.unwrap().is_none());
        });
        let _ = fs::remove_dir_all(&dir);
    }
}
