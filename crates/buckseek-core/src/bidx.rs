//! `.bidx` hybrid binary segment format (v1) per `docs/wire-format-v1.md`.
//!
//! Layout (all integers Little-Endian):
//! - Header (48 bytes): Magic "BKSK", version, flags, doc_count, dims, avg_doc_len,
//!   cluster_count, doc_store_block_count, metric, quantization, reserved[18]
//! - Section 1: Vector Cluster Blocks (each CRC-32C suffixed)
//! - Section 2: BM25 Inverted Posting Blocks (varint delta + zstd + CRC-32C)
//! - Section 3: Metadata Filter Bitmaps (RoaringBitmap + CRC-32C)
//! - Section 4: Doc Store Blocks (zstd JSON batches + CRC-32C)
//! - Section 5: Compact Directory (FST term dict + range tables + doc lengths + CRC-32C)
//! - Centroids Payload (optional inline IVF centroids for 1-RTT cold reads)
//! - Trailer (32 bytes at EOF-32..EOF):
//!   dir_offset (u64), dir_len (u32), dir_crc32 (u32),
//!   centroids_offset (u64), centroids_len (u32), magic_end "KSKB"

use crate::compress::{compress_zstd, decompress_zstd};
use crate::crc::crc32c;
use crate::error::{BuckseekError, Result};
use crate::fst_dict::{build_fst, TermDict};
use crate::quantize::PqCodebook;
use crate::types::{MetadataMap, Metric, Quantization};
use crate::varint::{decode_postings, encode_postings};
use roaring::RoaringBitmap;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const BIDX_MAGIC: &[u8; 4] = b"BKSK";
pub const BIDX_MAGIC_END: &[u8; 4] = b"KSKB";
pub const MIN_SUPPORTED_BIDX_VERSION: u16 = 1;
pub const BIDX_VERSION: u16 = 2;
pub const BIDX_HEADER_SIZE: usize = 48;
pub const BIDX_TRAILER_SIZE: usize = 32;
pub const FLAG_FLAT_SMALL_SEGMENT: u16 = 1;

const MAX_DECOMPRESS_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BidxHeader {
    pub version: u16,
    pub flags: u16,
    pub doc_count: u32,
    pub dimensions: u32,
    pub avg_doc_len: f32,
    pub cluster_count: u32,
    pub doc_store_block_count: u32,
    pub metric: Metric,
    pub quantization: Quantization,
}

impl BidxHeader {
    pub fn to_bytes(&self) -> [u8; BIDX_HEADER_SIZE] {
        let mut buf = [0u8; BIDX_HEADER_SIZE];
        buf[0..4].copy_from_slice(BIDX_MAGIC);
        buf[4..6].copy_from_slice(&self.version.to_le_bytes());
        buf[6..8].copy_from_slice(&self.flags.to_le_bytes());
        buf[8..12].copy_from_slice(&self.doc_count.to_le_bytes());
        buf[12..16].copy_from_slice(&self.dimensions.to_le_bytes());
        buf[16..20].copy_from_slice(&self.avg_doc_len.to_le_bytes());
        buf[20..24].copy_from_slice(&self.cluster_count.to_le_bytes());
        buf[24..28].copy_from_slice(&self.doc_store_block_count.to_le_bytes());
        buf[28] = self.metric.to_u8();
        buf[29] = self.quantization.to_u8();
        buf
    }

