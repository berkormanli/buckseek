//! LEB128 varint codec and delta-encoded posting lists.

use crate::error::{BuckseekError, Result};

pub fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

pub fn decode_varint(data: &[u8], pos: &mut usize) -> Result<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        if *pos >= data.len() {
            return Err(BuckseekError::CorruptBlock("truncated varint".into()));
        }
        let byte = data[*pos];
        *pos += 1;
        result |= ((byte & 0x7F) as u64) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 64 {
            return Err(BuckseekError::CorruptBlock("varint overflow".into()));
        }
    }
}

/// Encode sorted `(doc_id, tf)` postings using delta-encoded doc IDs + varint tf.
pub fn encode_postings(postings: &[(u32, u32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(postings.len() * 4 + 4);
    encode_varint(postings.len() as u64, &mut out);
    let mut prev_id = 0u32;
    for &(doc_id, tf) in postings {
        let delta = doc_id.saturating_sub(prev_id);
        encode_varint(delta as u64, &mut out);
        encode_varint(tf as u64, &mut out);
        prev_id = doc_id;
    }
    out
}

pub fn decode_postings(data: &[u8]) -> Result<Vec<(u32, u32)>> {
    let mut pos = 0usize;
    let count = usize::try_from(decode_varint(data, &mut pos)?)
        .map_err(|_| BuckseekError::CorruptBlock("posting count overflow".into()))?;
    let max_possible = data.len().saturating_sub(pos) / 2;
    if count > max_possible {
        return Err(BuckseekError::CorruptBlock("posting count exceeds payload".into()));
    }
    let mut out = Vec::with_capacity(count);
    let mut prev_id = 0u32;
    for _ in 0..count {
        let delta = decode_varint(data, &mut pos)? as u32;
        let tf = decode_varint(data, &mut pos)? as u32;
        let doc_id = prev_id
            .checked_add(delta)
            .ok_or_else(|| BuckseekError::CorruptBlock("posting doc_id overflow".into()))?;
        out.push((doc_id, tf));
        prev_id = doc_id;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_postings_roundtrip() {
        let postings = vec![(0, 1), (3, 4), (4, 2), (1000, 7), (100_005, 1)];
        let enc = encode_postings(&postings);
        let dec = decode_postings(&enc).unwrap();
        assert_eq!(dec, postings);
    }

    #[test]
    fn test_varint_boundaries_and_errors() {
        let values = [0u64, 1, 127, 128, 16_383, 16_384, u32::MAX as u64, u64::MAX];
        let mut buf = Vec::new();
        for &v in &values {
            encode_varint(v, &mut buf);
        }
        let mut pos = 0;
        for &expected in &values {
            assert_eq!(decode_varint(&buf, &mut pos).unwrap(), expected);
        }
        assert_eq!(pos, buf.len());

        // Empty postings round-trip
        assert_eq!(decode_postings(&encode_postings(&[])).unwrap(), Vec::<(u32, u32)>::new());

        // Truncated varint -> ERR_CORRUPT_BLOCK
        let mut p = 0;
        assert_eq!(decode_varint(&[0x80], &mut p).unwrap_err().code(), "ERR_CORRUPT_BLOCK");

        // Overflowing varint (>64-bit shift) -> ERR_CORRUPT_BLOCK
        let overflow = [0x81u8; 11];
        let mut p2 = 0;
        assert_eq!(decode_varint(&overflow, &mut p2).unwrap_err().code(), "ERR_CORRUPT_BLOCK");
    }
}
