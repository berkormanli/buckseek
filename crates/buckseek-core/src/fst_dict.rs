//! FST term dictionary mapping normalized terms to posting entry indices.

use crate::error::{BuckseekError, Result};
use fst::{Map, MapBuilder};

pub fn build_fst(sorted_terms: &[String]) -> Result<Vec<u8>> {
    let mut builder = MapBuilder::memory();
    for (idx, term) in sorted_terms.iter().enumerate() {
        builder
            .insert(term.as_bytes(), idx as u64)
            .map_err(|e| BuckseekError::InvalidFormat(format!("fst insert failed: {e}")))?;
    }
    builder
        .into_inner()
        .map_err(|e| BuckseekError::InvalidFormat(format!("fst finalize failed: {e}")))
}

#[derive(Debug)]
pub struct TermDict {
    map: Map<Vec<u8>>,
}

impl TermDict {
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let map = Map::new(bytes)
            .map_err(|e| BuckseekError::CorruptBlock(format!("invalid fst dict: {e}")))?;
        Ok(Self { map })
    }

    pub fn get(&self, term: &str) -> Option<usize> {
        self.map.get(term.as_bytes()).map(|v| v as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fst_dict_roundtrip_and_errors() {
        let terms = vec![
            "alpha".to_string(),
            "buckseek".to_string(),
            "café".to_string(),
            "r2".to_string(),
            "rust".to_string(),
        ];
        let bytes = build_fst(&terms).unwrap();
        let dict = TermDict::from_bytes(bytes).unwrap();
        for (i, t) in terms.iter().enumerate() {
            assert_eq!(dict.get(t), Some(i));
        }
        assert_eq!(dict.get("missing"), None);
        assert_eq!(dict.get("ru"), None);

        // Empty FST
        let empty = TermDict::from_bytes(build_fst(&[]).unwrap()).unwrap();
        assert_eq!(empty.get("anything"), None);

        // Unsorted input rejected
        assert_eq!(
            build_fst(&["zeta".into(), "alpha".into()]).unwrap_err().code(),
            "ERR_INVALID_FORMAT"
        );

        // Corrupt bytes -> ERR_CORRUPT_BLOCK
        assert_eq!(
            TermDict::from_bytes(vec![0xFF, 0x00, 0xAA]).unwrap_err().code(),
            "ERR_CORRUPT_BLOCK"
        );
    }
}
