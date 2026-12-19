//! `.bidx` segment builder supporting both small-segment flat fast path and IVF clustered packing,
//! with field-scoped BM25F postings and Porter-stemmed term expansion.

use crate::kmeans::{nearest_centroid, recommended_cluster_count, train_kmeans};
use buckseek_core::bidx::{
    write_bidx_full, BidxHeader, BidxWriteResult, DocStoreBlock, StoredDocEntry, BIDX_VERSION,
    FLAG_FLAT_SMALL_SEGMENT,
};
use buckseek_core::cbook::Codebook;
use buckseek_core::error::{BuckseekError, Result};
use buckseek_core::filter::document_filter_keys;
use buckseek_core::fst_dict::field_term_key;
use buckseek_core::quantize::{
    encode_pq8, encode_vector, recommended_pq_subspaces, train_pq8, PqCodebook,
};
use buckseek_core::tokenizer::term_frequencies_for;
use buckseek_core::{Document, FormatConfig, Quantization, DEFAULT_SMALL_SEGMENT_THRESHOLD};
use roaring::RoaringBitmap;
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_DOC_STORE_BLOCK_SIZE: u32 = 64;

pub struct SegmentBuildOptions {
    pub small_segment_threshold: usize,
    pub force_flat: bool,
    pub codebook: Option<Codebook>,
    pub kmeans_seed: u64,
    pub kmeans_iters: usize,
    pub doc_store_block_size: u32,
}

impl Default for SegmentBuildOptions {
    fn default() -> Self {
        Self {
            small_segment_threshold: DEFAULT_SMALL_SEGMENT_THRESHOLD,
            force_flat: false,
            codebook: None,
            kmeans_seed: 0xB0C5_EED1,
            kmeans_iters: 12,
            doc_store_block_size: DEFAULT_DOC_STORE_BLOCK_SIZE,
        }
    }
}

pub struct SegmentBuildOutput {
    pub bidx: BidxWriteResult,
    pub codebook: Option<Codebook>,
    pub doc_count: u32,
}

