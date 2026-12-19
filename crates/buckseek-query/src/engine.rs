//! Stateless hybrid query engine executing BM25F + IVF-ANN + RoaringBitmap filter
//! + RRF/Weighted fusion over coalesced HTTP `Range` GET batches.

use buckseek_core::bidx::{
    decode_bitmap_block, decode_cluster_block, decode_doc_store_block, decode_posting_block,
    BidxHeader, BidxTrailer, ParsedDirectory, BIDX_TRAILER_SIZE,
};
use buckseek_core::error::{BuckseekError, Result};
use buckseek_core::filter::{
    eval_bitmap_filter, matches_metadata, needs_post_filter, required_bitmap_keys,
};
use buckseek_core::math::cluster_distance;
use buckseek_core::quantize::{build_pq_lut, query_vector_norm, score_encoded, score_pq8_lut};
use buckseek_core::tokenizer::{bm25f_score, generate_snippet_for, parse_query_terms_for, stem_for};
use buckseek_core::tombstone::TombstoneSet;
use buckseek_core::{FormatConfig, FusionMode, Manifest, SearchHit, SearchQuery, SegmentMeta};
use buckseek_storage::{ByteRange, CoalescingCachedStore, RangeStore};
use roaring::RoaringBitmap;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub struct QueryEngine {
    dir_cache: HashMap<String, Arc<ParsedDirectory>>,
    tombstones_key_loaded: Option<String>,
    tombstones: Arc<TombstoneSet>,
}

impl Default for QueryEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryEngine {
    pub fn new() -> Self {
        Self {
            dir_cache: HashMap::new(),
            tombstones_key_loaded: None,
            tombstones: Arc::new(TombstoneSet::new()),
        }
    }

    pub fn clear_stale_segments(&mut self, manifest: &Manifest) {
        let active: std::collections::HashSet<&str> =
            manifest.all_segments().map(|s| s.key.as_str()).collect();
        self.dir_cache.retain(|k, _| active.contains(k.as_str()));
        if manifest.tombstones_key != self.tombstones_key_loaded {
            self.tombstones_key_loaded = None;
            self.tombstones = Arc::new(TombstoneSet::new());
        }
    }

