//! Deterministic PRNG and vector quantization codecs (SQ8, BQ1, PQ8, F16).

use crate::math::{cosine_similarity, dot_product, l2_distance_sq, norm, score_vectors};
use crate::types::{Metric, Quantization};
use serde::{Deserialize, Serialize};

/// Deterministic SplitMix64 PRNG for reproducible IVF/SQ8 fixtures across platforms.
#[derive(Debug, Clone)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn next_usize(&mut self, upper: usize) -> usize {
        if upper == 0 {
            return 0;
        }
        (self.next_u64() as usize) % upper
    }

    pub fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
    }
}

/// IEEE-754 binary16 conversion (portable, zero deps).
#[inline]
pub fn f32_to_f16(x: f32) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;

    if exp == 0xFF {
        // Inf or NaN
        return sign | 0x7C00 | if mant != 0 { 0x0200 } else { 0 };
    }
    let new_exp = exp - 127 + 15;
    if new_exp >= 31 {
        return sign | 0x7C00;
    }
    if new_exp <= 0 {
        if new_exp < -10 {
            return sign;
        }
        let m = mant | 0x0080_0000;
        let shift = (14 - new_exp) as u32;
        return sign | ((m >> shift) as u16);
    }
    sign | ((new_exp as u16) << 10) | ((mant >> 13) as u16)
}

#[inline]
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let exp = ((h >> 10) & 0x1F) as i32;
    let mant = (h & 0x03FF) as u32;

    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let mut m = mant;
        let mut e = -14i32;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x03FF;
        let new_exp = ((e + 127) as u32) << 23;
        return f32::from_bits(sign | new_exp | (m << 13));
    }
    if exp == 31 {
        return f32::from_bits(sign | 0x7F80_0000 | (mant << 13));
    }
    let new_exp = ((exp - 15 + 127) as u32) << 23;
    f32::from_bits(sign | new_exp | (mant << 13))
}

/// Per-vector SQ8 encoding: `min: f32 (4B) + scale: f32 (4B) + codes: [u8; dims]`.
pub fn encode_sq8(v: &[f32]) -> Vec<u8> {
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for &x in v {
        if x < min_v {
            min_v = x;
        }
        if x > max_v {
            max_v = x;
        }
    }
    if !min_v.is_finite() || !max_v.is_finite() {
        min_v = 0.0;
        max_v = 0.0;
    }
    let range = max_v - min_v;
    let scale = if range <= f32::EPSILON { 0.0 } else { range / 255.0 };
    let inv_scale = if scale == 0.0 { 0.0 } else { 1.0 / scale };

    let mut out = Vec::with_capacity(8 + v.len());
    out.extend_from_slice(&min_v.to_le_bytes());
    out.extend_from_slice(&scale.to_le_bytes());
    for &x in v {
        let q = ((x - min_v) * inv_scale).round().clamp(0.0, 255.0) as u8;
        out.push(q);
    }
    out
}

pub fn decode_sq8(encoded: &[u8]) -> Vec<f32> {
    if encoded.len() < 8 {
        return Vec::new();
    }
    let min_v = f32::from_le_bytes(encoded[0..4].try_into().unwrap());
    let scale = f32::from_le_bytes(encoded[4..8].try_into().unwrap());
    encoded[8..].iter().map(|&q| min_v + q as f32 * scale).collect()
}