pub fn build_segment(
    docs: &[Document],
    format: &FormatConfig,
    opts: &SegmentBuildOptions,
) -> Result<SegmentBuildOutput> {
    if docs.is_empty() {
        return Err(BuckseekError::InvalidQuery("cannot build empty segment".into()));
    }
    let dims = format.dimensions;
    let mut vectors_with_ids: Vec<(u32, Vec<f32>)> = Vec::new();
    let mut postings_map: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
    let mut filter_bitmaps: BTreeMap<String, RoaringBitmap> = BTreeMap::new();
    let mut doc_lengths: Vec<u32> = Vec::with_capacity(docs.len());
    let mut total_tokens: u64 = 0;

    // Collect all field names present across the segment for BM25F normalization.
    let mut field_name_set: BTreeSet<String> = BTreeSet::new();
    let mut normalized_doc_fields: Vec<BTreeMap<String, String>> = Vec::with_capacity(docs.len());
    for doc in docs {
        let mut fm = doc.fields.clone().unwrap_or_default();
        if let Some(ref text) = doc.text {
            fm.entry("text".to_string()).or_insert_with(|| text.clone());
        }
        for k in fm.keys() {
            field_name_set.insert(k.clone());
        }
        normalized_doc_fields.push(fm);
    }
    let field_names: Vec<String> = field_name_set.into_iter().collect();
    let mut field_doc_lens: BTreeMap<String, Vec<u32>> = field_names
        .iter()
        .map(|f| (f.clone(), vec![0u32; docs.len()]))
        .collect();
    let mut field_total_tokens: BTreeMap<String, u64> = BTreeMap::new();
    let mut field_non_empty_docs: BTreeMap<String, u64> = BTreeMap::new();

    for (doc_idx, doc) in docs.iter().enumerate() {
        let doc_id = doc_idx as u32;
        if let Some(ref vec) = doc.vector {
            if vec.len() != dims {
                return Err(BuckseekError::DimensionMismatch {
                    expected: dims,
                    got: vec.len(),
                });
            }
            vectors_with_ids.push((doc_id, vec.clone()));
        }

        let mut doc_total_len = 0u32;
        let analyzer = format.effective_analyzer();
        for (field, content) in &normalized_doc_fields[doc_idx] {
            let (tf_map, len) = term_frequencies_for(content, analyzer);
            if let Some(lens) = field_doc_lens.get_mut(field) {
                lens[doc_idx] = len;
            }
            if len > 0 {
                *field_total_tokens.entry(field.clone()).or_insert(0) += len as u64;
                *field_non_empty_docs.entry(field.clone()).or_insert(0) += 1;
            }
            doc_total_len += len;
            for (term, tf) in tf_map {
                let key = field_term_key(field, &term);
                postings_map.entry(key).or_default().push((doc_id, tf));
            }
        }
        doc_lengths.push(doc_total_len);
        total_tokens += doc_total_len as u64;

        if let Some(ref meta) = doc.metadata {
            for fk in document_filter_keys(meta) {
                filter_bitmaps.entry(fk).or_default().insert(doc_id);
            }
        }
    }

    let mut field_avg_lens: BTreeMap<String, f32> = BTreeMap::new();
    for field in &field_names {
        let sum = field_total_tokens.get(field).copied().unwrap_or(0) as f32;
        let cnt = field_non_empty_docs.get(field).copied().unwrap_or(0).max(1) as f32;
        field_avg_lens.insert(field.clone(), (sum / cnt).max(1.0));
    }

    let avg_doc_len = if docs.is_empty() {
        0.0
    } else {
        total_tokens as f32 / docs.len() as f32
    };

    // Train PQ8 codebook if using Product Quantization and vectors are present
    let pq_codebook: Option<PqCodebook> =
        if format.vector_quantization == Quantization::Pq8 && !vectors_with_ids.is_empty() {
            let raw_vecs: Vec<Vec<f32>> = vectors_with_ids.iter().map(|(_, v)| v.clone()).collect();
            let subspaces = recommended_pq_subspaces(dims);
            let k_sub = raw_vecs.len().min(32).max(1);
            Some(train_pq8(&raw_vecs, dims, subspaces, k_sub, 10, opts.kmeans_seed))
        } else {
            None
        };

    let enc_one = |v: &[f32]| -> Vec<u8> {
        if let Some(ref pq) = pq_codebook {
            encode_pq8(v, pq)
        } else {
            encode_vector(v, format.vector_quantization)
        }
    };

    // Determine flat vs IVF clustering
    let use_flat = opts.force_flat
        || vectors_with_ids.is_empty()
        || (opts.codebook.is_none() && docs.len() < opts.small_segment_threshold);

    let (clusters, inline_centroids, used_codebook, flags) = if use_flat {
        let mut flat = Vec::with_capacity(vectors_with_ids.len());
        for (doc_id, vec) in &vectors_with_ids {
            flat.push((*doc_id, enc_one(vec)));
        }
        (vec![flat], Vec::new(), None, FLAG_FLAT_SMALL_SEGMENT)
    } else {
        let cb = match opts.codebook {
            Some(ref existing) if existing.dimensions as usize == dims && !existing.centroids.is_empty() => {
                existing.clone()
            }
            _ => {
                let raw_vecs: Vec<Vec<f32>> = vectors_with_ids.iter().map(|(_, v)| v.clone()).collect();
                let k = recommended_cluster_count(raw_vecs.len());
                train_kmeans(&raw_vecs, dims, k, format.metric, opts.kmeans_iters, opts.kmeans_seed)
            }
        };
        let mut bins: Vec<Vec<(u32, Vec<f32>)>> = vec![Vec::new(); cb.centroids.len()];
        for (doc_id, vec) in &vectors_with_ids {
            let c = nearest_centroid(vec, &cb.centroids, format.metric);
            bins[c].push((*doc_id, vec.clone()));
        }
        let encoded_bins: Vec<Vec<(u32, Vec<u8>)>> = bins
            .into_iter()
            .map(|bin| {
                bin.into_iter()
                    .map(|(id, v)| (id, enc_one(&v)))
                    .collect()
            })
            .collect();
        let inline_c = cb.centroids.clone();
        (encoded_bins, inline_c, Some(cb), 0u16)
    };

    // Pack doc store blocks
    let block_sz = opts.doc_store_block_size.max(1) as usize;
    let mut doc_store_blocks = Vec::new();
    for (chunk_idx, chunk) in docs.chunks(block_sz).enumerate() {
        let stored_docs = chunk
            .iter()
            .map(|d| StoredDocEntry {
                id: d.id.clone(),
                metadata: d.metadata.clone(),
                text: d.text.clone(),
                fields: d.fields.clone(),
            })
            .collect();
        doc_store_blocks.push(DocStoreBlock {
            start_doc_id: (chunk_idx * block_sz) as u32,
            docs: stored_docs,
        });
    }

    let header = BidxHeader {
        version: BIDX_VERSION,
        flags,
        doc_count: docs.len() as u32,
        dimensions: dims as u32,
        avg_doc_len,
        cluster_count: clusters.len() as u32,
        doc_store_block_count: doc_store_blocks.len() as u32,
        metric: format.metric,
        quantization: format.vector_quantization,
    };

    let bidx = write_bidx_full(
        header,
        clusters,
        postings_map,
        filter_bitmaps,
        doc_store_blocks,
        block_sz as u32,
        doc_lengths,
        field_names,
        field_avg_lens,
        field_doc_lens,
        inline_centroids,
        pq_codebook,
    )?;

    Ok(SegmentBuildOutput {
        bidx,
        codebook: used_codebook,
        doc_count: docs.len() as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use buckseek_core::bidx::read_bidx_directory;
    use buckseek_core::Metric;

    #[test]
    fn test_builder_flat_ivf_pq8_and_errors() {
        let fmt = FormatConfig::new(4, Metric::Cosine, Quantization::Sq8);
        assert_eq!(
            build_segment(&[], &fmt, &SegmentBuildOptions::default()).err().unwrap().code(),
            "ERR_INVALID_QUERY"
        );
        let bad_dim = vec![Document {
            id: "d".into(),
            text: None,
            fields: None,
            vector: Some(vec![1.0, 2.0]),
            metadata: None,
        }];
        assert_eq!(
            build_segment(&bad_dim, &fmt, &SegmentBuildOptions::default()).err().unwrap().code(),
            "ERR_DIMENSION_MISMATCH"
        );

        let docs: Vec<Document> = (0..20)
            .map(|i| Document {
                id: format!("d-{i}"),
                text: Some(format!("builder test doc {i}")),
                fields: None,
                vector: Some(vec![i as f32 * 0.1 + 0.1, 0.2, 0.3, 0.4]),
                metadata: None,
            })
            .collect();

        // Flat fast path (< threshold)
        let flat = build_segment(&docs, &fmt, &SegmentBuildOptions { small_segment_threshold: 100, ..Default::default() }).unwrap();
        let (hdr, _, parsed) = read_bidx_directory(&flat.bidx.bytes).unwrap();
        assert!(hdr.is_flat_small());
        assert!(flat.codebook.is_none());
        assert_eq!(parsed.dir.field_names, vec!["text".to_string()]);
        assert!(parsed.term_dict.field_get("text", "builder").is_some());

        // IVF clustered path (>= threshold)
        let ivf = build_segment(&docs, &fmt, &SegmentBuildOptions { small_segment_threshold: 5, ..Default::default() }).unwrap();
        let (hdr2, _, parsed2) = read_bidx_directory(&ivf.bidx.bytes).unwrap();
        assert!(!hdr2.is_flat_small());
        assert!(ivf.codebook.is_some());
        assert!(!parsed2.dir.inline_centroids.is_empty());

        // PQ8 embeds codebook
        let pq_fmt = FormatConfig::new(4, Metric::Cosine, Quantization::Pq8);
        let pq_out = build_segment(&docs, &pq_fmt, &SegmentBuildOptions::default()).unwrap();
        let (_, _, parsed_pq) = read_bidx_directory(&pq_out.bidx.bytes).unwrap();
        assert!(parsed_pq.dir.pq_codebook.is_some());
    }
}