    /// Execute keyword-only, vector-only, or hybrid search.
    ///
    /// RTT profile on cold start:
    /// 1. Parallel Range GETs for missing segment directories (+ trailer if not cached) + tombstones.
    /// 2. ONE parallel coalesced Range GET batch for IVF clusters + BM25 posting blocks + filter bitmaps.
    /// 3. ONE parallel coalesced Range GET batch for top-K Doc Store blocks.
    pub async fn search<S: RangeStore>(
        &mut self,
        store: &CoalescingCachedStore<S>,
        format: &FormatConfig,
        manifest: &Manifest,
        query: &SearchQuery,
    ) -> Result<Vec<SearchHit>> {
        if let Some(ref vec) = query.vector {
            if vec.len() != format.dimensions {
                return Err(BuckseekError::DimensionMismatch {
                    expected: format.dimensions,
                    got: vec.len(),
                });
            }
        }
        let segments: Vec<&SegmentMeta> = manifest.all_segments().collect();
        if segments.is_empty() || query.top_k == 0 {
            return Ok(Vec::new());
        }

        // Load tombstones if updated
        if manifest.tombstones_key != self.tombstones_key_loaded {
            if let Some(ref tk) = manifest.tombstones_key {
                if let Some(obj) = store.inner().get(tk).await? {
                    self.tombstones = Arc::new(TombstoneSet::from_bytes(&obj.bytes)?);
                    self.tombstones_key_loaded = Some(tk.clone());
                }
            } else {
                self.tombstones = Arc::new(TombstoneSet::new());
                self.tombstones_key_loaded = None;
            }
        }

        // Phase 1: Bootstrap missing segment directories (dir_offset..EOF includes 32B trailer).
        let missing: Vec<&SegmentMeta> = segments
            .iter()
            .copied()
            .filter(|s| !self.dir_cache.contains_key(&s.key))
            .collect();
        if !missing.is_empty() {
            let dir_reqs: Vec<(String, ByteRange)> = missing
                .iter()
                .map(|s| {
                    (
                        s.key.clone(),
                        ByteRange {
                            offset: s.dir_offset,
                            len: s.dir_len as u64 + BIDX_TRAILER_SIZE as u64,
                        },
                    )
                })
                .collect();
            let dir_bufs = store.fetch_ranges(&dir_reqs).await?;
            for (seg, buf) in missing.into_iter().zip(dir_bufs.into_iter()) {
                if buf.len() < BIDX_TRAILER_SIZE {
                    return Err(BuckseekError::CorruptBlock(format!(
                        "{}: short directory+trailer read",
                        seg.key
                    )));
                }
                let trailer = BidxTrailer::from_bytes(&buf)?;
                let dir_slice = &buf[..buf.len() - BIDX_TRAILER_SIZE];
                let parsed = ParsedDirectory::from_dir_bytes(dir_slice, trailer.dir_crc32)?;
                self.dir_cache.insert(seg.key.clone(), Arc::new(parsed));
            }
        }

        // Prepare query terms (preserving trailing `*` wildcard markers) & filter requirements
        let analyzer = format.effective_analyzer();
        let parsed_query_terms = query
            .text
            .as_deref()
            .map(|t| parse_query_terms_for(t, analyzer))
            .unwrap_or_default();
        let snippet_terms: Vec<String> = parsed_query_terms
            .iter()
            .map(|(t, w)| if *w { format!("{t}*") } else { t.clone() })
            .collect();
        let req_filter_keys = query
            .filter
            .as_ref()
            .map(required_bitmap_keys)
            .unwrap_or_default();
        let has_post_filter = query
            .filter
            .as_ref()
            .map(needs_post_filter)
            .unwrap_or(false);
        let query_norm = query
            .vector
            .as_deref()
            .map(query_vector_norm)
            .unwrap_or(0.0);

        // Phase 2: Plan ONE parallel coalesced Range GET batch across all segments.
        struct PlannedCluster {
            seg_idx: usize,
            req_idx: usize,
        }
        struct PlannedPosting {
            seg_idx: usize,
            q_idx: usize,
            field_name: Option<String>,
            field_weight: f32,
            match_weight: f32,
            df: u32,
            req_idx: usize,
        }
        struct PlannedFilter {
            seg_idx: usize,
            key: String,
            req_idx: usize,
        }

        let mut batch_reqs: Vec<(String, ByteRange)> = Vec::new();
        let mut planned_clusters = Vec::new();
        let mut planned_postings = Vec::new();
        let mut planned_filters = Vec::new();

        for (seg_idx, seg) in segments.iter().enumerate() {
            let parsed = self.dir_cache.get(&seg.key).unwrap();
            let dir = &parsed.dir;
            let hdr: BidxHeader = (&dir.header).into();

            // Vector clusters
            if let Some(ref qvec) = query.vector {
                if hdr.is_flat_small() || dir.inline_centroids.is_empty() {
                    for ce in &dir.cluster_entries {
                        let req_idx = batch_reqs.len();
                        batch_reqs.push((
                            seg.key.clone(),
                            ByteRange {
                                offset: ce.offset,
                                len: ce.len as u64,
                            },
                        ));
                        planned_clusters.push(PlannedCluster { seg_idx, req_idx });
                    }
                } else {
                    let nprobe = query.nprobe.max(1).min(dir.inline_centroids.len());
                    let mut scored_c: Vec<(usize, f32)> = dir
                        .inline_centroids
                        .iter()
                        .enumerate()
                        .map(|(ci, c)| (ci, cluster_distance(qvec, c, format.metric)))
                        .collect();
                    scored_c.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    for (ci, _) in scored_c.into_iter().take(nprobe) {
                        if let Some(ce) = dir.cluster_entries.get(ci) {
                            let req_idx = batch_reqs.len();
                            batch_reqs.push((
                                seg.key.clone(),
                                ByteRange {
                                    offset: ce.offset,
                                    len: ce.len as u64,
                                },
                            ));
                            planned_clusters.push(PlannedCluster { seg_idx, req_idx });
                        }
                    }
                }
            }

            // BM25F postings: exact, stem, prefix/wildcard, and Damerau-Levenshtein fuzzy expansion
            if !parsed_query_terms.is_empty() {
                let fields: Vec<Option<&str>> = if dir.field_names.is_empty() {
                    vec![None]
                } else {
                    dir.field_names.iter().map(|f| Some(f.as_str())).collect()
                };

                for (q_idx, (qterm, is_wildcard)) in parsed_query_terms.iter().enumerate() {
                    let qstem = stem_for(qterm, analyzer);
                    for field_opt in &fields {
                        let field_weight = match field_opt {
                            Some(fname) => query
                                .field_weights
                                .as_ref()
                                .and_then(|m| m.get(*fname))
                                .or_else(|| format.bm25.field_weights.get(*fname))
                                .copied()
                                .unwrap_or(1.0),
                            None => 1.0,
                        };
                        if field_weight <= 0.0 {
                            continue;
                        }

                        // Deduplicate by posting entry index, keeping max match_weight.
                        let mut matched: BTreeMap<usize, f32> = BTreeMap::new();
                        let mut record = |idx: usize, mw: f32| {
                            let e = matched.entry(idx).or_insert(0.0);
                            if mw > *e {
                                *e = mw;
                            }
                        };

                        if *is_wildcard {
                            let pmatches = match field_opt {
                                Some(fname) => parsed.term_dict.field_prefix_matches(fname, qterm, 32),
                                None => parsed.term_dict.prefix_matches(qterm, 32),
                            };
                            for (mterm, idx) in pmatches {
                                record(idx, if mterm == *qterm { 1.0 } else { 0.75 });
                            }
                        } else {
                            let exact_idx = match field_opt {
                                Some(fname) => parsed.term_dict.field_get(fname, qterm),
                                None => parsed.term_dict.get(qterm),
                            };
                            if let Some(idx) = exact_idx {
                                record(idx, 1.0);
                            }

                            let stem_idx = if qstem != *qterm {
                                match field_opt {
                                    Some(fname) => parsed.term_dict.field_get(fname, &qstem),
                                    None => parsed.term_dict.get(&qstem),
                                }
                            } else {
                                None
                            };
                            if let Some(idx) = stem_idx {
                                record(idx, 0.9);
                            }

                            let has_exact_or_stem = exact_idx.is_some() || stem_idx.is_some();

                            if query.prefix_matching && qterm.len() >= 3 {
                                let pmatches = match field_opt {
                                    Some(fname) => parsed.term_dict.field_prefix_matches(fname, qterm, 16),
                                    None => parsed.term_dict.prefix_matches(qterm, 16),
                                };
                                for (_mterm, idx) in pmatches {
                                    record(idx, 0.75);
                                }
                            }

                            if !has_exact_or_stem && query.fuzzy_max_edits > 0 && qterm.len() >= 4 {
                                let fmatches = match field_opt {
                                    Some(fname) => parsed.term_dict.field_fuzzy_matches(
                                        fname,
                                        qterm,
                                        query.fuzzy_max_edits,
                                        8,
                                    ),
                                    None => parsed.term_dict.fuzzy_matches(
                                        qterm,
                                        query.fuzzy_max_edits,
                                        8,
                                    ),
                                };
                                for (_mterm, idx, dist) in fmatches {
                                    let mw = 0.6 / (1.0 + dist as f32);
                                    record(idx, mw);
                                }
                            }
                        }

                        for (term_idx, match_weight) in matched {
                            let pe = &dir.posting_entries[term_idx];
                            let req_idx = batch_reqs.len();
                            batch_reqs.push((
                                seg.key.clone(),
                                ByteRange {
                                    offset: pe.offset,
                                    len: pe.len as u64,
                                },
                            ));
                            planned_postings.push(PlannedPosting {
                                seg_idx,
                                q_idx,
                                field_name: field_opt.map(|s| s.to_string()),
                                field_weight,
                                match_weight,
                                df: pe.df,
                                req_idx,
                            });
                        }
                    }
                }
            }

            // Filter RoaringBitmaps
            for fk in &req_filter_keys {
                if let Some(fe) = dir.filter_entries.get(fk) {
                    let req_idx = batch_reqs.len();
                    batch_reqs.push((
                        seg.key.clone(),
                        ByteRange {
                            offset: fe.offset,
                            len: fe.len as u64,
                        },
                    ));
                    planned_filters.push(PlannedFilter {
                        seg_idx,
                        key: fk.clone(),
                        req_idx,
                    });
                }
            }
        }

        let batch_bufs = if batch_reqs.is_empty() {
            Vec::new()
        } else {
            store.fetch_ranges(&batch_reqs).await?
        };

        // Decode filter bitmaps per segment
        let mut seg_bitmaps: Vec<BTreeMap<String, RoaringBitmap>> =
            vec![BTreeMap::new(); segments.len()];
        for pf in planned_filters {
            let bm = decode_bitmap_block(&batch_bufs[pf.req_idx])?;
            seg_bitmaps[pf.seg_idx].insert(pf.key, bm);
        }

        let seg_allowed: Vec<Option<RoaringBitmap>> = segments
            .iter()
            .enumerate()
            .map(|(seg_idx, seg)| {
                let parsed = self.dir_cache.get(&seg.key).unwrap();
                query.filter.as_ref().and_then(|f| {
                    eval_bitmap_filter(f, &seg_bitmaps[seg_idx], parsed.dir.header.doc_count)
                })
            })
            .collect();

        // Score BM25 & ANN per (seg_idx, doc_id)
        let mut bm25_scores: HashMap<(usize, u32), f32> = HashMap::new();
        let mut vec_scores: HashMap<(usize, u32), f32> = HashMap::new();
        let total_corpus_docs = manifest.total_docs.max(1) as u32;

        // Score BM25F: aggregate normalized pseudo-TF across fields per `(seg_idx, doc_id, q_idx)`
        // so exact + stem expansions in the same field take max rather than double-counting.
        let mut best_field_tf: HashMap<(usize, u32, usize), BTreeMap<Option<String>, (f32, f32)>> =
            HashMap::new();
        let mut q_df: HashMap<(usize, usize), u32> = HashMap::new();

        for pp in planned_postings {
            let seg = segments[pp.seg_idx];
            let parsed = self.dir_cache.get(&seg.key).unwrap();
            let dir = &parsed.dir;
            let postings = decode_posting_block(&batch_bufs[pp.req_idx])?;
            let allowed = &seg_allowed[pp.seg_idx];

            let df_entry = q_df.entry((pp.seg_idx, pp.q_idx)).or_insert(0);
            if pp.df > *df_entry {
                *df_entry = pp.df;
            }

            for (doc_id, tf) in postings {
                if self.tombstones.is_doc_deleted(&seg.id, doc_id) {
                    continue;
                }
                if let Some(bm) = allowed {
                    if !bm.contains(doc_id) {
                        continue;
                    }
                }
                let (doc_len, avg_dl) = match pp.field_name.as_deref() {
                    Some(fname) => {
                        let dl = dir
                            .field_doc_lens
                            .get(fname)
                            .and_then(|v| v.get(doc_id as usize).copied())
                            .unwrap_or(0);
                        let avg = dir.field_avg_lens.get(fname).copied().unwrap_or(1.0).max(1.0);
                        (dl as f32, avg)
                    }
                    None => {
                        let dl = dir.doc_lengths.get(doc_id as usize).copied().unwrap_or(0);
                        (dl as f32, dir.header.avg_doc_len.max(1.0))
                    }
                };
                let b = format.bm25.b;
                let len_norm = (1.0 - b + b * (doc_len / avg_dl)).max(0.01);
                let norm_tf = (tf as f32 * pp.match_weight) / len_norm;

                let field_map = best_field_tf
                    .entry((pp.seg_idx, doc_id, pp.q_idx))
                    .or_default();
                let entry = field_map
                    .entry(pp.field_name.clone())
                    .or_insert((pp.field_weight, 0.0));
                if norm_tf > entry.1 {
                    entry.1 = norm_tf;
                }
            }
        }

        for ((seg_idx, doc_id, q_idx), field_map) in best_field_tf {
            let pseudo_tf: f32 = field_map.values().map(|(w, ntf)| w * ntf).sum();
            let df = q_df.get(&(seg_idx, q_idx)).copied().unwrap_or(1);
            let s = bm25f_score(pseudo_tf, df, total_corpus_docs, format.bm25.k1);
            *bm25_scores.entry((seg_idx, doc_id)).or_insert(0.0) += s;
        }

        // Vector ANN
        if let Some(ref qvec) = query.vector {
            let mut pq_luts: HashMap<usize, buckseek_core::quantize::PqLookupTable> = HashMap::new();
            for pc in planned_clusters {
                let seg = segments[pc.seg_idx];
                let parsed = self.dir_cache.get(&seg.key).unwrap();
                let dir = &parsed.dir;
                let lut = if let Some(ref pq) = dir.pq_codebook {
                    Some(
                        pq_luts
                            .entry(pc.seg_idx)
                            .or_insert_with(|| build_pq_lut(qvec, query_norm, pq, format.metric)),
                    )
                } else {
                    None
                };
                let entries = decode_cluster_block(&batch_bufs[pc.req_idx])?;
                let allowed = &seg_allowed[pc.seg_idx];
                for (doc_id, enc) in entries {
                    if self.tombstones.is_doc_deleted(&seg.id, doc_id) {
                        continue;
                    }
                    if let Some(bm) = allowed {
                        if !bm.contains(doc_id) {
                            continue;
                        }
                    }
                    let s = if let Some(ref lut) = lut {
                        score_pq8_lut(&enc, lut)
                    } else {
                        score_encoded(
                            qvec,
                            query_norm,
                            &enc,
                            format.dimensions,
                            format.metric,
                            dir.header.quantization,
                        )
                    };
                    vec_scores.insert((pc.seg_idx, doc_id), s);
                }
            }
        }

        // Fusion (RRF or Weighted)
        let fused = fuse_scores(&bm25_scores, &vec_scores, query.fusion);
        if fused.is_empty() {
            return Ok(Vec::new());
        }

        // Over-fetch candidates when a range/$ne post-filter is active.
        let candidate_limit = if has_post_filter {
            (query.top_k * 8).min(fused.len())
        } else {
            query.top_k.min(fused.len())
        };
        let candidates = &fused[..candidate_limit];

        // Phase 3: Hydrate Doc Store blocks in ONE parallel coalesced Range GET batch.
        let mut needed_blocks: BTreeMap<(usize, usize), ByteRange> = BTreeMap::new();
        for &(seg_idx, doc_id, _, _, _) in candidates {
            let seg = segments[seg_idx];
            let dir = &self.dir_cache.get(&seg.key).unwrap().dir;
            let block_sz = dir.doc_store_block_size.max(1);
            let block_idx = (doc_id / block_sz) as usize;
            if let Some(entry) = dir.doc_store_entries.get(block_idx) {
                needed_blocks.entry((seg_idx, block_idx)).or_insert(ByteRange {
                    offset: entry.offset,
                    len: entry.len as u64,
                });
            }
        }

        let block_keys: Vec<(usize, usize)> = needed_blocks.keys().copied().collect();
        let doc_reqs: Vec<(String, ByteRange)> = block_keys
            .iter()
            .map(|&(seg_idx, block_idx)| {
                let seg = segments[seg_idx];
                (seg.key.clone(), needed_blocks[&(seg_idx, block_idx)])
            })
            .collect();
        let doc_bufs = store.fetch_ranges(&doc_reqs).await?;

        let mut decoded_blocks: HashMap<(usize, usize), buckseek_core::bidx::DocStoreBlock> =
            HashMap::new();
        for (bk, buf) in block_keys.into_iter().zip(doc_bufs.into_iter()) {
            decoded_blocks.insert(bk, decode_doc_store_block(&buf)?);
        }

        let mut hits = Vec::with_capacity(query.top_k);
        let mut seen_ids = std::collections::HashSet::new();
        for &(seg_idx, doc_id, score, bm25_s, vec_s) in candidates {
            let seg = segments[seg_idx];
            let dir = &self.dir_cache.get(&seg.key).unwrap().dir;
            let block_sz = dir.doc_store_block_size.max(1);
            let block_idx = (doc_id / block_sz) as usize;
            let Some(block) = decoded_blocks.get(&(seg_idx, block_idx)) else {
                continue;
            };
            let local_idx = (doc_id - block.start_doc_id) as usize;
            let Some(stored) = block.docs.get(local_idx) else {
                continue;
            };
            if !seen_ids.insert(stored.id.clone()) {
                continue;
            }
            if let Some(ref f) = query.filter {
                if has_post_filter && !matches_metadata(f, stored.metadata.as_ref()) {
                    continue;
                }
            }
            let snippet = if query.include_snippets && !snippet_terms.is_empty() {
                let src = pick_snippet_source(stored);
                src.map(|s| generate_snippet_for(&s, &snippet_terms, analyzer, 160))
                    .filter(|s| !s.is_empty())
            } else {
                None
            };
            hits.push(SearchHit {
                id: stored.id.clone(),
                score,
                bm25_score: bm25_s,
                vector_score: vec_s,
                metadata: if query.include_metadata {
                    stored.metadata.clone()
                } else {
                    None
                },
                snippet,
            });
            if hits.len() >= query.top_k {
                break;
            }
        }

        Ok(hits)
    }
}