/// Asymmetric SQ8 scorer (query stays f32, stored vector is SQ8).
pub fn score_sq8(query: &[f32], query_norm: f32, encoded: &[u8], metric: Metric) -> f32 {
    if encoded.len() < 8 {
        return 0.0;
    }
    let min_v = f32::from_le_bytes(encoded[0..4].try_into().unwrap());
    let scale = f32::from_le_bytes(encoded[4..8].try_into().unwrap());
    let codes = &encoded[8..];
    let n = query.len().min(codes.len());

    match metric {
        Metric::Dot => {
            let mut sum_q = 0.0f32;
            let mut dot_qc = 0.0f32;
            for i in 0..n {
                sum_q += query[i];
                dot_qc += query[i] * codes[i] as f32;
            }
            min_v * sum_q + scale * dot_qc
        }
        Metric::Cosine => {
            if query_norm <= f32::EPSILON {
                return 0.0;
            }
            let mut sum_q = 0.0f32;
            let mut dot_qc = 0.0f32;
            let mut sum_c = 0.0f32;
            let mut sum_c2 = 0.0f32;
            for i in 0..n {
                let q = query[i];
                let c = codes[i] as f32;
                sum_q += q;
                dot_qc += q * c;
                sum_c += c;
                sum_c2 += c * c;
            }
            let dot = min_v * sum_q + scale * dot_qc;
            let norm_v_sq = n as f32 * min_v * min_v
                + 2.0 * min_v * scale * sum_c
                + scale * scale * sum_c2;
            let norm_v = norm_v_sq.max(0.0).sqrt();
            if norm_v <= f32::EPSILON {
                0.0
            } else {
                dot / (query_norm * norm_v)
            }
        }
        Metric::L2 => {
            let mut dist_sq = 0.0f32;
            for i in 0..n {
                let val = min_v + codes[i] as f32 * scale;
                let d = query[i] - val;
                dist_sq += d * d;
            }
            1.0 / (1.0 + dist_sq.sqrt())
        }
    }
}

/// 1-bit Binary Quantization (sign bit packed LSB-first).
pub fn encode_bq1(v: &[f32]) -> Vec<u8> {
    let bytes = (v.len() + 7) / 8;
    let mut out = vec![0u8; bytes];
    for (i, &x) in v.iter().enumerate() {
        if x >= 0.0 {
            out[i / 8] |= 1 << (i % 8);
        }
    }
    out
}

pub fn score_bq1(query: &[f32], encoded: &[u8], dims: usize) -> f32 {
    if dims == 0 {
        return 0.0;
    }
    let qb = encode_bq1(query);
    let mut matching = 0u32;
    let full_bytes = dims / 8;
    for i in 0..full_bytes {
        let diff = qb[i] ^ encoded[i];
        matching += 8 - diff.count_ones();
    }
    let rem = dims % 8;
    if rem > 0 && full_bytes < encoded.len() {
        let mask = (1u8 << rem) - 1;
        let diff = (qb[full_bytes] ^ encoded[full_bytes]) & mask;
        matching += rem as u32 - diff.count_ones();
    }
    // Map [0, dims] matching bits to [-1, 1]
    2.0 * (matching as f32 / dims as f32) - 1.0
}

pub fn encode_f16(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 2);
    for &x in v {
        out.extend_from_slice(&f32_to_f16(x).to_le_bytes());
    }
    out
}

pub fn decode_f16(encoded: &[u8]) -> Vec<f32> {
    encoded
        .chunks_exact(2)
        .map(|c| f16_to_f32(u16::from_le_bytes([c[0], c[1]])))
        .collect()
}

pub fn encoded_len(dims: usize, quant: Quantization) -> usize {
    match quant {
        Quantization::Sq8 | Quantization::Pq8 => 8 + dims,
        Quantization::Bq1 => (dims + 7) / 8,
        Quantization::F16 => dims * 2,
    }
}

pub fn encode_vector(v: &[f32], quant: Quantization) -> Vec<u8> {
    match quant {
        // PQ8 falls back to SQ8 compact encoding when no sub-quantizer codebook is attached.
        Quantization::Sq8 | Quantization::Pq8 => encode_sq8(v),
        Quantization::Bq1 => encode_bq1(v),
        Quantization::F16 => encode_f16(v),
    }
}

pub fn score_encoded(
    query: &[f32],
    query_norm: f32,
    encoded: &[u8],
    dims: usize,
    metric: Metric,
    quant: Quantization,
) -> f32 {
    match quant {
        Quantization::Sq8 | Quantization::Pq8 => score_sq8(query, query_norm, encoded, metric),
        Quantization::Bq1 => score_bq1(query, encoded, dims),
        Quantization::F16 => {
            let decoded = decode_f16(encoded);
            match metric {
                Metric::Cosine => cosine_similarity(query, &decoded),
                Metric::Dot => dot_product(query, &decoded),
                Metric::L2 => 1.0 / (1.0 + l2_distance_sq(query, &decoded).sqrt()),
            }
        }
    }
}

