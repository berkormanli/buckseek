//! Index lifecycle manager: initialization (`format.json`), immutable delta `upsert()`,
//! RoaringBitmap tombstone `delete()`, optimistic `If-Match` CAS commits, and `compact()`.

use crate::builder::{build_segment, SegmentBuildOptions};
use buckseek_core::bidx::{decode_cluster_block, decode_doc_store_block, read_bidx_directory};
use buckseek_core::cbook::Codebook;
use buckseek_core::error::{BuckseekError, Result};
use buckseek_core::quantize::{decode_pq8, decode_vector, SplitMix64};
use buckseek_core::tombstone::TombstoneSet;
use buckseek_core::{
    CompactResult, DeleteResult, Document, FormatConfig, Manifest, SegmentMeta, UpsertResult,
    DEFAULT_COMPACTION_THRESHOLD, DEFAULT_SMALL_SEGMENT_THRESHOLD, MIN_SUPPORTED_SPEC_VERSION,
    SPEC_VERSION,
};
use buckseek_storage::RangeStore;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub const FORMAT_KEY: &str = "format.json";
pub const HEAD_KEY: &str = "manifests/head.json";
pub const DEFAULT_CAS_RETRIES: usize = 32;

pub struct IndexManager {
    pub format: FormatConfig,
    pub manifest: Manifest,
    pub manifest_etag: String,
    pub cas_retries: usize,
    pub compaction_threshold: usize,
    pub auto_compact: bool,
    pub small_segment_threshold: usize,
}

impl IndexManager {
    pub async fn open_or_init<S: RangeStore>(
        store: &S,
        desired_format: Option<FormatConfig>,
        read_only: bool,
    ) -> Result<Self> {
        let format = match store.get(FORMAT_KEY).await? {
            Some(obj) => {
                let fmt = serde_json::from_slice::<FormatConfig>(&obj.bytes).map_err(|e| {
                    BuckseekError::InvalidFormat(format!("invalid format.json: {e}"))
                })?;
                if !(MIN_SUPPORTED_SPEC_VERSION..=SPEC_VERSION).contains(&fmt.spec_version) {
                    return Err(BuckseekError::InvalidFormat(format!(
                        "unsupported format.json spec_version {}",
                        fmt.spec_version
                    )));
                }
                fmt
            }
            None => {
                if read_only || store.is_read_only() {
                    return Err(BuckseekError::ReadOnly(
                        "index does not exist and store is read-only".into(),
                    ));
                }
                let fmt = desired_format.ok_or_else(|| {
                    BuckseekError::InvalidFormat("dimensions required to initialize new index".into())
                })?;
                let bytes = serde_json::to_vec_pretty(&fmt)
                    .map_err(|e| BuckseekError::InvalidFormat(format!("encode format.json: {e}")))?;
                // Atomic create with If-None-Match: *
                match store.put_if_not_exists(FORMAT_KEY, bytes).await? {
                    Some(_) => fmt,
                    None => {
                        let existing = store
                            .get(FORMAT_KEY)
                            .await?
                            .ok_or_else(|| BuckseekError::Storage("format.json disappeared".into()))?;
                        serde_json::from_slice::<FormatConfig>(&existing.bytes).map_err(|e| {
                            BuckseekError::InvalidFormat(format!("invalid format.json: {e}"))
                        })?
                    }
                }
            }
        };

        let (manifest, manifest_etag) = match store.get(HEAD_KEY).await? {
            Some(obj) => {
                let m: Manifest = serde_json::from_slice(&obj.bytes)
                    .map_err(|e| BuckseekError::InvalidFormat(format!("invalid head.json: {e}")))?;
                (m, obj.etag)
            }
            None => {
                if read_only || store.is_read_only() {
                    return Ok(Self {
                        format,
                        manifest: Manifest::empty(0),
                        manifest_etag: String::new(),
                        cas_retries: DEFAULT_CAS_RETRIES,
                        compaction_threshold: DEFAULT_COMPACTION_THRESHOLD,
                        auto_compact: true,
                        small_segment_threshold: DEFAULT_SMALL_SEGMENT_THRESHOLD,
                    });
                }
                let empty = Manifest::empty(now_millis());
                let bytes = serde_json::to_vec_pretty(&empty)
                    .map_err(|e| BuckseekError::InvalidFormat(format!("encode head.json: {e}")))?;
                match store.put_if_not_exists(HEAD_KEY, bytes).await? {
                    Some(etag) => (empty, etag),
                    None => {
                        let existing = store
                            .get(HEAD_KEY)
                            .await?
                            .ok_or_else(|| BuckseekError::Storage("head.json disappeared".into()))?;
                        let m: Manifest = serde_json::from_slice(&existing.bytes).map_err(|e| {
                            BuckseekError::InvalidFormat(format!("invalid head.json: {e}"))
                        })?;
                        (m, existing.etag)
                    }
                }
            }
        };

        Ok(Self {
            format,
            manifest,
            manifest_etag,
            cas_retries: DEFAULT_CAS_RETRIES,
            compaction_threshold: DEFAULT_COMPACTION_THRESHOLD,
            auto_compact: true,
            small_segment_threshold: DEFAULT_SMALL_SEGMENT_THRESHOLD,
        })
    }