fn pick_snippet_source(stored: &buckseek_core::bidx::StoredDocEntry) -> Option<String> {
    if let Some(ref fields) = stored.fields {
        if let Some(body) = fields.get("body").filter(|s| !s.trim().is_empty()) {
            return Some(body.clone());
        }
        if let Some(text) = fields.get("text").filter(|s| !s.trim().is_empty()) {
            return Some(text.clone());
        }
        if let Some(title) = fields.get("title").filter(|s| !s.trim().is_empty()) {
            let mut combined = title.clone();
            for (k, v) in fields {
                if k != "title" && !v.trim().is_empty() {
                    combined.push_str(" — ");
                    combined.push_str(v);
                }
            }
            return Some(combined);
        }
        let joined: Vec<&str> = fields
            .values()
            .map(|s| s.as_str())
            .filter(|s| !s.trim().is_empty())
            .collect();
        if !joined.is_empty() {
            return Some(joined.join(" — "));
        }
    }
    stored.text.clone()
}

fn fuse_scores(
    bm25_scores: &HashMap<(usize, u32), f32>,
    vec_scores: &HashMap<(usize, u32), f32>,
    fusion: FusionMode,
) -> Vec<(usize, u32, f32, Option<f32>, Option<f32>)> {
    let has_bm25 = !bm25_scores.is_empty();
    let has_vec = !vec_scores.is_empty();
    if !has_bm25 && !has_vec {
        return Vec::new();
    }

    // Single-modality fast paths
    if has_bm25 && !has_vec {
        let mut out: Vec<_> = bm25_scores
            .iter()
            .map(|(&(seg, doc), &s)| (seg, doc, s, Some(s), None))
            .collect();
        out.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        return out;
    }
    if has_vec && !has_bm25 {
        let mut out: Vec<_> = vec_scores
            .iter()
            .map(|(&(seg, doc), &s)| (seg, doc, s, None, Some(s)))
            .collect();
        out.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        return out;
    }

    // Hybrid fusion
    let mut all_docs: std::collections::HashSet<(usize, u32)> =
        bm25_scores.keys().copied().collect();
    all_docs.extend(vec_scores.keys().copied());

    let mut out = match fusion {
        FusionMode::Rrf { k } => {
            let mut bm25_ranked: Vec<_> = bm25_scores.iter().map(|(&id, &s)| (id, s)).collect();
            bm25_ranked.sort_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.cmp(&b.0))
            });
            let bm25_rank: HashMap<(usize, u32), usize> = bm25_ranked
                .iter()
                .enumerate()
                .map(|(r, (id, _))| (*id, r + 1))
                .collect();

            let mut vec_ranked: Vec<_> = vec_scores.iter().map(|(&id, &s)| (id, s)).collect();
            vec_ranked.sort_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.cmp(&b.0))
            });
            let vec_rank: HashMap<(usize, u32), usize> = vec_ranked
                .iter()
                .enumerate()
                .map(|(r, (id, _))| (*id, r + 1))
                .collect();

            all_docs
                .into_iter()
                .map(|id| {
                    let mut fused = 0.0f32;
                    if let Some(&r) = bm25_rank.get(&id) {
                        fused += 1.0 / (k + r as f32);
                    }
                    if let Some(&r) = vec_rank.get(&id) {
                        fused += 1.0 / (k + r as f32);
                    }
                    (id.0, id.1, fused, bm25_scores.get(&id).copied(), vec_scores.get(&id).copied())
                })
                .collect::<Vec<_>>()
        }
        FusionMode::Weighted { alpha } => {
            let alpha = alpha.clamp(0.0, 1.0);
            let max_bm25 = bm25_scores.values().copied().fold(0.0f32, f32::max).max(1e-6);
            let min_vec = vec_scores.values().copied().fold(f32::INFINITY, f32::min);
            let max_vec = vec_scores.values().copied().fold(f32::NEG_INFINITY, f32::max);
            let vec_span = (max_vec - min_vec).max(1e-6);

            all_docs
                .into_iter()
                .map(|id| {
                    let b = bm25_scores.get(&id).copied();
                    let v = vec_scores.get(&id).copied();
                    let b_norm = b.map(|s| s / max_bm25).unwrap_or(0.0);
                    let v_norm = v.map(|s| (s - min_vec) / vec_span).unwrap_or(0.0);
                    let fused = alpha * v_norm + (1.0 - alpha) * b_norm;
                    (id.0, id.1, fused, b, v)
                })
                .collect::<Vec<_>>()
        }
    };

    out.sort_by(|a, b| {
        b.2.partial_cmp(&a.2)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| (a.0, a.1).cmp(&(b.0, b.1)))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fuse_scores_all_modes() {
        let mut bm25 = HashMap::new();
        let mut vec_s = HashMap::new();

        // Empty
        assert!(fuse_scores(&bm25, &vec_s, FusionMode::Rrf { k: 60.0 }).is_empty());

        bm25.insert((0, 1), 10.0);
        bm25.insert((0, 2), 2.0);
        // BM25-only
        let b_only = fuse_scores(&bm25, &vec_s, FusionMode::Rrf { k: 60.0 });
        assert_eq!(b_only[0].1, 1);
        assert!(b_only[0].3.is_some() && b_only[0].4.is_none());

        vec_s.insert((0, 1), 0.1);
        vec_s.insert((0, 2), 0.99);
        // Vector-only
        let v_only = fuse_scores(&HashMap::new(), &vec_s, FusionMode::Rrf { k: 60.0 });
        assert_eq!(v_only[0].1, 2);
        assert!(v_only[0].3.is_none() && v_only[0].4.is_some());

        // Weighted alpha=0.0 favors BM25 winner (doc 1)
        let w_bm25 = fuse_scores(&bm25, &vec_s, FusionMode::Weighted { alpha: 0.0 });
        assert_eq!(w_bm25[0].1, 1);

        // Weighted alpha=1.0 favors vector winner (doc 2)
        let w_vec = fuse_scores(&bm25, &vec_s, FusionMode::Weighted { alpha: 1.0 });
        assert_eq!(w_vec[0].1, 2);

        // RRF returns both candidates with symmetric rank sums
        let rrf = fuse_scores(&bm25, &vec_s, FusionMode::Rrf { k: 60.0 });
        assert_eq!(rrf.len(), 2);
        assert!((rrf[0].2 - rrf[1].2).abs() < 1e-6);
    }
}