pub fn decode_vector(encoded: &[u8], quant: Quantization, dims: usize) -> Vec<f32> {
    match quant {
        Quantization::Sq8 | Quantization::Pq8 => decode_sq8(encoded),
        Quantization::F16 => decode_f16(encoded),
        Quantization::Bq1 => (0..dims)
            .map(|i| {
                let bit = (encoded.get(i / 8).copied().unwrap_or(0) >> (i % 8)) & 1;
                if bit == 1 { 1.0 } else { -1.0 }
            })
            .collect(),
    }
}

pub fn exact_score(query: &[f32], doc: &[f32], metric: Metric) -> f32 {
    score_vectors(query, doc, metric)
}

pub fn query_vector_norm(query: &[f32]) -> f32 {
    norm(query)
}

/// Product Quantization (PQ8) codebook storing `subspaces` sub-quantizers, each with
/// up to 256 centroids of dimension `sub_dim`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PqCodebook {
    pub dimensions: usize,
    pub subspaces: usize,
    pub centroids_per_subspace: usize,
    pub sub_dim: usize,
    /// Shape: `[subspaces][centroids_per_subspace][sub_dim]`
    pub codebooks: Vec<Vec<Vec<f32>>>,
}

/// Choose a clean subspace count dividing `dims` (targeting ~4–16 dims per subspace).
pub fn recommended_pq_subspaces(dims: usize) -> usize {
    if dims <= 8 {
        return dims.max(1);
    }
    for cand in [16usize, 8, 4, 2] {
        if dims % cand == 0 && dims / cand >= 2 {
            return cand;
        }
    }
    for cand in (2..=16).rev() {
        if dims % cand == 0 {
            return cand;
        }
    }
    1
}

/// Train a deterministic PQ8 codebook using seeded sub-vector K-Means.
pub fn train_pq8(
    vectors: &[Vec<f32>],
    dimensions: usize,
    subspaces: usize,
    k_sub: usize,
    max_iters: usize,
    seed: u64,
) -> PqCodebook {
    let m = subspaces.max(1).min(dimensions.max(1));
    let sub_dim = (dimensions + m - 1) / m;
    let k = k_sub.clamp(1, 256).min(vectors.len().max(1));
    let mut rng = SplitMix64::new(seed);
    let mut codebooks = Vec::with_capacity(m);

    for s in 0..m {
        let start = s * sub_dim;
        let end = (start + sub_dim).min(dimensions);
        let cur_dim = end.saturating_sub(start).max(1);

        // Initialize centroids by deterministic sampling
        let mut centroids: Vec<Vec<f32>> = Vec::with_capacity(k);
        if vectors.is_empty() {
            centroids.push(vec![0.0; cur_dim]);
        } else {
            let mut chosen = Vec::with_capacity(k);
            for _ in 0..k {
                let idx = rng.next_usize(vectors.len());
                chosen.push(idx);
                let mut c = vec![0.0f32; cur_dim];
                for (d, out) in c.iter_mut().enumerate() {
                    *out = vectors[idx].get(start + d).copied().unwrap_or(0.0);
                }
                centroids.push(c);
            }

            let mut assignments = vec![0usize; vectors.len()];
            let mut sums = vec![vec![0.0f32; cur_dim]; k];
            let mut counts = vec![0usize; k];

            for _ in 0..max_iters.max(1) {
                let mut changed = false;
                for (vi, v) in vectors.iter().enumerate() {
                    let mut best_c = 0usize;
                    let mut best_d = f32::INFINITY;
                    for (ci, c) in centroids.iter().enumerate() {
                        let mut dist = 0.0f32;
                        for d in 0..cur_dim {
                            let diff = v.get(start + d).copied().unwrap_or(0.0) - c[d];
                            dist += diff * diff;
                        }
                        if dist < best_d {
                            best_d = dist;
                            best_c = ci;
                        }
                    }
                    if assignments[vi] != best_c {
                        assignments[vi] = best_c;
                        changed = true;
                    }
                }
                for row in &mut sums {
                    row.fill(0.0);
                }
                counts.fill(0);
                for (vi, v) in vectors.iter().enumerate() {
                    let c = assignments[vi];
                    counts[c] += 1;
                    for d in 0..cur_dim {
                        sums[c][d] += v.get(start + d).copied().unwrap_or(0.0);
                    }
                }
                for ci in 0..k {
                    if counts[ci] > 0 {
                        let inv = 1.0 / counts[ci] as f32;
                        for d in 0..cur_dim {
                            centroids[ci][d] = sums[ci][d] * inv;
                        }
                    }
                }
                if !changed {
                    break;
                }
            }
        }
        codebooks.push(centroids);
    }

    PqCodebook {
        dimensions,
        subspaces: m,
        centroids_per_subspace: k,
        sub_dim,
        codebooks,
    }
}

