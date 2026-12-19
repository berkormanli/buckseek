//! Cross-platform Zstandard codec.
//! Native uses `zstd`; WASM uses `ruzstd` for decoding any valid Zstd frame
//! and an RFC-8878 compliant raw-block Zstd frame writer for encoding.

use crate::error::{BuckseekError, Result};

#[cfg(not(target_arch = "wasm32"))]
pub fn compress_zstd(data: &[u8], level: i32) -> Result<Vec<u8>> {
    zstd::bulk::compress(data, level)
        .map_err(|e| BuckseekError::CorruptBlock(format!("zstd compress failed: {e}")))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn decompress_zstd(data: &[u8], max_output_bytes: usize) -> Result<Vec<u8>> {
    let mut decoder = zstd::stream::read::Decoder::new(data)
        .map_err(|e| BuckseekError::CorruptBlock(format!("zstd decoder init failed: {e}")))?;
    use std::io::Read;
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = decoder
            .read(&mut buf)
            .map_err(|e| BuckseekError::CorruptBlock(format!("zstd decode failed: {e}")))?;
        if n == 0 {
            break;
        }
        if out.len() + n > max_output_bytes {
            return Err(BuckseekError::CorruptBlock(format!(
                "zstd output exceeded limit of {max_output_bytes} bytes"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
pub fn compress_zstd(data: &[u8], _level: i32) -> Result<Vec<u8>> {
    // Emit a valid RFC-8878 Zstd frame using raw uncompressed blocks (max 128 KiB per block).
    const ZSTD_MAGIC: u32 = 0xFD2F_B528;
    const MAX_BLOCK: usize = 128 * 1024;
    let mut out = Vec::with_capacity(data.len() + 16);
    out.extend_from_slice(&ZSTD_MAGIC.to_le_bytes());
    // Frame_Header_Descriptor: Single_Segment_Flag=1 (bit 5), FCS_Field_Size=2 (4 bytes -> bits 7..6 = 0b10)
    // Content_Checksum=0, Dict_ID_Flag=0
    let fhd: u8 = 0b10_1_0_0_0_00;
    out.push(fhd);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());

    if data.is_empty() {
        // Last_Block = 1, Block_Type = 0 (Raw), Block_Size = 0
        let bh: u32 = 1;
        out.extend_from_slice(&bh.to_le_bytes()[..3]);
        return Ok(out);
    }

    let mut offset = 0;
    while offset < data.len() {
        let end = (offset + MAX_BLOCK).min(data.len());
        let chunk = &data[offset..end];
        let is_last = u32::from(end == data.len());
        // Block_Header (24-bit LE): bit 0 = Last_Block, bits 1..2 = Block_Type (0 = raw), bits 3..23 = Block_Size
        let bh: u32 = is_last | ((chunk.len() as u32) << 3);
        out.extend_from_slice(&bh.to_le_bytes()[..3]);
        out.extend_from_slice(chunk);
        offset = end;
    }
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
pub fn decompress_zstd(data: &[u8], max_output_bytes: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut decoder = ruzstd::StreamingDecoder::new(data)
        .map_err(|e| BuckseekError::CorruptBlock(format!("ruzstd init failed: {e}")))?;
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = decoder
            .read(&mut buf)
            .map_err(|e| BuckseekError::CorruptBlock(format!("ruzstd decode failed: {e}")))?;
        if n == 0 {
            break;
        }
        if out.len() + n > max_output_bytes {
            return Err(BuckseekError::CorruptBlock(format!(
                "zstd output exceeded limit of {max_output_bytes} bytes"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_zstd_roundtrip() {
        let input = b"buckseek hybrid search on S3 and R2 ".repeat(100);
        let compressed = compress_zstd(&input, 3).unwrap();
        let restored = decompress_zstd(&compressed, 1024 * 1024).unwrap();
        assert_eq!(restored, input);
    }
}
