//! Unicode tokenizer, Porter-style English stemmer, Damerau-Levenshtein fuzzy distance,
//! multi-field BM25F scoring, and snippet generation.

use crate::types::TextAnalyzer;
use std::collections::HashMap;
use unicode_segmentation::UnicodeSegmentation;

/// Locale-aware lowercasing for the configured `TextAnalyzer`.
/// Turkish mode folds `I\u{0307}` → `i`, `İ` (U+0130) → `i`, and dotless `I` (U+0049) → `ı`.
pub fn lowercase_for(text: &str, analyzer: TextAnalyzer) -> String {
    if analyzer != TextAnalyzer::Turkish {
        return text.to_lowercase();
    }
    let mut out = String::with_capacity(text.len() + 2);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            'I' => {
                if matches!(chars.peek(), Some('\u{0307}')) {
                    chars.next();
                    out.push('i');
                } else {
                    out.push('ı');
                }
            }
            'İ' => out.push('i'),
            other => {
                for lc in other.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

/// Tokenize text using Unicode word boundaries and analyzer-specific lowercasing.
pub fn tokenize_for(text: &str, analyzer: TextAnalyzer) -> Vec<String> {
    text.unicode_words()
        .map(|w| lowercase_for(w, analyzer))
        .filter(|w| !w.is_empty())
        .collect()
}

/// Tokenize text using Unicode word boundaries and default lowercasing.
pub fn tokenize(text: &str) -> Vec<String> {
    tokenize_for(text, TextAnalyzer::English)
}

/// Parse query text into `(lowercased_term, is_trailing_wildcard)` pairs using analyzer lowercasing.
pub fn parse_query_terms_for(text: &str, analyzer: TextAnalyzer) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for (idx, word) in text.split_word_bound_indices() {
        if !word.chars().any(|c| c.is_alphanumeric()) {
            continue;
        }
        let lower = lowercase_for(word, analyzer);
        if lower.is_empty() {
            continue;
        }
        let rest = &text[idx + word.len()..];
        let is_wildcard = rest.starts_with('*');
        out.push((lower, is_wildcard));
    }
    out
}

/// Parse query text into `(lowercased_term, is_trailing_wildcard)` pairs using Unicode word bounds.
pub fn parse_query_terms(text: &str) -> Vec<(String, bool)> {
    parse_query_terms_for(text, TextAnalyzer::English)
}

/// Apply analyzer-specific normalization/stemming.
/// Only `TextAnalyzer::English` runs the Porter-style English stemmer; `Simple` and `Turkish`
/// perform locale-aware case folding with zero suffix stripping.
pub fn stem_for(word: &str, analyzer: TextAnalyzer) -> String {
    match analyzer {
        TextAnalyzer::English => stem(word),
        TextAnalyzer::Simple | TextAnalyzer::Turkish => lowercase_for(word, analyzer),
    }
}

/// Pure-Rust Porter-style English stemmer (WASM-safe, zero dependencies).
/// Preserves short tokens (`len <= 3`), tokens with digits (`r2`, `s3`, `sq8`), and non-ASCII words.
pub fn stem(word: &str) -> String {
    let lower = word.to_lowercase();
    if lower.len() <= 3 || !lower.is_ascii() || lower.bytes().any(|b| b.is_ascii_digit()) {
        return lower;
    }

    let mut s = lower;

    // Step 1a: Plurals
    if s.ends_with("sses") {
        s.truncate(s.len() - 2);
    } else if s.ends_with("ies") && s.len() > 4 {
        s.truncate(s.len() - 2); // e.g. queries -> queri
    } else if s.ends_with("ss") || s.ends_with("us") {
        // leave alone
    } else if s.ends_with("es") && s.len() > 4 {
        let base = &s[..s.len() - 2];
        if base.ends_with("sh")
            || base.ends_with("ch")
            || base.ends_with('x')
            || base.ends_with('z')
            || base.ends_with('s')
            || base.ends_with('o')
        {
            s.truncate(s.len() - 2);
        } else {
            s.truncate(s.len() - 1);
        }
    } else if s.ends_with('s') && s.len() > 3 {
        s.truncate(s.len() - 1);
    }

    // Step 1b: Past / progressive (-ing, -ed)
    let mut trimmed_1b = false;
    if s.ends_with("ing") && s.len() > 5 {
        let base = &s[..s.len() - 3];
        if has_vowel(base) {
            s.truncate(s.len() - 3);
            trimmed_1b = true;
        }
    } else if s.ends_with("ed") && s.len() > 4 {
        let base = &s[..s.len() - 2];
        if has_vowel(base) {
            s.truncate(s.len() - 2);
            trimmed_1b = true;
        }
    }

    if trimmed_1b {
        if s.ends_with("at") || s.ends_with("bl") || s.ends_with("iz") {
            // e.g. distributed -> distribut, keep consistent with -ing/-ed
        } else if has_double_consonant(&s) && !s.ends_with('l') && !s.ends_with('s') && !s.ends_with('z')
        {
            s.pop(); // running -> run, stopped -> stop
        } else if s.ends_with('y') && s.len() > 3 {
            // querying -> query -> queri to match queries
            s.pop();
            s.push('i');
        }
    } else if s.ends_with('y') && s.len() > 3 {
        let prev = s.as_bytes()[s.len() - 2];
        if !is_vowel(prev) {
            s.pop();
            s.push('i'); // query -> queri
        }
    }

    // Step 2: Common derivational suffixes
    const SUFFIXES: &[(&str, &str)] = &[
        ("ization", "iz"),
        ("ational", "at"),
        ("fulness", "ful"),
        ("ousness", "ous"),
        ("iveness", "iv"),
        ("ation", "at"),
        ("ition", "it"),
        ("ement", ""),
        ("ment", ""),
        ("ness", ""),
        ("able", ""),
        ("ible", ""),
        ("tion", "t"),
        ("sion", "s"),
        ("ical", "ic"),
        ("izer", "iz"),
        ("iser", "is"),
        ("ator", "at"),
        ("ally", "al"),
        ("ance", ""),
        ("ence", ""),
        ("ful", ""),
        ("less", ""),
        ("ous", ""),
        ("ive", ""),
        ("ize", "iz"),
        ("ise", "is"),
        ("est", ""),
        ("ing", ""),
        ("ly", ""),
        ("er", ""),
    ];
    for &(suf, rep) in SUFFIXES {
        if s.len() > suf.len() + 2 && s.ends_with(suf) {
            let base = &s[..s.len() - suf.len()];
            if has_vowel(base) {
                s.truncate(base.len());
                s.push_str(rep);
                break;
            }
        }
    }

    // Step 3: Trailing silent 'e' normalization so database/databases/databasing align
    if s.len() > 4 && s.ends_with('e') {
        s.pop();
    }

    // Collapse trailing double consonant created by suffix stripping (e.g. compaction -> compact)
    if s.len() > 3
        && has_double_consonant(&s)
        && !s.ends_with('l')
        && !s.ends_with('s')
        && !s.ends_with('z')
    {
        s.pop();
    }

    s
}

#[inline]
fn is_vowel(b: u8) -> bool {
    matches!(b, b'a' | b'e' | b'i' | b'o' | b'u')
}

#[inline]
fn has_vowel(s: &str) -> bool {
    s.bytes().any(|b| is_vowel(b) || b == b'y')
}

#[inline]
fn has_double_consonant(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    let last = bytes[bytes.len() - 1];
    last == bytes[bytes.len() - 2] && last.is_ascii_alphabetic() && !is_vowel(last)
}

/// Tokenize text into `(surface, stem)` pairs.
pub fn tokenize_with_stems(text: &str) -> Vec<(String, String)> {
    tokenize(text)
        .into_iter()
        .map(|surface| {
            let st = stem(&surface);
            (surface, st)
        })
        .collect()
}

/// Count term frequencies in a document (surface tokens only).
pub fn term_frequencies(text: &str) -> (HashMap<String, u32>, u32) {
    let mut tf = HashMap::new();
    let mut total = 0u32;
    for tok in tokenize(text) {
        *tf.entry(tok).or_insert(0) += 1;
        total += 1;
    }
    (tf, total)
}

/// Count term frequencies expanded with analyzer-specific stems (if any).
/// Document length counts actual surface tokens, never inflated by duplicate stems.
pub fn term_frequencies_for(text: &str, analyzer: TextAnalyzer) -> (HashMap<String, u32>, u32) {
    let mut tf = HashMap::new();
    let mut total = 0u32;
    for surface in tokenize_for(text, analyzer) {
        let st = stem_for(&surface, analyzer);
        if st != surface {
            *tf.entry(st).or_insert(0) += 1;
        }
        *tf.entry(surface).or_insert(0) += 1;
        total += 1;
    }
    (tf, total)
}

/// Count term frequencies expanded with stemmed forms (for FST indexing).
/// Document length counts actual surface tokens, never inflated by duplicate stems.
pub fn term_frequencies_expanded(text: &str) -> (HashMap<String, u32>, u32) {
    term_frequencies_for(text, TextAnalyzer::English)
}

/// Optimal string alignment (Damerau-Levenshtein) edit distance supporting
/// insertions, deletions, substitutions, and adjacent transpositions.
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let n = a_chars.len();
    let m = b_chars.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }

    let mut prev2 = vec![0usize; m + 1];
    let mut prev = (0..=m).collect::<Vec<usize>>();
    let mut curr = vec![0usize; m + 1];

    for i in 1..=n {
        curr[0] = i;
        for j in 1..=m {
            let cost = if a_chars[i - 1] == b_chars[j - 1] { 0 } else { 1 };
            let mut val = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
            {
                val = val.min(prev2[j - 2] + 1);
            }
            curr[j] = val;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[m]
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

/// Robertson-Zaragoza BM25F term contribution using aggregated normalized pseudo term frequency:
/// `pseudo_tf = Σ_f (w_f * tf_{d,f}) / ((1 - b) + b * dl_f / avg_dl_f)`.
#[inline]
pub fn bm25f_score(pseudo_tf: f32, df: u32, total_docs: u32, k1: f32) -> f32 {
    if pseudo_tf <= 0.0 || df == 0 || total_docs == 0 {
        return 0.0;
    }
    let n = total_docs as f32;
    let df_f = df.min(total_docs) as f32;
    let idf = ((n - df_f + 0.5) / (df_f + 0.5) + 1.0).ln();
    idf * (pseudo_tf * (k1 + 1.0)) / (pseudo_tf + k1)
}

/// Generate a highlighted excerpt (`<mark>...</mark>`) around the densest match window
/// using analyzer-specific case folding and optional stemming.
pub fn generate_snippet_for(
    text: &str,
    query_terms: &[String],
    analyzer: TextAnalyzer,
    max_chars: usize,
) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    let max_chars = max_chars.max(32);
    let normalized_queries: Vec<(String, String)> = query_terms
        .iter()
        .map(|q| {
            let clean = lowercase_for(q.trim_end_matches('*'), analyzer);
            let st = stem_for(&clean, analyzer);
            (clean, st)
        })
        .filter(|(q, _)| !q.is_empty())
        .collect();

    let is_match = |token_lower: &str| -> bool {
        let tok_stem = stem_for(token_lower, analyzer);
        normalized_queries.iter().any(|(q, q_stem)| {
            token_lower == q
                || tok_stem == *q_stem
                || (q.len() >= 3 && token_lower.starts_with(q.as_str()))
                || (q.len() >= 4
                    && token_lower.len() >= 3
                    && q.len().abs_diff(token_lower.len()) <= 1
                    && damerau_levenshtein(token_lower, q) <= 1)
        })
    };

    // Collect word byte spans and match flags.
    let mut word_spans: Vec<(usize, usize, bool)> = Vec::new();
    for (byte_idx, word) in text.split_word_bound_indices() {
        let is_word = word.chars().any(|c| c.is_alphanumeric());
        if !is_word {
            continue;
        }
        let lower = lowercase_for(word, analyzer);
        let matched = !normalized_queries.is_empty() && is_match(&lower);
        word_spans.push((byte_idx, byte_idx + word.len(), matched));
    }

    // Determine window byte range `[win_start, win_end)`.
    let total_chars = text.chars().count();
    let (win_start, win_end) = if total_chars <= max_chars || word_spans.is_empty() {
        (0, text.len())
    } else {
        // Find the match with the highest number of matches inside a `max_chars` window centered near it.
        let mut best_score = 0usize;
        let mut best_start = 0usize;
        let mut best_end = text.char_indices().nth(max_chars).map(|(i, _)| i).unwrap_or(text.len());

        let match_positions: Vec<usize> = word_spans
            .iter()
            .filter(|(_, _, m)| *m)
            .map(|(s, _, _)| *s)
            .collect();

        if !match_positions.is_empty() {
            for &anchor_byte in &match_positions {
                let anchor_char = text[..anchor_byte].chars().count();
                let start_char = anchor_char.saturating_sub(max_chars / 3);
                let end_char = (start_char + max_chars).min(total_chars);
                let start_byte = char_to_byte(text, start_char);
                let end_byte = char_to_byte(text, end_char);

                // Snap outward/inward to clean word boundaries when possible.
                let snapped_start = if start_byte == 0 {
                    0
                } else {
                    word_spans
                        .iter()
                        .find(|(ws, _, _)| *ws >= start_byte)
                        .map(|(ws, _, _)| *ws)
                        .unwrap_or(start_byte)
                };
                let snapped_end = if end_byte >= text.len() {
                    text.len()
                } else {
                    word_spans
                        .iter()
                        .rev()
                        .find(|(_, we, _)| *we <= end_byte)
                        .map(|(_, we, _)| *we)
                        .unwrap_or(end_byte)
                };

                let count = match_positions
                    .iter()
                    .filter(|&&mp| mp >= snapped_start && mp < snapped_end)
                    .count();
                if count > best_score {
                    best_score = count;
                    best_start = snapped_start;
                    best_end = snapped_end;
                }
            }
        } else {
            let end_byte = char_to_byte(text, max_chars);
            best_end = word_spans
                .iter()
                .rev()
                .find(|(_, we, _)| *we <= end_byte)
                .map(|(_, we, _)| *we)
                .unwrap_or(end_byte);
        }
        (best_start, best_end.max(best_start))
    };

    let mut out = String::with_capacity(win_end - win_start + 32);
    if win_start > 0 {
        out.push('…');
    }

    let mut cursor = win_start;
    for (ws, we, matched) in word_spans {
        if !matched || we <= win_start || ws >= win_end {
            continue;
        }
        let s = ws.max(win_start);
        let e = we.min(win_end);
        if s > cursor {
            out.push_str(&text[cursor..s]);
        }
        out.push_str("<mark>");
        out.push_str(&text[s..e]);
        out.push_str("</mark>");
        cursor = e;
    }
    if cursor < win_end {
        out.push_str(&text[cursor..win_end]);
    }

    if win_end < text.len() {
        out.push('…');
    }
    out
}

/// Generate a highlighted excerpt using default English analyzer rules.
pub fn generate_snippet(text: &str, query_terms: &[String], max_chars: usize) -> String {
    generate_snippet_for(text, query_terms, TextAnalyzer::English, max_chars)
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map(|(b, _)| b).unwrap_or(s.len())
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
    fn test_stemmer_basic_and_technical_tokens() {
        assert_eq!(stem("r2"), "r2");
        assert_eq!(stem("s3"), "s3");
        assert_eq!(stem("sq8"), "sq8");
        assert_eq!(stem("running"), stem("runs"));
        assert_eq!(stem("indexed"), stem("indexing"));
        assert_eq!(stem("indexed"), stem("indexes"));
        assert_eq!(stem("searching"), stem("searched"));
        assert_eq!(stem("queries"), stem("query"));
        assert_eq!(stem("databases"), stem("database"));
        assert_eq!(stem("distributed"), stem("distributing"));
    }

    #[test]
    fn test_damerau_levenshtein() {
        assert_eq!(damerau_levenshtein("search", "search"), 0);
        assert_eq!(damerau_levenshtein("serach", "search"), 1); // transposition
        assert_eq!(damerau_levenshtein("bucksek", "buckseek"), 1); // deletion
        assert_eq!(damerau_levenshtein("buckseec", "buckseek"), 1); // substitution
        assert_eq!(damerau_levenshtein("kitten", "sitting"), 3);
    }

    #[test]
    fn test_bm25_and_bm25f() {
        let rare = bm25_term_score(2, 10, 10.0, 2, 1000, 1.2, 0.75);
        let common = bm25_term_score(2, 10, 10.0, 500, 1000, 1.2, 0.75);
        let higher_tf = bm25_term_score(5, 10, 10.0, 2, 1000, 1.2, 0.75);
        assert!(rare > common);
        assert!(higher_tf > rare);

        // Single field BM25F equals standard Okapi BM25
        let b = 0.75;
        let k1 = 1.2;
        let norm = 1.0 - b + b * (10.0 / 10.0);
        let s_f = bm25f_score(2.0 / norm, 2, 1000, k1);
        assert!((s_f - rare).abs() < 1e-5);
        assert!(bm25f_score(6.0, 2, 1000, k1) > bm25f_score(2.0, 2, 1000, k1));
    }

    #[test]
    fn test_turkish_and_simple_analyzers() {
        assert_eq!(lowercase_for("İSTANBUL", TextAnalyzer::Turkish), "istanbul");
        assert_eq!(lowercase_for("IŞIK", TextAnalyzer::Turkish), "ışık");
        assert_eq!(lowercase_for("ISIK", TextAnalyzer::Turkish), "ısık");
        assert_eq!(lowercase_for("I\u{0307}stanbul", TextAnalyzer::Turkish), "istanbul");

        // No English stemming under Simple or Turkish
        assert_eq!(stem_for("kitaplar", TextAnalyzer::Turkish), "kitaplar");
        assert_eq!(stem_for("çalışıyor", TextAnalyzer::Turkish), "çalışıyor");
        assert_eq!(stem_for("building", TextAnalyzer::Turkish), "building");
        assert_eq!(stem_for("building", TextAnalyzer::Simple), "building");
        assert_eq!(stem_for("istanbul", TextAnalyzer::Turkish), "istanbul");

        // Turkish snippet preserves original casing while matching locale-folded term
        let snip = generate_snippet_for(
            "İSTANBUL ve IŞIK üzerine araştırma notları.",
            &["istanbul".into(), "ışık".into()],
            TextAnalyzer::Turkish,
            80,
        );
        assert!(snip.contains("<mark>İSTANBUL</mark>"), "got: {snip}");
        assert!(snip.contains("<mark>IŞIK</mark>"), "got: {snip}");
    }

    #[test]
    fn test_generate_snippet() {
        let long_text = "Introductory boilerplate words repeated many times to push the real target far down into the document body. Buckseek executes hybrid BM25F and vector search over HTTP Range requests with zero servers.";
        let snip = generate_snippet(long_text, &["hybrid".into(), "range".into()], 80);
        assert!(snip.contains("<mark>hybrid</mark>"));
        assert!(snip.contains("<mark>Range</mark>"));
        assert!(snip.starts_with('…'));

        let unicode = "Café naïve résumé search engine for distributed Buckseek indexes.";
        let u_snip = generate_snippet(unicode, &["café".into()], 60);
        assert!(u_snip.contains("<mark>Café</mark>"));
    }
}