/// Encode a vector into `subspaces` byte codes (`1 byte` per subspace).
pub fn encode_pq8(v: &[f32], pq: &PqCodebook) -> Vec<u8> {
    let mut codes = Vec::with_capacity(pq.subspaces);
    for (s, centroids) in pq.codebooks.iter().enumerate() {
        let start = s * pq.sub_dim;
        let mut best_c = 0usize;
        let mut best_d = f32::INFINITY;
        for (ci, c) in centroids.iter().enumerate() {
            let mut dist = 0.0f32;
            for (d, &cv) in c.iter().enumerate() {
                let diff = v.get(start + d).copied().unwrap_or(0.0) - cv;
                dist += diff * diff;
            }
            if dist < best_d {
                best_d = dist;
                best_c = ci;
            }
        }
        codes.push(best_c as u8);
    }
    codes
}

/// Reconstruct an approximate vector from PQ8 codes.
pub fn decode_pq8(codes: &[u8], pq: &PqCodebook) -> Vec<f32> {
    let mut out = Vec::with_capacity(pq.dimensions);
    for (s, centroids) in pq.codebooks.iter().enumerate() {
        let idx = codes.get(s).copied().unwrap_or(0) as usize;
        if let Some(c) = centroids.get(idx) {
            out.extend_from_slice(c);
        }
    }
    out.truncate(pq.dimensions);
    while out.len() < pq.dimensions {
        out.push(0.0);
    }
    out
}

/// Precomputed Asymmetric Distance Computation (ADC) lookup table for a query vector.
pub struct PqLookupTable {
    /// For each subspace `s` and centroid `c`: dot product or squared L2 distance.
    pub dists: Vec<Vec<f32>>,
    /// Squared norms of each centroid (used for cosine denominator approximation).
    pub centroid_norm_sq: Vec<Vec<f32>>,
    pub query_norm: f32,
    pub metric: Metric,
}

pub fn build_pq_lut(query: &[f32], query_norm: f32, pq: &PqCodebook, metric: Metric) -> PqLookupTable {
    let mut dists = Vec::with_capacity(pq.subspaces);
    let mut centroid_norm_sq = Vec::with_capacity(pq.subspaces);

    for (s, centroids) in pq.codebooks.iter().enumerate() {
        let start = s * pq.sub_dim;
        let mut row = Vec::with_capacity(centroids.len());
        let mut nrow = Vec::with_capacity(centroids.len());
        for c in centroids {
            let mut dot = 0.0f32;
            let mut l2 = 0.0f32;
            let mut cns = 0.0f32;
            for (d, &cv) in c.iter().enumerate() {
                let qv = query.get(start + d).copied().unwrap_or(0.0);
                dot += qv * cv;
                let diff = qv - cv;
                l2 += diff * diff;
                cns += cv * cv;
            }
            row.push(match metric {
                Metric::L2 => l2,
                Metric::Dot | Metric::Cosine => dot,
            });
            nrow.push(cns);
        }
        dists.push(row);
        centroid_norm_sq.push(nrow);
    }

    PqLookupTable {
        dists,
        centroid_norm_sq,
        query_norm,
        metric,
    }
}