    pub async fn refresh<S: RangeStore>(&mut self, store: &S) -> Result<bool> {
        if self.manifest_etag.is_empty() {
            if let Some(obj) = store.get(HEAD_KEY).await? {
                self.manifest = serde_json::from_slice(&obj.bytes)
                    .map_err(|e| BuckseekError::InvalidFormat(format!("invalid head.json: {e}")))?;
                self.manifest_etag = obj.etag;
                return Ok(true);
            }
            return Ok(false);
        }
        match store.get_if_none_match(HEAD_KEY, &self.manifest_etag).await? {
            Some(obj) => {
                self.manifest = serde_json::from_slice(&obj.bytes)
                    .map_err(|e| BuckseekError::InvalidFormat(format!("invalid head.json: {e}")))?;
                self.manifest_etag = obj.etag;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    pub async fn upsert<S: RangeStore>(
        &mut self,
        store: &S,
        docs: &[Document],
        read_only: bool,
    ) -> Result<UpsertResult> {
        if read_only || store.is_read_only() {
            return Err(BuckseekError::ReadOnly("cannot upsert into read-only index".into()));
        }
        if docs.is_empty() {
            let needs_compaction = self.auto_compact
                && self.compaction_threshold > 0
                && self.manifest.delta_segments.len() > self.compaction_threshold;
            return Ok(UpsertResult {
                generation: self.manifest.generation,
                segment_key: String::new(),
                docs_indexed: 0,
                total_docs: self.manifest.total_docs,
                compaction_scheduled: false,
                needs_compaction,
            });
        }
        for d in docs {
            if let Some(ref v) = d.vector {
                if v.len() != self.format.dimensions {
                    return Err(BuckseekError::DimensionMismatch {
                        expected: self.format.dimensions,
                        got: v.len(),
                    });
                }
            }
        }

        // Load existing codebook if present
        let existing_cb = if let Some(ref cb_key) = self.manifest.codebook_key {
            store
                .get(cb_key)
                .await?
                .map(|o| Codebook::from_bytes(&o.bytes))
                .transpose()?
        } else {
            None
        };

        let opts = SegmentBuildOptions {
            small_segment_threshold: self.small_segment_threshold,
            codebook: existing_cb,
            ..Default::default()
        };
        let built = build_segment(docs, &self.format, &opts)?;

        // Write unique immutable delta segment (id uses timestamp + random salt)
        let seg_id = gen_hex_id16();
        let seg_key = format!("segments/delta/{seg_id}.bidx");
        store.put(&seg_key, built.bidx.bytes).await?;

        let new_cb_key = if self.manifest.codebook_key.is_none() {
            if let Some(ref cb) = built.codebook {
                let cb_id = &seg_id[8..16];
                let k = format!("codebooks/{cb_id}.cbook");
                store.put(&k, cb.to_bytes()).await?;
                Some(k)
            } else {
                None
            }
        } else {
            None
        };

        let seg_meta = SegmentMeta {
            id: seg_id,
            key: seg_key.clone(),
            doc_count: built.doc_count,
            dir_offset: built.bidx.dir_offset,
            dir_len: built.bidx.dir_len,
        };

        let incoming_ids: BTreeSet<String> = docs.iter().map(|d| d.id.clone()).collect();

        // Optimistic CAS retry loop on manifests/head.json
        for attempt in 0..self.cas_retries {
            let head_obj = store
                .get(HEAD_KEY)
                .await?
                .ok_or_else(|| BuckseekError::Storage("head.json missing during upsert".into()))?;
            let mut m: Manifest = serde_json::from_slice(&head_obj.bytes)
                .map_err(|e| BuckseekError::InvalidFormat(format!("invalid head.json: {e}")))?;

            // If any incoming IDs already exist in previous segments, mark old occurrences deleted.
            let mut updated_tomb_key = m.tombstones_key.clone();
            if !incoming_ids.is_empty() && (m.base_segments.len() + m.delta_segments.len() > 0) {
                let (mut tomb, had_overlap) =
                    collect_tombstones_for_ids(store, &m, &incoming_ids).await?;
                if had_overlap {
                    let tomb_key = format!("tombstones/{:08x}.tomb", m.generation + 1);
                    store.put(&tomb_key, tomb.to_bytes()?).await?;
                    updated_tomb_key = Some(tomb_key);
                    let _ = &mut tomb;
                }
            }

            m.generation += 1;
            m.updated_at = now_millis();
            m.delta_segments.push(seg_meta.clone());
            m.total_docs += built.doc_count as u64;
            m.tombstones_key = updated_tomb_key;
            if m.codebook_key.is_none() && new_cb_key.is_some() {
                m.codebook_key = new_cb_key.clone();
            }

            let new_bytes = serde_json::to_vec_pretty(&m)
                .map_err(|e| BuckseekError::InvalidFormat(format!("encode head.json: {e}")))?;
            if let Some(new_etag) = store.put_if_match(HEAD_KEY, &head_obj.etag, new_bytes).await? {
                self.manifest = m.clone();
                self.manifest_etag = new_etag;

                let needs_compaction = self.auto_compact
                    && self.compaction_threshold > 0
                    && self.manifest.delta_segments.len() > self.compaction_threshold;

                return Ok(UpsertResult {
                    generation: m.generation,
                    segment_key: seg_key,
                    docs_indexed: built.doc_count as usize,
                    total_docs: m.total_docs,
                    compaction_scheduled: false,
                    needs_compaction,
                });
            }
            if attempt + 1 == self.cas_retries {
                break;
            }
        }

        Err(BuckseekError::CasConflict(format!(
            "upsert exhausted {} CAS retries",
            self.cas_retries
        )))
    }

    pub async fn delete<S: RangeStore>(
        &mut self,
        store: &S,
        ids: &[String],
        read_only: bool,
    ) -> Result<DeleteResult> {
        if read_only || store.is_read_only() {
            return Err(BuckseekError::ReadOnly("cannot delete from read-only index".into()));
        }
        if ids.is_empty() {
            return Ok(DeleteResult {
                generation: self.manifest.generation,
                deleted_count: 0,
                tombstones_key: self.manifest.tombstones_key.clone(),
            });
        }
        let target_ids: BTreeSet<String> = ids.iter().cloned().collect();

        for _ in 0..self.cas_retries {
            let head_obj = store
                .get(HEAD_KEY)
                .await?
                .ok_or_else(|| BuckseekError::Storage("head.json missing during delete".into()))?;
            let mut m: Manifest = serde_json::from_slice(&head_obj.bytes)
                .map_err(|e| BuckseekError::InvalidFormat(format!("invalid head.json: {e}")))?;

            let mut tomb = if let Some(ref tk) = m.tombstones_key {
                match store.get(tk).await? {
                    Some(o) => TombstoneSet::from_bytes(&o.bytes)?,
                    None => TombstoneSet::new(),
                }
            } else {
                TombstoneSet::new()
            };

            let mut newly_deleted = 0usize;
            for seg in m.all_segments() {
                if let Some(obj) = store.get(&seg.key).await? {
                    let (_hdr, _tr, parsed) = read_bidx_directory(&obj.bytes)?;
                    for entry in &parsed.dir.doc_store_entries {
                        let start = entry.offset as usize;
                        let end = start + entry.len as usize;
                        let block = decode_doc_store_block(&obj.bytes[start..end])?;
                        for (i, d) in block.docs.iter().enumerate() {
                            if target_ids.contains(&d.id) {
                                let internal_id = block.start_doc_id + i as u32;
                                if tomb.mark_deleted(&seg.id, internal_id, &d.id) {
                                    newly_deleted += 1;
                                }
                            }
                        }
                    }
                }
            }

            if newly_deleted == 0 {
                self.manifest = m;
                self.manifest_etag = head_obj.etag;
                return Ok(DeleteResult {
                    generation: self.manifest.generation,
                    deleted_count: 0,
                    tombstones_key: self.manifest.tombstones_key.clone(),
                });
            }

            m.generation += 1;
            m.updated_at = now_millis();
            m.total_docs = m.total_docs.saturating_sub(newly_deleted as u64);
            let tomb_key = format!("tombstones/{:08x}.tomb", m.generation);
            store.put(&tomb_key, tomb.to_bytes()?).await?;
            m.tombstones_key = Some(tomb_key.clone());

            let new_bytes = serde_json::to_vec_pretty(&m)
                .map_err(|e| BuckseekError::InvalidFormat(format!("encode head.json: {e}")))?;
            if let Some(new_etag) = store.put_if_match(HEAD_KEY, &head_obj.etag, new_bytes).await? {
                self.manifest = m.clone();
                self.manifest_etag = new_etag;
                return Ok(DeleteResult {
                    generation: m.generation,
                    deleted_count: newly_deleted,
                    tombstones_key: Some(tomb_key),
                });
            }
        }

        Err(BuckseekError::CasConflict(format!(
            "delete exhausted {} CAS retries",
            self.cas_retries
        )))
    }

    /// Merge all `base_segments + delta_segments`, drop tombstoned documents (reclaiming 100%
    /// of deleted doc space), optionally retrain IVF centroids, CAS-swap `head.json`, and
    /// garbage-collect superseded segment/tombstone/codebook objects.
    pub async fn compact<S: RangeStore>(
        &mut self,
        store: &S,
        read_only: bool,
    ) -> Result<CompactResult> {
        if read_only || store.is_read_only() {
            return Err(BuckseekError::ReadOnly("cannot compact read-only index".into()));
        }

        let head_obj = store
            .get(HEAD_KEY)
            .await?
            .ok_or_else(|| BuckseekError::Storage("head.json missing during compact".into()))?;
        let prev_manifest: Manifest = serde_json::from_slice(&head_obj.bytes)
            .map_err(|e| BuckseekError::InvalidFormat(format!("invalid head.json: {e}")))?;

        let tomb = if let Some(ref tk) = prev_manifest.tombstones_key {
            match store.get(tk).await? {
                Some(o) => TombstoneSet::from_bytes(&o.bytes)?,
                None => TombstoneSet::new(),
            }
        } else {
            TombstoneSet::new()
        };

        let mut old_keys_to_gc: Vec<String> = Vec::new();
        let mut live_docs: Vec<Document> = Vec::new();
        let mut total_raw_docs = 0u64;

        for seg in prev_manifest.all_segments() {
            old_keys_to_gc.push(seg.key.clone());
            let Some(obj) = store.get(&seg.key).await? else {
                continue;
            };
            let (hdr, _tr, parsed) = read_bidx_directory(&obj.bytes)?;
            let mut vecs_by_doc: BTreeMap<u32, Vec<f32>> = BTreeMap::new();
            for ce in &parsed.dir.cluster_entries {
                let start = ce.offset as usize;
                let end = start + ce.len as usize;
                let entries = decode_cluster_block(&obj.bytes[start..end])?;
                for (doc_id, enc) in entries {
                    let dec = if let Some(ref pq) = parsed.dir.pq_codebook {
                        decode_pq8(&enc, pq)
                    } else {
                        decode_vector(&enc, hdr.quantization, hdr.dimensions as usize)
                    };
                    vecs_by_doc.insert(doc_id, dec);
                }
            }
            for entry in &parsed.dir.doc_store_entries {
                let start = entry.offset as usize;
                let end = start + entry.len as usize;
                let block = decode_doc_store_block(&obj.bytes[start..end])?;
                for (i, d) in block.docs.into_iter().enumerate() {
                    total_raw_docs += 1;
                    let doc_id = block.start_doc_id + i as u32;
                    if tomb.is_doc_deleted(&seg.id, doc_id) {
                        continue;
                    }
                    live_docs.push(Document {
                        id: d.id,
                        text: d.text,
                        fields: d.fields,
                        vector: vecs_by_doc.remove(&doc_id),
                        metadata: d.metadata,
                    });
                }
            }
        }

        if let Some(ref tk) = prev_manifest.tombstones_key {
            old_keys_to_gc.push(tk.clone());
        }

        let reclaimed_docs = total_raw_docs.saturating_sub(live_docs.len() as u64);

        let mut next_manifest = prev_manifest.clone();
        next_manifest.generation += 1;
        next_manifest.updated_at = now_millis();
        next_manifest.delta_segments.clear();
        next_manifest.tombstones_key = None;
        next_manifest.total_docs = live_docs.len() as u64;

        let mut base_segment_key = None;
        let mut retrained_codebook = false;

        if live_docs.is_empty() {
            next_manifest.base_segments.clear();
            if let Some(ref ck) = prev_manifest.codebook_key {
                old_keys_to_gc.push(ck.clone());
            }
            next_manifest.codebook_key = None;
        } else {
            let prev_base_docs: u64 = prev_manifest.base_segments.iter().map(|s| s.doc_count as u64).sum();
            let should_retrain = prev_manifest.codebook_key.is_none()
                || (prev_base_docs > 0 && live_docs.len() as u64 > prev_base_docs * 2);

            let cb_to_use = if should_retrain {
                None
            } else if let Some(ref ck) = prev_manifest.codebook_key {
                store.get(ck).await?.map(|o| Codebook::from_bytes(&o.bytes)).transpose()?
            } else {
                None
            };

            let opts = SegmentBuildOptions {
                small_segment_threshold: self.small_segment_threshold,
                codebook: cb_to_use,
                ..Default::default()
            };
            let built = build_segment(&live_docs, &self.format, &opts)?;
            let seg_id = gen_hex_id16();
            let seg_key = format!("segments/base/{seg_id}.bidx");
            store.put(&seg_key, built.bidx.bytes).await?;

            if let Some(ref cb) = built.codebook {
                if should_retrain {
                    let cb_key = format!("codebooks/{:08x}.cbook", next_manifest.generation);
                    store.put(&cb_key, cb.to_bytes()).await?;
                    if let Some(ref old_ck) = prev_manifest.codebook_key {
                        old_keys_to_gc.push(old_ck.clone());
                    }
                    next_manifest.codebook_key = Some(cb_key);
                    retrained_codebook = true;
                }
            }

            next_manifest.base_segments = vec![SegmentMeta {
                id: seg_id,
                key: seg_key.clone(),
                doc_count: built.doc_count,
                dir_offset: built.bidx.dir_offset,
                dir_len: built.bidx.dir_len,
            }];
            base_segment_key = Some(seg_key);
        }

        let new_bytes = serde_json::to_vec_pretty(&next_manifest)
            .map_err(|e| BuckseekError::InvalidFormat(format!("encode head.json: {e}")))?;
        let new_etag = store
            .put_if_match(HEAD_KEY, &head_obj.etag, new_bytes)
            .await?
            .ok_or_else(|| {
                BuckseekError::CasConflict("concurrent write during compaction".into())
            })?;

        self.manifest = next_manifest.clone();
        self.manifest_etag = new_etag;

        // GC old superseded objects
        let mut deleted_objects = 0usize;
        for key in old_keys_to_gc {
            if store.delete(&key).await.is_ok() {
                deleted_objects += 1;
            }
        }

        Ok(CompactResult {
            generation: next_manifest.generation,
            base_segment_key,
            total_docs: next_manifest.total_docs,
            reclaimed_docs,
            deleted_objects,
            retrained_codebook,
        })
    }
}

/// Standalone compaction runner suitable for background tasks so `upsert()` never blocks.
pub async fn run_background_compact<S: RangeStore>(
    store: Arc<S>,
    format: FormatConfig,
    small_segment_threshold: usize,
    cas_retries: usize,
) -> Result<CompactResult> {
    let mut mgr = IndexManager::open_or_init(store.as_ref(), Some(format), false).await?;
    mgr.small_segment_threshold = small_segment_threshold;
    mgr.cas_retries = cas_retries;
    mgr.compact(store.as_ref(), false).await
}

async fn collect_tombstones_for_ids<S: RangeStore>(
    store: &S,
    manifest: &Manifest,
    ids: &BTreeSet<String>,
) -> Result<(TombstoneSet, bool)> {
    let mut tomb = if let Some(ref tk) = manifest.tombstones_key {
        match store.get(tk).await? {
            Some(o) => TombstoneSet::from_bytes(&o.bytes)?,
            None => TombstoneSet::new(),
        }
    } else {
        TombstoneSet::new()
    };
    let mut any_new = false;
    for seg in manifest.all_segments() {
        if let Some(obj) = store.get(&seg.key).await? {
            let (_hdr, _tr, parsed) = read_bidx_directory(&obj.bytes)?;
            for entry in &parsed.dir.doc_store_entries {
                let start = entry.offset as usize;
                let end = start + entry.len as usize;
                let block = decode_doc_store_block(&obj.bytes[start..end])?;
                for (i, d) in block.docs.iter().enumerate() {
                    if ids.contains(&d.id) {
                        let internal_id = block.start_doc_id + i as u32;
                        if tomb.mark_deleted(&seg.id, internal_id, &d.id) {
                            any_new = true;
                        }
                    }
                }
            }
        }
    }
    Ok((tomb, any_new))
}

#[cfg(not(target_arch = "wasm32"))]
fn now_millis() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(target_arch = "wasm32")]
fn now_millis() -> u64 {
    1_766_130_000_000
}

fn gen_hex_id16() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut rng = SplitMix64::new(now_millis() ^ (seq.wrapping_mul(0x9E37_79B9_7F4A_7C15)));
    let id = rng.next_u64() ^ seq;
    format!("{id:016x}")
}