    pub fn from_bytes(buf: &[u8]) -> Result<Self> {
        if buf.len() < BIDX_HEADER_SIZE {
            return Err(BuckseekError::CorruptBlock("bidx header too short".into()));
        }
        if &buf[0..4] != BIDX_MAGIC {
            return Err(BuckseekError::InvalidFormat("bad bidx header magic".into()));
        }
        let version = u16::from_le_bytes(buf[4..6].try_into().unwrap());
        if !(MIN_SUPPORTED_BIDX_VERSION..=BIDX_VERSION).contains(&version) {
            return Err(BuckseekError::InvalidFormat(format!(
                "unsupported bidx version {version}"
            )));
        }
        let flags = u16::from_le_bytes(buf[6..8].try_into().unwrap());
        let doc_count = u32::from_le_bytes(buf[8..12].try_into().unwrap());
        let dimensions = u32::from_le_bytes(buf[12..16].try_into().unwrap());
        let avg_doc_len = f32::from_le_bytes(buf[16..20].try_into().unwrap());
        let cluster_count = u32::from_le_bytes(buf[20..24].try_into().unwrap());
        let doc_store_block_count = u32::from_le_bytes(buf[24..28].try_into().unwrap());
        let metric = Metric::from_u8(buf[28])
            .ok_or_else(|| BuckseekError::InvalidFormat("invalid metric byte".into()))?;
        let quantization = Quantization::from_u8(buf[29])
            .ok_or_else(|| BuckseekError::InvalidFormat("invalid quantization byte".into()))?;
        Ok(Self {
            version,
            flags,
            doc_count,
            dimensions,
            avg_doc_len,
            cluster_count,
            doc_store_block_count,
            metric,
            quantization,
        })
    }

