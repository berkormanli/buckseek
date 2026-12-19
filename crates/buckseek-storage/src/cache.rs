//! Bounded byte-size LRU block cache and HTTP `Range` coalescer.
//! Merges adjacent or overlapping byte ranges within `coalesce_gap_bytes` (default 16 KiB)
//! into a single Range GET request.

use crate::{ByteRange, RangeStore, StorageStats};
use buckseek_core::Result;
use futures::future::try_join_all;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

pub const DEFAULT_COALESCE_GAP_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalescedRange {
    pub offset: u64,
    pub len: u64,
    /// Indices into the original request list that fall within this coalesced range.
    pub member_indices: Vec<usize>,
}

/// Coalesce byte ranges for a single object key when the gap between adjacent ranges
/// is `<= max_gap_bytes`.
pub fn coalesce_ranges(ranges: &[ByteRange], max_gap_bytes: u64) -> Vec<CoalescedRange> {
    if ranges.is_empty() {
        return Vec::new();
    }
    let mut indexed: Vec<(usize, ByteRange)> = ranges.iter().copied().enumerate().collect();
    indexed.sort_by_key(|(_, r)| (r.offset, r.len));

    let mut groups: Vec<CoalescedRange> = Vec::new();
    for (orig_idx, r) in indexed {
        if let Some(last) = groups.last_mut() {
            let last_end = last.offset + last.len;
            if r.offset <= last_end.saturating_add(max_gap_bytes) {
                let new_end = last_end.max(r.end());
                last.len = new_end - last.offset;
                last.member_indices.push(orig_idx);
                continue;
            }
        }
        groups.push(CoalescedRange {
            offset: r.offset,
            len: r.len,
            member_indices: vec![orig_idx],
        });
    }
    groups
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct CacheKey {
    key: String,
    offset: u64,
    len: u64,
}

struct LruInner {
    map: HashMap<CacheKey, Vec<u8>>,
    order: VecDeque<CacheKey>,
    used_bytes: usize,
    max_bytes: usize,
}

impl LruInner {
    fn new(max_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            used_bytes: 0,
            max_bytes,
        }
    }

    fn get(&mut self, ck: &CacheKey) -> Option<Vec<u8>> {
        let data = self.map.get(ck)?.clone();
        if let Some(pos) = self.order.iter().position(|x| x == ck) {
            self.order.remove(pos);
        }
        self.order.push_back(ck.clone());
        Some(data)
    }

    fn insert(&mut self, ck: CacheKey, val: Vec<u8>) {
        if self.max_bytes == 0 || val.len() > self.max_bytes {
            return;
        }
        if let Some(old) = self.map.remove(&ck) {
            self.used_bytes = self.used_bytes.saturating_sub(old.len());
            if let Some(pos) = self.order.iter().position(|x| x == &ck) {
                self.order.remove(pos);
            }
        }
        while self.used_bytes + val.len() > self.max_bytes {
            let Some(evict) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.map.remove(&evict) {
                self.used_bytes = self.used_bytes.saturating_sub(old.len());
            }
        }
        self.used_bytes += val.len();
        self.order.push_back(ck.clone());
        self.map.insert(ck, val);
    }

    fn clear_key(&mut self, key: &str) {
        let to_remove: Vec<CacheKey> = self
            .map
            .keys()
            .filter(|ck| ck.key == key)
            .cloned()
            .collect();
        for ck in to_remove {
            if let Some(old) = self.map.remove(&ck) {
                self.used_bytes = self.used_bytes.saturating_sub(old.len());
            }
            self.order.retain(|x| x != &ck);
        }
    }
}

pub struct CoalescingCachedStore<S> {
    inner: Arc<S>,
    cache: Arc<Mutex<LruInner>>,
    coalesce_gap_bytes: u64,
}

impl<S> Clone for CoalescingCachedStore<S> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            cache: self.cache.clone(),
            coalesce_gap_bytes: self.coalesce_gap_bytes,
        }
    }
}

impl<S: RangeStore> CoalescingCachedStore<S> {
    pub fn new(inner: Arc<S>, max_cache_bytes: usize) -> Self {
        Self {
            inner,
            cache: Arc::new(Mutex::new(LruInner::new(max_cache_bytes))),
            coalesce_gap_bytes: DEFAULT_COALESCE_GAP_BYTES,
        }
    }

    pub fn with_coalesce_gap(mut self, gap_bytes: u64) -> Self {
        self.coalesce_gap_bytes = gap_bytes;
        self
    }

    pub fn inner(&self) -> &Arc<S> {
        &self.inner
    }

    pub fn stats(&self) -> StorageStats {
        self.inner.stats()
    }

    pub fn reset_stats(&self) {
        self.inner.reset_stats();
    }

    pub fn evict_key(&self, key: &str) {
        self.cache.lock().unwrap().clear_key(key);
    }

