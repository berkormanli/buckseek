//! Unicode tokenizer and BM25 scoring.

use std::collections::HashMap;
use unicode_segmentation::UnicodeSegmentation;

/// Tokenize text using Unicode word boundaries and lowercase ASCII/Unicode normalization.
pub fn tokenize(text: &str) -> Vec<String> {
    text.unicode_words()
        .map(|w| w.to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Count term frequencies in a document.
pub fn term_frequencies(text: &str) -> (HashMap<String, u32>, u32) {
    let mut tf = HashMap::new();
    let mut total = 0u32;
    for tok in tokenize(text) {
        *tf.entry(tok).or_insert(0) += 1;
        total += 1;
    }
    (tf, total)
}

/// Standard Okapi BM25 term contribution.
#[inline]
pub fn bm25_term_score(
    tf: u32,
    doc_len: u32,
    avg_doc_len: f32,
    df: u32,
    total_docs: u32,
    k1: f32,
    b: f32,
) -> f32 {
    if tf == 0 || df == 0 || total_docs == 0 {
        return 0.0;
    }
    let n = total_docs as f32;
    let df_f = df as f32;
    let idf = ((n - df_f + 0.5) / (df_f + 0.5) + 1.0).ln();
    let tf_f = tf as f32;
    let dl = doc_len as f32;
    let avg = avg_doc_len.max(1.0);
    let denom = tf_f + k1 * (1.0 - b + b * (dl / avg));
    idf * ((tf_f * (k1 + 1.0)) / denom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tokenize_unicode() {
        let toks = tokenize("Disaggregated SQLite-on-R2, HTTP/Range reads!");
        assert_eq!(toks, vec!["disaggregated", "sqlite", "on", "r2", "http", "range", "reads"]);
    }

    #[test]
    fn test_bm25_prefers_higher_tf_and_rare_terms() {
        let rare = bm25_term_score(2, 10, 10.0, 2, 1000, 1.2, 0.75);
        let common = bm25_term_score(2, 10, 10.0, 500, 1000, 1.2, 0.75);
        let higher_tf = bm25_term_score(5, 10, 10.0, 2, 1000, 1.2, 0.75);
        assert!(rare > common);
        assert!(higher_tf > rare);
    }
}
