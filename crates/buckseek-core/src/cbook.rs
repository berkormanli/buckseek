//! Codebook binary format (`.cbook`) storing trained IVF centroids.

use crate::crc::crc32c;
use crate::error::{BuckseekError, Result};
use crate::types::Metric;

pub const CBOOK_MAGIC: &[u8; 4] = b"BKCB";
pub const CBOOK_VERSION: u16 = 1;

#[derive(Debug, Clone)]
pub struct Codebook {
    pub dimensions: u32,
    pub metric: Metric,
    pub centroids: Vec<Vec<f32>>,
}

impl Codebook {
    pub fn to_bytes(&self) -> Vec<u8> {
        let dims = self.dimensions as usize;
        let mut body = Vec::with_capacity(16 + self.centroids.len() * dims * 4);
        body.extend_from_slice(CBOOK_MAGIC);
        body.extend_from_slice(&CBOOK_VERSION.to_le_bytes());
        body.push(self.metric.to_u8());
        body.push(0); // reserved
        body.extend_from_slice(&self.dimensions.to_le_bytes());
        body.extend_from_slice(&(self.centroids.len() as u32).to_le_bytes());
        for c in &self.centroids {
            for &x in c {
                body.extend_from_slice(&x.to_le_bytes());
            }
        }
        let crc = crc32c(&body);
        body.extend_from_slice(&crc.to_le_bytes());
        body
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        if data.len() < 20 {
            return Err(BuckseekError::CorruptBlock("cbook too short".into()));
        }
        let body = &data[..data.len() - 4];
        let expected_crc = u32::from_le_bytes(data[data.len() - 4..].try_into().unwrap());
        let actual_crc = crc32c(body);
        if actual_crc != expected_crc {
            return Err(BuckseekError::CorruptBlock(format!(
                "cbook CRC-32C mismatch: expected {expected_crc:#x}, got {actual_crc:#x}"
            )));
        }
        if &body[0..4] != CBOOK_MAGIC {
            return Err(BuckseekError::InvalidFormat("bad cbook magic".into()));
        }
        let version = u16::from_le_bytes(body[4..6].try_into().unwrap());
        if version != CBOOK_VERSION {
            return Err(BuckseekError::InvalidFormat(format!(
                "unsupported cbook version {version}"
            )));
        }
        let metric = Metric::from_u8(body[6])
            .ok_or_else(|| BuckseekError::InvalidFormat("invalid cbook metric".into()))?;
        let dimensions = u32::from_le_bytes(body[8..12].try_into().unwrap());
        let count = u32::from_le_bytes(body[12..16].try_into().unwrap()) as usize;
        let expected_bytes = count
            .checked_mul(dimensions as usize)
            .and_then(|v| v.checked_mul(4))
            .and_then(|v| v.checked_add(16))
            .ok_or_else(|| BuckseekError::CorruptBlock("cbook size overflow".into()))?;
        if body.len() != expected_bytes {
            return Err(BuckseekError::CorruptBlock("cbook centroid payload size mismatch".into()));
        }
        let mut centroids = Vec::with_capacity(count);
        let mut pos = 16;
        for _ in 0..count {
            let mut c = Vec::with_capacity(dimensions as usize);
            for _ in 0..dimensions {
                let v = f32::from_le_bytes(body[pos..pos + 4].try_into().unwrap());
                c.push(v);
                pos += 4;
            }
            centroids.push(c);
        }
        Ok(Self {
            dimensions,
            metric,
            centroids,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cbook_roundtrip_and_crc() {
        let cb = Codebook {
            dimensions: 4,
            metric: Metric::Cosine,
            centroids: vec![vec![1.0, 0.0, 0.0, 0.0], vec![0.0, 1.0, 0.0, 0.0]],
        };
        let bytes = cb.to_bytes();
        let dec = Codebook::from_bytes(&bytes).unwrap();
        assert_eq!(dec.centroids, cb.centroids);
        assert_eq!(dec.metric, Metric::Cosine);

        let mut corrupted = bytes.clone();
        corrupted[18] ^= 0xFF;
        assert_eq!(Codebook::from_bytes(&corrupted).unwrap_err().code(), "ERR_CORRUPT_BLOCK");
    }
}
