//! FST term dictionary mapping normalized (and optional field-scoped `"{field}\0{term}"`)
//! terms to posting entry indices, with prefix and Damerau-Levenshtein fuzzy lookup.

use crate::error::{BuckseekError, Result};
use crate::tokenizer::damerau_levenshtein;
use fst::{IntoStreamer, Map, MapBuilder, Streamer};

/// Format a field-scoped FST term key (`"{field}\0{term}"`).
#[inline]
pub fn field_term_key(field: &str, term: &str) -> String {
    let mut s = String::with_capacity(field.len() + 1 + term.len());
    s.push_str(field);
    s.push('\0');
    s.push_str(term);
    s
}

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

    /// Exact lookup scoped to a field (`"{field}\0{term}"`).
    pub fn field_get(&self, field: &str, term: &str) -> Option<usize> {
        self.get(&field_term_key(field, term))
    }

    /// Prefix search returning up to `limit` `(term, posting_idx)` matches in lexicographical order.
    pub fn prefix_matches(&self, prefix: &str, limit: usize) -> Vec<(String, usize)> {
        if limit == 0 {
            return Vec::new();
        }
        let pb = prefix.as_bytes();
        let mut out = Vec::new();
        let mut stream = self.map.range().ge(pb).into_stream();
        while let Some((k, v)) = stream.next() {
            if !k.starts_with(pb) {
                break;
            }
            if let Ok(s) = std::str::from_utf8(k) {
                out.push((s.to_string(), v as usize));
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    /// Field-scoped prefix search returning stripped `(term, posting_idx)`.
    pub fn field_prefix_matches(
        &self,
        field: &str,
        prefix: &str,
        limit: usize,
    ) -> Vec<(String, usize)> {
        if limit == 0 {
            return Vec::new();
        }
        let full_prefix = field_term_key(field, prefix);
        let strip = field.len() + 1;
        let pb = full_prefix.as_bytes();
        let mut out = Vec::new();
        let mut stream = self.map.range().ge(pb).into_stream();
        while let Some((k, v)) = stream.next() {
            if !k.starts_with(pb) {
                break;
            }
            if let Ok(s) = std::str::from_utf8(&k[strip..]) {
                out.push((s.to_string(), v as usize));
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    /// Fuzzy search across unprefixed legacy terms using Damerau-Levenshtein distance.
    pub fn fuzzy_matches(&self, term: &str, max_edits: u8, limit: usize) -> Vec<(String, usize, usize)> {
        if max_edits == 0 || limit == 0 || term.is_empty() {
            return Vec::new();
        }
        let max_d = max_edits as usize;
        let term_len = term.chars().count();
        let mut matches = Vec::new();
        let mut stream = self.map.stream();
        while let Some((k, v)) = stream.next() {
            if k.contains(&0u8) {
                continue;
            }
            let Ok(cand) = std::str::from_utf8(k) else {
                continue;
            };
            if cand.chars().count().abs_diff(term_len) > max_d {
                continue;
            }
            let d = damerau_levenshtein(term, cand);
            if d > 0 && d <= max_d {
                matches.push((cand.to_string(), v as usize, d));
            }
        }
        matches.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
        matches.truncate(limit);
        matches
    }

    /// Field-scoped fuzzy search returning `(term, posting_idx, edit_distance)`.
    pub fn field_fuzzy_matches(
        &self,
        field: &str,
        term: &str,
        max_edits: u8,
        limit: usize,
    ) -> Vec<(String, usize, usize)> {
        if max_edits == 0 || limit == 0 || term.is_empty() {
            return Vec::new();
        }
        let max_d = max_edits as usize;
        let term_len = term.chars().count();
        let prefix = format!("{field}\0");
        let pb = prefix.as_bytes();
        let strip = pb.len();
        let mut matches = Vec::new();
        let mut stream = self.map.range().ge(pb).into_stream();
        while let Some((k, v)) = stream.next() {
            if !k.starts_with(pb) {
                break;
            }
            let Ok(cand) = std::str::from_utf8(&k[strip..]) else {
                continue;
            };
            if cand.chars().count().abs_diff(term_len) > max_d {
                continue;
            }
            let d = damerau_levenshtein(term, cand);
            if d > 0 && d <= max_d {
                matches.push((cand.to_string(), v as usize, d));
            }
        }
        matches.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
        matches.truncate(limit);
        matches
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
            "rustacean".to_string(),
        ];
        let bytes = build_fst(&terms).unwrap();
        let dict = TermDict::from_bytes(bytes).unwrap();
        for (i, t) in terms.iter().enumerate() {
            assert_eq!(dict.get(t), Some(i));
        }
        assert_eq!(dict.get("missing"), None);
        assert_eq!(dict.get("ru"), None);

        // Prefix & fuzzy
        let pfx = dict.prefix_matches("ru", 10);
        assert_eq!(pfx.len(), 2);
        assert_eq!(pfx[0].0, "rust");
        assert_eq!(pfx[1].0, "rustacean");

        let fuz = dict.fuzzy_matches("bucksek", 1, 5);
        assert_eq!(fuz.len(), 1);
        assert_eq!(fuz[0].0, "buckseek");
        assert_eq!(fuz[0].2, 1);

        // Field-scoped keys
        let mut fterms = vec![
            field_term_key("body", "search"),
            field_term_key("body", "serverless"),
            field_term_key("title", "search"),
        ];
        fterms.sort();
        let fdict = TermDict::from_bytes(build_fst(&fterms).unwrap()).unwrap();
        assert!(fdict.field_get("title", "search").is_some());
        assert_eq!(fdict.field_prefix_matches("body", "ser", 5).len(), 1);
        assert_eq!(fdict.field_fuzzy_matches("title", "serach", 1, 5)[0].0, "search");
        assert!(fdict.field_fuzzy_matches("body", "missingzzz", 1, 5).is_empty());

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