    pub fn is_flat_small(&self) -> bool {
        (self.flags & FLAG_FLAT_SMALL_SEGMENT) != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BidxTrailer {
    pub dir_offset: u64,
    pub dir_len: u32,
    pub dir_crc32: u32,
    pub centroids_offset: u64,
    pub centroids_len: u32,
}

impl BidxTrailer {
    pub fn to_bytes(&self) -> [u8; BIDX_TRAILER_SIZE] {
        let mut buf = [0u8; BIDX_TRAILER_SIZE];
        buf[0..8].copy_from_slice(&self.dir_offset.to_le_bytes());
        buf[8..12].copy_from_slice(&self.dir_len.to_le_bytes());
        buf[12..16].copy_from_slice(&self.dir_crc32.to_le_bytes());
        buf[16..24].copy_from_slice(&self.centroids_offset.to_le_bytes());
        buf[24..28].copy_from_slice(&self.centroids_len.to_le_bytes());
        buf[28..32].copy_from_slice(BIDX_MAGIC_END);
        buf
    }

    pub fn from_bytes(buf: &[u8]) -> Result<Self> {
        if buf.len() < BIDX_TRAILER_SIZE {
            return Err(BuckseekError::CorruptBlock("bidx trailer too short".into()));
        }
        let t = &buf[buf.len() - BIDX_TRAILER_SIZE..];
        if &t[28..32] != BIDX_MAGIC_END {
            return Err(BuckseekError::CorruptBlock("bad bidx trailer magic".into()));
        }
        Ok(Self {
            dir_offset: u64::from_le_bytes(t[0..8].try_into().unwrap()),
            dir_len: u32::from_le_bytes(t[8..12].try_into().unwrap()),
            dir_crc32: u32::from_le_bytes(t[12..16].try_into().unwrap()),
            centroids_offset: u64::from_le_bytes(t[16..24].try_into().unwrap()),
            centroids_len: u32::from_le_bytes(t[24..28].try_into().unwrap()),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ByteRangeEntry {
    pub offset: u64,
    pub len: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostingRangeEntry {
    pub offset: u64,
    pub len: u32,
    pub df: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredDocEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MetadataMap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocStoreBlock {
    pub start_doc_id: u32,
    pub docs: Vec<StoredDocEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BidxDirectory {
    pub header: SerializableHeader,
    pub fst_bytes: Vec<u8>,
    pub posting_entries: Vec<PostingRangeEntry>,
    pub cluster_entries: Vec<ByteRangeEntry>,
    pub filter_entries: BTreeMap<String, ByteRangeEntry>,
    pub doc_store_entries: Vec<ByteRangeEntry>,
    pub doc_store_block_size: u32,
    pub doc_lengths: Vec<u32>,
    /// Field names indexed with field-scoped keys (`"{field}\0{term}"`) for BM25F.
    #[serde(default)]
    pub field_names: Vec<String>,
    /// Per-field average document lengths (in surface tokens) for BM25F normalization.
    #[serde(default)]
    pub field_avg_lens: BTreeMap<String, f32>,
    /// Per-field document lengths indexed by internal `doc_id`.
    #[serde(default)]
    pub field_doc_lens: BTreeMap<String, Vec<u32>>,
    /// Optional inline centroids so a single `dir_offset..EOF` Range GET loads both
    /// the directory and the IVF centroids in 1 RTT.
    #[serde(default)]
    pub inline_centroids: Vec<Vec<f32>>,
    /// Optional Product Quantization (PQ8) codebook for ADC lookup scoring.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_codebook: Option<PqCodebook>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerializableHeader {
    pub version: u16,
    pub flags: u16,
    pub doc_count: u32,
    pub dimensions: u32,
    pub avg_doc_len: f32,
    pub cluster_count: u32,
    pub doc_store_block_count: u32,
    pub metric: Metric,
    pub quantization: Quantization,
}

impl From<BidxHeader> for SerializableHeader {
    fn from(h: BidxHeader) -> Self {
        Self {
            version: h.version,
            flags: h.flags,
            doc_count: h.doc_count,
            dimensions: h.dimensions,
            avg_doc_len: h.avg_doc_len,
            cluster_count: h.cluster_count,
            doc_store_block_count: h.doc_store_block_count,
            metric: h.metric,
            quantization: h.quantization,
        }
    }
}

impl From<&SerializableHeader> for BidxHeader {
    fn from(h: &SerializableHeader) -> Self {
        Self {
            version: h.version,
            flags: h.flags,
            doc_count: h.doc_count,
            dimensions: h.dimensions,
            avg_doc_len: h.avg_doc_len,
            cluster_count: h.cluster_count,
            doc_store_block_count: h.doc_store_block_count,
            metric: h.metric,
            quantization: h.quantization,
        }
    }
}

#[derive(Debug)]
pub struct ParsedDirectory {
    pub dir: BidxDirectory,
    pub term_dict: TermDict,
}

impl ParsedDirectory {
    pub fn from_dir_bytes(bytes: &[u8], expected_crc: u32) -> Result<Self> {
        let actual_crc = crc32c(bytes);
        if actual_crc != expected_crc {
            return Err(BuckseekError::CorruptBlock(format!(
                "directory CRC-32C mismatch: expected {expected_crc:#x}, got {actual_crc:#x}"
            )));
        }
        let dir: BidxDirectory = serde_json::from_slice(bytes)
            .map_err(|e| BuckseekError::CorruptBlock(format!("invalid directory json: {e}")))?;
        let term_dict = TermDict::from_bytes(dir.fst_bytes.clone())?;
        Ok(Self { dir, term_dict })
    }
}

/// Append CRC-32C trailer (4 bytes LE) to a block payload.
pub fn seal_block(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 4);
    out.extend_from_slice(payload);
    out.extend_from_slice(&crc32c(payload).to_le_bytes());
    out
}

/// Verify and strip CRC-32C trailer (4 bytes LE) from a fetched block.
pub fn verify_block<'a>(block: &'a [u8], label: &str) -> Result<&'a [u8]> {
    if block.len() < 4 {
        return Err(BuckseekError::CorruptBlock(format!("{label}: block shorter than 4B CRC")));
    }
    let payload = &block[..block.len() - 4];
    let expected = u32::from_le_bytes(block[block.len() - 4..].try_into().unwrap());
    let actual = crc32c(payload);
    if actual != expected {
        return Err(BuckseekError::CorruptBlock(format!(
            "{label}: CRC-32C mismatch (expected {expected:#x}, got {actual:#x})"
        )));
    }
    Ok(payload)
}

/// Vector cluster block entry: `(doc_id: u32, encoded_vector_bytes)`.
pub fn encode_cluster_block(entries: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(4 + entries.len() * 16);
    payload.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for (doc_id, enc) in entries {
        payload.extend_from_slice(&doc_id.to_le_bytes());
        payload.extend_from_slice(&(enc.len() as u32).to_le_bytes());
        payload.extend_from_slice(enc);
    }
    seal_block(&payload)
}

pub fn decode_cluster_block(block: &[u8]) -> Result<Vec<(u32, Vec<u8>)>> {
    let payload = verify_block(block, "cluster_block")?;
    if payload.len() < 4 {
        return Err(BuckseekError::CorruptBlock("cluster block too short".into()));
    }
    let count = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
    let max_possible = (payload.len() - 4) / 8;
    if count > max_possible {
        return Err(BuckseekError::CorruptBlock("cluster block entry count exceeds payload".into()));
    }
    let mut pos = 4;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if pos + 8 > payload.len() {
            return Err(BuckseekError::CorruptBlock("truncated cluster entry header".into()));
        }
        let doc_id = u32::from_le_bytes(payload[pos..pos + 4].try_into().unwrap());
        let vec_len = u32::from_le_bytes(payload[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        if pos + vec_len > payload.len() {
            return Err(BuckseekError::CorruptBlock("truncated cluster vector bytes".into()));
        }
        out.push((doc_id, payload[pos..pos + vec_len].to_vec()));
        pos += vec_len;
    }
    Ok(out)
}

pub fn encode_posting_block(postings: &[(u32, u32)]) -> Result<Vec<u8>> {
    let raw = encode_postings(postings);
    let compressed = compress_zstd(&raw, 1)?;
    Ok(seal_block(&compressed))
}

pub fn decode_posting_block(block: &[u8]) -> Result<Vec<(u32, u32)>> {
    let payload = verify_block(block, "posting_block")?;
    let raw = decompress_zstd(payload, MAX_DECOMPRESS_BYTES)?;
    decode_postings(&raw)
}

pub fn encode_bitmap_block(bitmap: &RoaringBitmap) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    bitmap
        .serialize_into(&mut raw)
        .map_err(|e| BuckseekError::InvalidFormat(format!("roaring serialize failed: {e}")))?;
    Ok(seal_block(&raw))
}

pub fn decode_bitmap_block(block: &[u8]) -> Result<RoaringBitmap> {
    let payload = verify_block(block, "bitmap_block")?;
    RoaringBitmap::deserialize_from(payload)
        .map_err(|e| BuckseekError::CorruptBlock(format!("roaring deserialize failed: {e}")))
}

pub fn encode_doc_store_block(block: &DocStoreBlock) -> Result<Vec<u8>> {
    let raw = serde_json::to_vec(block)
        .map_err(|e| BuckseekError::InvalidFormat(format!("doc store encode failed: {e}")))?;
    let compressed = compress_zstd(&raw, 3)?;
    Ok(seal_block(&compressed))
}

pub fn decode_doc_store_block(block: &[u8]) -> Result<DocStoreBlock> {
    let payload = verify_block(block, "doc_store_block")?;
    let raw = decompress_zstd(payload, MAX_DECOMPRESS_BYTES)?;
    serde_json::from_slice(&raw)
        .map_err(|e| BuckseekError::CorruptBlock(format!("doc store json decode failed: {e}")))
}

pub struct BidxWriteResult {
    pub bytes: Vec<u8>,
    pub dir_offset: u64,
    pub dir_len: u32,
}

/// Assemble a complete `.bidx` segment from prepared sections.
#[allow(clippy::too_many_arguments)]
pub fn write_bidx(
    header: BidxHeader,
    clusters: Vec<Vec<(u32, Vec<u8>)>>,
    postings_map: BTreeMap<String, Vec<(u32, u32)>>,
    filter_bitmaps: BTreeMap<String, RoaringBitmap>,
    doc_store_blocks: Vec<DocStoreBlock>,
    doc_store_block_size: u32,
    doc_lengths: Vec<u32>,
    inline_centroids: Vec<Vec<f32>>,
) -> Result<BidxWriteResult> {
    write_bidx_with_pq(
        header,
        clusters,
        postings_map,
        filter_bitmaps,
        doc_store_blocks,
        doc_store_block_size,
        doc_lengths,
        inline_centroids,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn write_bidx_with_pq(
    header: BidxHeader,
    clusters: Vec<Vec<(u32, Vec<u8>)>>,
    postings_map: BTreeMap<String, Vec<(u32, u32)>>,
    filter_bitmaps: BTreeMap<String, RoaringBitmap>,
    doc_store_blocks: Vec<DocStoreBlock>,
    doc_store_block_size: u32,
    doc_lengths: Vec<u32>,
    inline_centroids: Vec<Vec<f32>>,
    pq_codebook: Option<PqCodebook>,
) -> Result<BidxWriteResult> {
    write_bidx_full(
        header,
        clusters,
        postings_map,
        filter_bitmaps,
        doc_store_blocks,
        doc_store_block_size,
        doc_lengths,
        Vec::new(),
        BTreeMap::new(),
        BTreeMap::new(),
        inline_centroids,
        pq_codebook,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn write_bidx_full(
    header: BidxHeader,
    clusters: Vec<Vec<(u32, Vec<u8>)>>,
    postings_map: BTreeMap<String, Vec<(u32, u32)>>,
    filter_bitmaps: BTreeMap<String, RoaringBitmap>,
    doc_store_blocks: Vec<DocStoreBlock>,
    doc_store_block_size: u32,
    doc_lengths: Vec<u32>,
    field_names: Vec<String>,
    field_avg_lens: BTreeMap<String, f32>,
    field_doc_lens: BTreeMap<String, Vec<u32>>,
    inline_centroids: Vec<Vec<f32>>,
    pq_codebook: Option<PqCodebook>,
) -> Result<BidxWriteResult> {
    let mut out = Vec::new();
    out.extend_from_slice(&header.to_bytes());

    // Section 1: Vector Cluster Blocks
    let mut cluster_entries = Vec::with_capacity(clusters.len());
    for cluster in &clusters {
        let offset = out.len() as u64;
        let block = encode_cluster_block(cluster);
        out.extend_from_slice(&block);
        cluster_entries.push(ByteRangeEntry {
            offset,
            len: block.len() as u32,
        });
    }

    // Section 2: BM25 Inverted Posting Blocks
    let mut sorted_terms = Vec::with_capacity(postings_map.len());
    let mut posting_entries = Vec::with_capacity(postings_map.len());
    for (term, mut postings) in postings_map {
        postings.sort_by_key(|(id, _)| *id);
        let offset = out.len() as u64;
        let block = encode_posting_block(&postings)?;
        out.extend_from_slice(&block);
        posting_entries.push(PostingRangeEntry {
            offset,
            len: block.len() as u32,
            df: postings.len() as u32,
        });
        sorted_terms.push(term);
    }
    let fst_bytes = build_fst(&sorted_terms)?;

    // Section 3: Metadata Filter Bitmaps
    let mut filter_entries = BTreeMap::new();
    for (key, bm) in &filter_bitmaps {
        let offset = out.len() as u64;
        let block = encode_bitmap_block(bm)?;
        out.extend_from_slice(&block);
        filter_entries.insert(
            key.clone(),
            ByteRangeEntry {
                offset,
                len: block.len() as u32,
            },
        );
    }

    // Section 4: Doc Store Blocks
    let mut doc_store_entries = Vec::with_capacity(doc_store_blocks.len());
    for block_data in &doc_store_blocks {
        let offset = out.len() as u64;
        let block = encode_doc_store_block(block_data)?;
        out.extend_from_slice(&block);
        doc_store_entries.push(ByteRangeEntry {
            offset,
            len: block.len() as u32,
        });
    }

    // Section 5: Compact Directory
    let centroids_offset = out.len() as u64;
    let mut centroids_bytes = Vec::new();
    for c in &inline_centroids {
        for &x in c {
            centroids_bytes.extend_from_slice(&x.to_le_bytes());
        }
    }
    let centroids_len = centroids_bytes.len() as u32;
    out.extend_from_slice(&centroids_bytes);

    let dir = BidxDirectory {
        header: header.into(),
        fst_bytes,
        posting_entries,
        cluster_entries,
        filter_entries,
        doc_store_entries,
        doc_store_block_size,
        doc_lengths,
        field_names,
        field_avg_lens,
        field_doc_lens,
        inline_centroids,
        pq_codebook,
    };
    let dir_bytes = serde_json::to_vec(&dir)
        .map_err(|e| BuckseekError::InvalidFormat(format!("directory encode failed: {e}")))?;
    let dir_offset = out.len() as u64;
    let dir_len = dir_bytes.len() as u32;
    let dir_crc32 = crc32c(&dir_bytes);
    out.extend_from_slice(&dir_bytes);

    // Trailer (32 bytes at EOF-32..EOF)
    let trailer = BidxTrailer {
        dir_offset,
        dir_len,
        dir_crc32,
        centroids_offset,
        centroids_len,
    };
    out.extend_from_slice(&trailer.to_bytes());

    Ok(BidxWriteResult {
        bytes: out,
        dir_offset,
        dir_len,
    })
}

/// Read the directory directly from a complete `.bidx` buffer (for compaction & tests).
pub fn read_bidx_directory(bytes: &[u8]) -> Result<(BidxHeader, BidxTrailer, ParsedDirectory)> {
    if bytes.len() < BIDX_HEADER_SIZE + BIDX_TRAILER_SIZE {
        return Err(BuckseekError::CorruptBlock("bidx file too short".into()));
    }
    let header = BidxHeader::from_bytes(&bytes[..BIDX_HEADER_SIZE])?;
    let trailer = BidxTrailer::from_bytes(bytes)?;
    let start = usize::try_from(trailer.dir_offset)
        .map_err(|_| BuckseekError::CorruptBlock("bidx directory offset overflow".into()))?;
    let end = start
        .checked_add(trailer.dir_len as usize)
        .ok_or_else(|| BuckseekError::CorruptBlock("bidx directory length overflow".into()))?;
    if end > bytes.len() - BIDX_TRAILER_SIZE {
        return Err(BuckseekError::CorruptBlock("bidx directory offset out of bounds".into()));
    }
    let parsed = ParsedDirectory::from_dir_bytes(&bytes[start..end], trailer.dir_crc32)?;
    Ok((header, trailer, parsed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quantize::encode_sq8;
    use serde_json::json;

    #[test]
    fn test_bidx_roundtrip_and_corruption_detection() {
        let header = BidxHeader {
            version: BIDX_VERSION,
            flags: FLAG_FLAT_SMALL_SEGMENT,
            doc_count: 2,
            dimensions: 4,
            avg_doc_len: 3.0,
            cluster_count: 1,
            doc_store_block_count: 1,
            metric: Metric::Cosine,
            quantization: Quantization::Sq8,
        };
        let clusters = vec![vec![
            (0, encode_sq8(&[1.0, 0.0, 0.0, 0.0])),
            (1, encode_sq8(&[0.0, 1.0, 0.0, 0.0])),
        ]];
        let mut postings = BTreeMap::new();
        postings.insert("rust".into(), vec![(0, 2), (1, 1)]);
        postings.insert("wasm".into(), vec![(1, 1)]);

        let mut filters = BTreeMap::new();
        let mut bm = RoaringBitmap::new();
        bm.insert(0);
        filters.insert("cat=s:core".into(), bm);

        let mut meta0 = MetadataMap::new();
        meta0.insert("cat".into(), json!("core"));
        let doc_blocks = vec![DocStoreBlock {
            start_doc_id: 0,
            docs: vec![
                StoredDocEntry {
                    id: "d0".into(),
                    metadata: Some(meta0),
                    text: Some("rust rust engine".into()),
                    fields: None,
                },
                StoredDocEntry {
                    id: "d1".into(),
                    metadata: None,
                    text: Some("rust wasm".into()),
                    fields: None,
                },
            ],
        }];

        let res = write_bidx(
            header,
            clusters,
            postings,
            filters,
            doc_blocks,
            64,
            vec![3, 2],
            vec![vec![0.5, 0.5, 0.0, 0.0]],
        )
        .unwrap();

        let (hdr, _tr, parsed) = read_bidx_directory(&res.bytes).unwrap();
        assert_eq!(hdr.doc_count, 2);
        assert!(hdr.is_flat_small());

        let rust_idx = parsed.term_dict.get("rust").unwrap();
        let pe = &parsed.dir.posting_entries[rust_idx];
        let p_bytes = &res.bytes[pe.offset as usize..(pe.offset + pe.len as u64) as usize];
        let plist = decode_posting_block(p_bytes).unwrap();
        assert_eq!(plist, vec![(0, 2), (1, 1)]);

        // Corrupt a byte inside the posting block -> ERR_CORRUPT_BLOCK
        let mut bad = p_bytes.to_vec();
        bad[0] ^= 0x55;
        assert_eq!(decode_posting_block(&bad).unwrap_err().code(), "ERR_CORRUPT_BLOCK");

        // Corrupt a byte inside the directory -> ERR_CORRUPT_BLOCK
        let mut bad_file = res.bytes.clone();
        bad_file[res.dir_offset as usize + 2] ^= 0xAA;
        assert_eq!(read_bidx_directory(&bad_file).unwrap_err().code(), "ERR_CORRUPT_BLOCK");

        // Bad header magic -> ERR_INVALID_FORMAT
        let mut bad_hdr = [0u8; BIDX_HEADER_SIZE];
        bad_hdr[0..4].copy_from_slice(b"NOPE");
        assert_eq!(BidxHeader::from_bytes(&bad_hdr).unwrap_err().code(), "ERR_INVALID_FORMAT");

        // Unsupported version -> ERR_INVALID_FORMAT
        let mut bad_ver = header.to_bytes();
        bad_ver[4..6].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(BidxHeader::from_bytes(&bad_ver).unwrap_err().code(), "ERR_INVALID_FORMAT");

        // Bad trailer magic -> ERR_CORRUPT_BLOCK
        let mut bad_tr = res.bytes.clone();
        let last = bad_tr.len() - 1;
        bad_tr[last] ^= 0x01;
        assert_eq!(BidxTrailer::from_bytes(&bad_tr).unwrap_err().code(), "ERR_CORRUPT_BLOCK");

        // Corrupt cluster / bitmap / doc-store blocks -> ERR_CORRUPT_BLOCK
        let mut bad_cluster = encode_cluster_block(&[(0, vec![1, 2, 3])]);
        bad_cluster[0] ^= 0xFF;
        assert_eq!(decode_cluster_block(&bad_cluster).unwrap_err().code(), "ERR_CORRUPT_BLOCK");

        let mut bad_bm = encode_bitmap_block(&RoaringBitmap::new()).unwrap();
        bad_bm[0] ^= 0xFF;
        assert_eq!(decode_bitmap_block(&bad_bm).unwrap_err().code(), "ERR_CORRUPT_BLOCK");

        let mut bad_ds = encode_doc_store_block(&DocStoreBlock { start_doc_id: 0, docs: vec![] }).unwrap();
        bad_ds[0] ^= 0xFF;
        assert_eq!(decode_doc_store_block(&bad_ds).unwrap_err().code(), "ERR_CORRUPT_BLOCK");
    }

    #[test]
    fn test_bidx_pq8_codebook_roundtrip() {
        use crate::quantize::{encode_pq8, train_pq8};
        let vecs = vec![vec![1.0, 0.0, 0.0, 0.0], vec![0.0, 1.0, 0.0, 0.0]];
        let pq = train_pq8(&vecs, 4, 2, 2, 5, 7);
        let header = BidxHeader {
            version: BIDX_VERSION,
            flags: FLAG_FLAT_SMALL_SEGMENT,
            doc_count: 2,
            dimensions: 4,
            avg_doc_len: 1.0,
            cluster_count: 1,
            doc_store_block_count: 1,
            metric: Metric::Cosine,
            quantization: Quantization::Pq8,
        };
        let clusters = vec![vec![(0, encode_pq8(&vecs[0], &pq)), (1, encode_pq8(&vecs[1], &pq))]];
        let res = write_bidx_with_pq(
            header,
            clusters,
            BTreeMap::new(),
            BTreeMap::new(),
            vec![DocStoreBlock { start_doc_id: 0, docs: vec![] }],
            16,
            vec![1, 1],
            vec![],
            Some(pq.clone()),
        )
        .unwrap();
        let (_h, _t, parsed) = read_bidx_directory(&res.bytes).unwrap();
        let loaded_pq = parsed.dir.pq_codebook.expect("expected embedded pq_codebook");
        assert_eq!(loaded_pq.subspaces, pq.subspaces);
        assert_eq!(loaded_pq.dimensions, 4);
    }
}