    /// Fetch multiple `(key, ByteRange)` entries using the LRU cache and parallel coalesced
    /// Range GETs. Returned `Vec<Vec<u8>>` preserves input order.
    pub async fn fetch_ranges(&self, requests: &[(String, ByteRange)]) -> Result<Vec<Vec<u8>>> {
        let mut results: Vec<Option<Vec<u8>>> = vec![None; requests.len()];
        let mut misses_by_key: HashMap<String, Vec<(usize, ByteRange)>> = HashMap::new();

        {
            let mut cache = self.cache.lock().unwrap();
            for (idx, (key, range)) in requests.iter().enumerate() {
                let ck = CacheKey {
                    key: key.clone(),
                    offset: range.offset,
                    len: range.len,
                };
                if let Some(hit) = cache.get(&ck) {
                    results[idx] = Some(hit);
                } else {
                    misses_by_key
                        .entry(key.clone())
                        .or_default()
                        .push((idx, *range));
                }
            }
        }

        // Plan coalesced requests per key.
        let mut planned: Vec<(String, CoalescedRange, Vec<(usize, ByteRange)>)> = Vec::new();
        for (key, list) in misses_by_key {
            let raw_ranges: Vec<ByteRange> = list.iter().map(|(_, r)| *r).collect();
            let groups = coalesce_ranges(&raw_ranges, self.coalesce_gap_bytes);
            for grp in groups {
                let members: Vec<(usize, ByteRange)> =
                    grp.member_indices.iter().map(|&i| list[i]).collect();
                planned.push((key.clone(), grp, members));
            }
        }

        // Execute all coalesced Range GETs concurrently in a single parallel batch.
        let futs = planned.iter().map(|(key, grp, _)| {
            let store = self.inner.clone();
            let k = key.clone();
            let offset = grp.offset;
            let len = grp.len;
            async move { store.get_range(&k, offset, len).await }
        });

        let fetched_buffers = try_join_all(futs).await?;

        let mut cache = self.cache.lock().unwrap();
        for ((key, grp, members), buf) in planned.into_iter().zip(fetched_buffers.into_iter()) {
            for (orig_idx, range) in members {
                let rel_start = (range.offset - grp.offset) as usize;
                let rel_end = (rel_start + range.len as usize).min(buf.len());
                let slice = buf[rel_start..rel_end].to_vec();
                let ck = CacheKey {
                    key: key.clone(),
                    offset: range.offset,
                    len: range.len,
                };
                cache.insert(ck, slice.clone());
                results[orig_idx] = Some(slice);
            }
        }

        Ok(results.into_iter().map(|o| o.unwrap_or_default()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryStore;

    #[test]
    fn test_coalesce_within_16kib_gap() {
        let ranges = vec![
            ByteRange { offset: 100, len: 200 },
            ByteRange { offset: 1000, len: 300 },       // gap 700 <= 16 KiB -> merge
            ByteRange { offset: 50_000, len: 100 },     // gap > 16 KiB -> separate
            ByteRange { offset: 50_050, len: 200 },     // overlapping -> merge
        ];
        let groups = coalesce_ranges(&ranges, DEFAULT_COALESCE_GAP_BYTES);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].offset, 100);
        assert_eq!(groups[0].len, 1200);
        assert_eq!(groups[1].offset, 50_000);
        assert_eq!(groups[1].len, 250);
    }

    #[test]
    fn test_cached_store_batches_and_caches() {
        futures::executor::block_on(async {
            let mem = Arc::new(MemoryStore::new());
            let payload: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
            mem.put("seg.bidx", payload.clone()).await.unwrap();
            let store = CoalescingCachedStore::new(mem.clone(), 1024 * 1024);

            let reqs = vec![
                ("seg.bidx".to_string(), ByteRange { offset: 100, len: 50 }),
                ("seg.bidx".to_string(), ByteRange { offset: 2000, len: 100 }),
                ("seg.bidx".to_string(), ByteRange { offset: 60_000, len: 80 }),
            ];
            let res = store.fetch_ranges(&reqs).await.unwrap();
            assert_eq!(res[0], payload[100..150]);
            assert_eq!(res[1], payload[2000..2100]);
            assert_eq!(res[2], payload[60_000..60_080]);
            // First two merged into 1 Range GET, third is separate => 2 total Range GETs.
            assert_eq!(mem.range_get_count(), 2);

            // Second call hits LRU cache => 0 additional Range GETs.
            let _res2 = store.fetch_ranges(&reqs).await.unwrap();
            assert_eq!(mem.range_get_count(), 2);

            // Empty batch performs zero requests
            let empty = store.fetch_ranges(&[]).await.unwrap();
            assert!(empty.is_empty());
            assert_eq!(mem.range_get_count(), 2);

            // Explicit eviction forces re-fetch
            store.evict_key("seg.bidx");
            let _res3 = store.fetch_ranges(&reqs).await.unwrap();
            assert_eq!(mem.range_get_count(), 4);
        });
    }

    #[test]
    fn test_lru_byte_budget_eviction() {
        futures::executor::block_on(async {
            let mem = Arc::new(MemoryStore::new());
            mem.put("obj", vec![7u8; 300]).await.unwrap();
            // Cache can hold at most 120 bytes -> 2x 100-byte ranges evict the first
            let store = CoalescingCachedStore::new(mem.clone(), 120);

            let r1 = vec![("obj".to_string(), ByteRange { offset: 0, len: 100 })];
            let r2 = vec![("obj".to_string(), ByteRange { offset: 150, len: 100 })];

            let _ = store.fetch_ranges(&r1).await.unwrap();
            assert_eq!(mem.range_get_count(), 1);
            let _ = store.fetch_ranges(&r2).await.unwrap();
            assert_eq!(mem.range_get_count(), 2);
            // r2 is still warm
            let _ = store.fetch_ranges(&r2).await.unwrap();
            assert_eq!(mem.range_get_count(), 2);
            // r1 was evicted so fetching it issues a new Range GET
            let _ = store.fetch_ranges(&r1).await.unwrap();
            assert_eq!(mem.range_get_count(), 3);
        });
    }
}
