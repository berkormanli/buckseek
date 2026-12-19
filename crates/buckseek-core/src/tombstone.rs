//! Tombstone binary format (`.tomb`) storing per-segment deleted internal doc IDs
//! (as RoaringBitmaps) plus deleted external document IDs.

use crate::crc::crc32c;
use crate::error::{BuckseekError, Result};
use roaring::RoaringBitmap;
use std::collections::{BTreeMap, BTreeSet};

pub const TOMB_MAGIC: &[u8; 4] = b"BKTB";
pub const TOMB_VERSION: u16 = 1;

#[derive(Debug, Clone, Default)]
pub struct TombstoneSet {
    /// Map from segment ID (16-hex) -> RoaringBitmap of deleted internal doc IDs.
    pub segment_bitmaps: BTreeMap<String, RoaringBitmap>,
    /// Set of deleted external document IDs (authoritative across segments).
    pub deleted_ids: BTreeSet<String>,
}

impl TombstoneSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_doc_deleted(&self, segment_id: &str, doc_id: u32) -> bool {
        self.segment_bitmaps
            .get(segment_id)
            .map(|bm| bm.contains(doc_id))
            .unwrap_or(false)
    }

    pub fn mark_deleted(&mut self, segment_id: &str, doc_id: u32, external_id: &str) -> bool {
        let added = self
            .segment_bitmaps
            .entry(segment_id.to_string())
            .or_default()
            .insert(doc_id);
        self.deleted_ids.insert(external_id.to_string());
        added
    }

    pub fn deleted_count_for_segments(&self, active_seg_ids: &[&str]) -> u64 {
        active_seg_ids
            .iter()
            .filter_map(|id| self.segment_bitmaps.get(*id))
            .map(|bm| bm.len())
            .sum()
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        body.extend_from_slice(TOMB_MAGIC);
        body.extend_from_slice(&TOMB_VERSION.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes()); // reserved
        body.extend_from_slice(&(self.segment_bitmaps.len() as u32).to_le_bytes());

        for (seg_id, bm) in &self.segment_bitmaps {
            let id_bytes = seg_id.as_bytes();
            body.extend_from_slice(&(id_bytes.len() as u16).to_le_bytes());
            body.extend_from_slice(id_bytes);
            let mut bm_bytes = Vec::new();
            bm.serialize_into(&mut bm_bytes)
                .map_err(|e| BuckseekError::InvalidFormat(format!("roaring serialize failed: {e}")))?;
            body.extend_from_slice(&(bm_bytes.len() as u32).to_le_bytes());
            body.extend_from_slice(&bm_bytes);
        }

        body.extend_from_slice(&(self.deleted_ids.len() as u32).to_le_bytes());
        for ext_id in &self.deleted_ids {
            let b = ext_id.as_bytes();
            body.extend_from_slice(&(b.len() as u32).to_le_bytes());
            body.extend_from_slice(b);
        }

        let crc = crc32c(&body);
        body.extend_from_slice(&crc.to_le_bytes());
        Ok(body)
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        if data.len() < 16 {
            return Err(BuckseekError::CorruptBlock("tombstone too short".into()));
        }
        let body = &data[..data.len() - 4];
        let expected_crc = u32::from_le_bytes(data[data.len() - 4..].try_into().unwrap());
        let actual_crc = crc32c(body);
        if actual_crc != expected_crc {
            return Err(BuckseekError::CorruptBlock(format!(
                "tombstone CRC-32C mismatch: expected {expected_crc:#x}, got {actual_crc:#x}"
            )));
        }
        if &body[0..4] != TOMB_MAGIC {
            return Err(BuckseekError::InvalidFormat("bad tombstone magic".into()));
        }
        let version = u16::from_le_bytes(body[4..6].try_into().unwrap());
        if version != TOMB_VERSION {
            return Err(BuckseekError::InvalidFormat(format!(
                "unsupported tombstone version {version}"
            )));
        }
        let mut pos = 8;
        let seg_count = u32::from_le_bytes(body[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let mut segment_bitmaps = BTreeMap::new();
        for _ in 0..seg_count {
            let id_len_end = pos
                .checked_add(2)
                .filter(|&e| e <= body.len())
                .ok_or_else(|| BuckseekError::CorruptBlock("truncated tomb seg id len".into()))?;
            let id_len = u16::from_le_bytes(body[pos..id_len_end].try_into().unwrap()) as usize;
            pos = id_len_end;
            let id_end = pos
                .checked_add(id_len)
                .filter(|&e| e <= body.len())
                .ok_or_else(|| BuckseekError::CorruptBlock("truncated tomb seg id".into()))?;
            let seg_id = std::str::from_utf8(&body[pos..id_end])
                .map_err(|e| BuckseekError::CorruptBlock(format!("bad seg id utf8: {e}")))?
                .to_string();
            pos = id_end;
            let bm_len_end = pos
                .checked_add(4)
                .filter(|&e| e <= body.len())
                .ok_or_else(|| BuckseekError::CorruptBlock("truncated tomb bitmap len".into()))?;
            let bm_len = u32::from_le_bytes(body[pos..bm_len_end].try_into().unwrap()) as usize;
            pos = bm_len_end;
            let bm_end = pos
                .checked_add(bm_len)
                .filter(|&e| e <= body.len())
                .ok_or_else(|| BuckseekError::CorruptBlock("truncated tomb bitmap".into()))?;
            let bm = RoaringBitmap::deserialize_from(&body[pos..bm_end])
                .map_err(|e| BuckseekError::CorruptBlock(format!("bad tomb bitmap: {e}")))?;
            pos = bm_end;
            segment_bitmaps.insert(seg_id, bm);
        }

        let mut deleted_ids = BTreeSet::new();
        if pos + 4 <= body.len() {
            let ext_count = u32::from_le_bytes(body[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            for _ in 0..ext_count {
                let len_end = pos
                    .checked_add(4)
                    .filter(|&e| e <= body.len())
                    .ok_or_else(|| BuckseekError::CorruptBlock("truncated tomb ext id len".into()))?;
                let len = u32::from_le_bytes(body[pos..len_end].try_into().unwrap()) as usize;
                pos = len_end;
                let s_end = pos
                    .checked_add(len)
                    .filter(|&e| e <= body.len())
                    .ok_or_else(|| BuckseekError::CorruptBlock("truncated tomb ext id".into()))?;
                let s = std::str::from_utf8(&body[pos..s_end])
                    .map_err(|e| BuckseekError::CorruptBlock(format!("bad ext id utf8: {e}")))?
                    .to_string();
                pos = s_end;
                deleted_ids.insert(s);
            }
        }

        Ok(Self {
            segment_bitmaps,
            deleted_ids,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tombstone_roundtrip() {
        let mut ts = TombstoneSet::new();
        assert!(ts.mark_deleted("0000000000000001", 5, "doc-5"));
        assert!(!ts.mark_deleted("0000000000000001", 5, "doc-5")); // duplicate returns false
        assert!(ts.mark_deleted("0000000000000001", 42, "doc-42"));
        assert!(ts.is_doc_deleted("0000000000000001", 42));
        assert!(!ts.is_doc_deleted("0000000000000002", 42));
        assert_eq!(ts.deleted_count_for_segments(&["0000000000000001", "0000000000000002"]), 2);

        let bytes = ts.to_bytes().unwrap();
        let dec = TombstoneSet::from_bytes(&bytes).unwrap();
        assert!(dec.is_doc_deleted("0000000000000001", 5));
        assert!(dec.deleted_ids.contains("doc-42"));

        // Corrupt CRC -> ERR_CORRUPT_BLOCK
        let mut bad = bytes.clone();
        bad[0] ^= 0xFF;
        assert_eq!(TombstoneSet::from_bytes(&bad).unwrap_err().code(), "ERR_CORRUPT_BLOCK");

        // Valid CRC but bad magic -> ERR_INVALID_FORMAT
        let mut bad_magic = b"NOPE\x01\x00\x00\x00\x00\x00\x00\x00".to_vec();
        bad_magic.extend_from_slice(&crc32c(&bad_magic).to_le_bytes());
        assert_eq!(TombstoneSet::from_bytes(&bad_magic).unwrap_err().code(), "ERR_INVALID_FORMAT");
    }
}
