//! FST term dictionary mapping normalized (and optional field-scoped `"{field}\0{term}"`)
//! terms to posting entry indices, with FST prefix and Levenshtein automaton fuzzy lookup.

use crate::error::{BuckseekError, Result};
use crate::tokenizer::damerau_levenshtein;
use fst::automaton::Levenshtein;
use fst::{Automaton, IntoStreamer, Map, MapBuilder, Streamer};
use std::collections::BTreeMap;

/// Automaton adapter that matches an exact byte prefix (e.g. `"{field}\0"`) and then
/// delegates directly to an inner FST automaton (e.g. `Levenshtein`) so `Map::search`
/// traverses only matching arcs instead of scanning the dictionary.
struct PrefixedAutomaton<'a, A> {
    prefix: &'a [u8],
    inner: A,
}

impl<'a, A: Automaton> PrefixedAutomaton<'a, A> {
    fn new(prefix: &'a [u8], inner: A) -> Self {
        Self { prefix, inner }
    }
}

enum PrefixedState<S> {
    Prefix(usize),
    Inner(S),
    Dead,
}

impl<A: Automaton> Automaton for PrefixedAutomaton<'_, A> {
    type State = PrefixedState<A::State>;

    #[inline]
    fn start(&self) -> Self::State {
        if self.prefix.is_empty() {
            PrefixedState::Inner(self.inner.start())
        } else {
            PrefixedState::Prefix(0)
        }
    }

    #[inline]
    fn is_match(&self, state: &Self::State) -> bool {
        match state {
            PrefixedState::Inner(s) => self.inner.is_match(s),
            _ => false,
        }
    }

    #[inline]
    fn can_match(&self, state: &Self::State) -> bool {
        match state {
            PrefixedState::Prefix(_) => true,
            PrefixedState::Inner(s) => self.inner.can_match(s),
            PrefixedState::Dead => false,
        }
    }

    #[inline]
    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        match state {
            PrefixedState::Prefix(i) => {
                if byte == self.prefix[*i] {
                    if *i + 1 == self.prefix.len() {
                        PrefixedState::Inner(self.inner.start())
                    } else {
                        PrefixedState::Prefix(*i + 1)
                    }
                } else {
                    PrefixedState::Dead
                }
            }
            PrefixedState::Inner(s) => PrefixedState::Inner(self.inner.accept(s, byte)),
            PrefixedState::Dead => PrefixedState::Dead,
        }
    }
}

/// Generate all single adjacent-transposition variants of `term` (O(len) lookups).
fn adjacent_transpositions(term: &str) -> Vec<String> {
    let chars: Vec<char> = term.chars().collect();
    if chars.len() < 2 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(chars.len() - 1);
    for i in 0..chars.len() - 1 {
        if chars[i] == chars[i + 1] {
            continue;
        }
        let mut s = String::with_capacity(term.len());
        for (j, &c) in chars.iter().enumerate() {
            if j == i {
                s.push(chars[i + 1]);
            } else if j == i + 1 {
                s.push(chars[i]);
            } else {
                s.push(c);
            }
        }
        out.push(s);
    }
    out
}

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

    /// Fast fuzzy search across unprefixed legacy terms using the FST `Levenshtein` automaton
    /// plus O(word_len) adjacent-transposition probes for 1-edit transpositions.
    pub fn fuzzy_matches(&self, term: &str, max_edits: u8, limit: usize) -> Vec<(String, usize, usize)> {
        if max_edits == 0 || limit == 0 || term.is_empty() {
            return Vec::new();
        }
        let capped = max_edits.min(2);
        let mut dedup: BTreeMap<String, (usize, usize)> = BTreeMap::new();

        if let Ok(lev) = Levenshtein::new(term, capped as u32) {
            let mut stream = self.map.search(lev).into_stream();
            while let Some((k, v)) = stream.next() {
                if k.contains(&0u8) {
                    continue;
                }
                let Ok(cand) = std::str::from_utf8(k) else {
                    continue;
                };
                if cand == term {
                    continue;
                }
                let d = damerau_levenshtein(term, cand);
                if d > 0 && d <= capped as usize {
                    dedup.entry(cand.to_string()).or_insert((v as usize, d));
                }
            }
        }

        if capped >= 1 {
            for variant in adjacent_transpositions(term) {
                if let Some(idx) = self.get(&variant) {
                    dedup.entry(variant).or_insert((idx, 1));
                }
            }
        }

        let mut matches: Vec<(String, usize, usize)> = dedup
            .into_iter()
            .map(|(t, (idx, d))| (t, idx, d))
            .collect();
        matches.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
        matches.truncate(limit);
        matches
    }

    /// Fast field-scoped fuzzy search using `PrefixedAutomaton<Levenshtein>` so only arcs
    /// under `"{field}\0"` within the edit-distance DFA are traversed.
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
        let capped = max_edits.min(2);
        let prefix = format!("{field}\0");
        let pb = prefix.as_bytes();
        let strip = pb.len();
        let mut dedup: BTreeMap<String, (usize, usize)> = BTreeMap::new();

        if let Ok(lev) = Levenshtein::new(term, capped as u32) {
            let auto = PrefixedAutomaton::new(pb, lev);
            let mut stream = self.map.search(auto).into_stream();
            while let Some((k, v)) = stream.next() {
                let Ok(cand) = std::str::from_utf8(&k[strip..]) else {
                    continue;
                };
                if cand == term {
                    continue;
                }
                let d = damerau_levenshtein(term, cand);
                if d > 0 && d <= capped as usize {
                    dedup.entry(cand.to_string()).or_insert((v as usize, d));
                }
            }
        }

        if capped >= 1 {
            for variant in adjacent_transpositions(term) {
                if let Some(idx) = self.field_get(field, &variant) {
                    dedup.entry(variant).or_insert((idx, 1));
                }
            }
        }

        let mut matches: Vec<(String, usize, usize)> = dedup
            .into_iter()
            .map(|(t, (idx, d))| (t, idx, d))
            .collect();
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

    #[test]
    fn test_fst_levenshtein_automaton_large_vocab() {
        let mut terms: Vec<String> = (0..10_000)
            .map(|i| field_term_key("body", &format!("token{i:05}")))
            .collect();
        terms.push(field_term_key("body", "buckseek"));
        terms.push(field_term_key("body", "search"));
        terms.push(field_term_key("title", "otherfield"));
        terms.sort();
        terms.dedup();

        let dict = TermDict::from_bytes(build_fst(&terms).unwrap()).unwrap();

        // Deletion ("bucksek" -> "buckseek")
        let del = dict.field_fuzzy_matches("body", "bucksek", 1, 5);
        assert_eq!(del.len(), 1);
        assert_eq!(del[0].0, "buckseek");
        assert_eq!(del[0].2, 1);

        // Transposition ("serach" -> "search")
        let trans = dict.field_fuzzy_matches("body", "serach", 1, 5);
        assert_eq!(trans.len(), 1);
        assert_eq!(trans[0].0, "search");
        assert_eq!(trans[0].2, 1);

        // Substitution + insertion (2 edits: "buxkseekk" -> "buckseek")
        let two = dict.field_fuzzy_matches("body", "buxkseekk", 2, 5);
        assert_eq!(two.len(), 1);
        assert_eq!(two[0].0, "buckseek");
        assert_eq!(two[0].2, 2);

        // Field isolation: "otherfield" in title must not leak into body
        assert!(dict.field_fuzzy_matches("body", "otherfild", 1, 5).is_empty());
        assert_eq!(
            dict.field_fuzzy_matches("title", "otherfild", 1, 5)[0].0,
            "otherfield"
        );
    }
}