/// Fast table-lookup scoring for a single PQ8-encoded vector (higher is better).
#[inline]
pub fn score_pq8_lut(codes: &[u8], lut: &PqLookupTable) -> f32 {
    let mut acc = 0.0f32;
    let mut norm_sq = 0.0f32;
    for (s, row) in lut.dists.iter().enumerate() {
        let ci = codes.get(s).copied().unwrap_or(0) as usize;
        if let Some(&val) = row.get(ci) {
            acc += val;
        }
        if lut.metric == Metric::Cosine {
            if let Some(&ns) = lut.centroid_norm_sq[s].get(ci) {
                norm_sq += ns;
            }
        }
    }
    match lut.metric {
        Metric::Dot => acc,
        Metric::Cosine => {
            let nv = norm_sq.sqrt();
            if lut.query_norm <= f32::EPSILON || nv <= f32::EPSILON {
                0.0
            } else {
                acc / (lut.query_norm * nv)
            }
        }
        Metric::L2 => 1.0 / (1.0 + acc.max(0.0).sqrt()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sq8_roundtrip_accuracy() {
        let mut rng = SplitMix64::new(42);
        let a: Vec<f32> = (0..128).map(|_| rng.next_f32() * 2.0 - 1.0).collect();
        let b: Vec<f32> = (0..128).map(|_| rng.next_f32() * 2.0 - 1.0).collect();
        let enc_b = encode_sq8(&b);
        let exact = cosine_similarity(&a, &b);
        let approx = score_sq8(&a, norm(&a), &enc_b, Metric::Cosine);
        assert!((exact - approx).abs() < 0.02, "exact={exact} approx={approx}");
    }

    #[test]
    fn test_f16_roundtrip() {
        let v = vec![0.0, 1.0, -1.0, 0.25, -0.75, 3.14159];
        let enc = encode_f16(&v);
        let dec = decode_f16(&enc);
        for (x, y) in v.iter().zip(dec.iter()) {
            assert!((x - y).abs() < 0.005, "x={x} y={y}");
        }
    }

    #[test]
    fn test_bq1_scoring() {
        let a = vec![1.0, -1.0, 0.5, -0.5, 2.0, -2.0, 0.1, -0.1];
        let enc = encode_bq1(&a);
        let score_same = score_bq1(&a, &enc, a.len());
        let neg: Vec<f32> = a.iter().map(|x| -x).collect();
        let score_opp = score_bq1(&neg, &enc, a.len());
        assert!((score_same - 1.0).abs() < 1e-5);
        assert!((score_opp + 1.0).abs() < 1e-5);
    }

    #[test]
    fn test_pq8_train_encode_adc_ranking() {
        let mut rng = SplitMix64::new(2026);
        let dims = 32;
        let vecs: Vec<Vec<f32>> = (0..120)
            .map(|i| {
                let sign = if i < 60 { 1.0 } else { -1.0 };
                (0..dims)
                    .map(|_| sign * 0.5 + (rng.next_f32() * 2.0 - 1.0) * 0.15)
                    .collect()
            })
            .collect();
        let pq = train_pq8(&vecs, dims, recommended_pq_subspaces(dims), 16, 10, 42);
        assert_eq!(pq.subspaces, 16);

        let q = vecs[0].clone();
        let qn = norm(&q);
        let c_close = encode_pq8(&vecs[1], &pq);
        let c_far = encode_pq8(&vecs[100], &pq);
        assert_eq!(c_close.len(), pq.subspaces);

        let dec = decode_pq8(&c_close, &pq);
        assert_eq!(dec.len(), dims);

        let lut_cos = build_pq_lut(&q, qn, &pq, Metric::Cosine);
        let s_close = score_pq8_lut(&c_close, &lut_cos);
        let s_far = score_pq8_lut(&c_far, &lut_cos);
        assert!(s_close > s_far, "expected close ({s_close}) > far ({s_far})");
        assert!(s_close > 0.85, "expected strong cosine ADC score, got {s_close}");

        let lut_l2 = build_pq_lut(&q, qn, &pq, Metric::L2);
        assert!(score_pq8_lut(&c_close, &lut_l2) > score_pq8_lut(&c_far, &lut_l2));
    }
}
