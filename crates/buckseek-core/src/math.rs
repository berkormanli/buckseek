//! SIMD-accelerated (aarch64 NEON) + portable 4-wide unrolled distance kernels.

use crate::types::Metric;

#[inline]
pub fn dot_scalar(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let chunks = n / 4;
    for i in 0..chunks {
        let idx = i * 4;
        s0 += a[idx] * b[idx];
        s1 += a[idx + 1] * b[idx + 1];
        s2 += a[idx + 2] * b[idx + 2];
        s3 += a[idx + 3] * b[idx + 3];
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for i in (chunks * 4)..n {
        sum += a[i] * b[i];
    }
    sum
}

#[inline]
pub fn l2_sq_scalar(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let chunks = n / 4;
    for i in 0..chunks {
        let idx = i * 4;
        let d0 = a[idx] - b[idx];
        let d1 = a[idx + 1] - b[idx + 1];
        let d2 = a[idx + 2] - b[idx + 2];
        let d3 = a[idx + 3] - b[idx + 3];
        s0 += d0 * d0;
        s1 += d1 * d1;
        s2 += d2 * d2;
        s3 += d3 * d3;
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for i in (chunks * 4)..n {
        let d = a[i] - b[i];
        sum += d * d;
    }
    sum
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn dot_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    let n = a.len().min(b.len());
    let mut acc = vdupq_n_f32(0.0);
    let mut i = 0usize;
    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        acc = vfmaq_f32(acc, va, vb);
        i += 4;
    }
    let mut sum = vaddvq_f32(acc);
    while i < n {
        sum += *a.get_unchecked(i) * *b.get_unchecked(i);
        i += 1;
    }
    sum
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn l2_sq_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    let n = a.len().min(b.len());
    let mut acc = vdupq_n_f32(0.0);
    let mut i = 0usize;
    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        let diff = vsubq_f32(va, vb);
        acc = vfmaq_f32(acc, diff, diff);
        i += 4;
    }
    let mut sum = vaddvq_f32(acc);
    while i < n {
        let d = *a.get_unchecked(i) - *b.get_unchecked(i);
        sum += d * d;
        i += 1;
    }
    sum
}

#[inline]
pub fn dot_product(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "aarch64")]
    {
        return unsafe { dot_neon(a, b) };
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        dot_scalar(a, b)
    }
}

#[inline]
pub fn l2_distance_sq(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "aarch64")]
    {
        return unsafe { l2_sq_neon(a, b) };
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        l2_sq_scalar(a, b)
    }
}

#[inline]
pub fn l2_distance(a: &[f32], b: &[f32]) -> f32 {
    l2_distance_sq(a, b).sqrt()
}

#[inline]
pub fn norm(v: &[f32]) -> f32 {
    dot_product(v, v).sqrt()
}

#[inline]
pub fn normalize(v: &[f32]) -> Vec<f32> {
    let n = norm(v);
    if n <= f32::EPSILON {
        return v.to_vec();
    }
    v.iter().map(|x| x / n).collect()
}

#[inline]
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let na = norm(a);
    let nb = norm(b);
    if na <= f32::EPSILON || nb <= f32::EPSILON {
        return 0.0;
    }
    dot_product(a, b) / (na * nb)
}

/// Higher-is-better similarity score for all metrics.
#[inline]
pub fn score_vectors(a: &[f32], b: &[f32], metric: Metric) -> f32 {
    match metric {
        Metric::Cosine => cosine_similarity(a, b),
        Metric::Dot => dot_product(a, b),
        Metric::L2 => 1.0 / (1.0 + l2_distance(a, b)),
    }
}

/// Lower-is-better distance for clustering (K-Means).
#[inline]
pub fn cluster_distance(a: &[f32], b: &[f32], metric: Metric) -> f32 {
    match metric {
        Metric::Cosine => 1.0 - cosine_similarity(a, b),
        Metric::Dot => -dot_product(a, b),
        Metric::L2 => l2_distance_sq(a, b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simd_scalar_parity() {
        let a: Vec<f32> = (0..1537).map(|i| ((i * 7) % 101) as f32 * 0.01 - 0.5).collect();
        let b: Vec<f32> = (0..1537).map(|i| ((i * 13) % 97) as f32 * 0.01 - 0.4).collect();
        let dot_diff = (dot_product(&a, &b) - dot_scalar(&a, &b)).abs();
        let l2_diff = (l2_distance_sq(&a, &b) - l2_sq_scalar(&a, &b)).abs();
        assert!(dot_diff < 1e-3, "dot_diff={dot_diff}");
        assert!(l2_diff < 1e-3, "l2_diff={l2_diff}");
    }

    #[test]
    fn test_cosine_identity_and_orthogonal() {
        let a = vec![1.0, 2.0, 3.0];
        let b = vec![2.0, 4.0, 6.0];
        let c = vec![-2.0, 1.0, 0.0];
        assert!((cosine_similarity(&a, &b) - 1.0).abs() < 1e-5);
        assert!(cosine_similarity(&a, &c).abs() < 1e-5);
    }

    #[test]
    fn test_l2_score_ordering() {
        let q = vec![0.0, 0.0];
        let close = vec![0.1, 0.1];
        let far = vec![10.0, 10.0];
        assert!(score_vectors(&q, &close, Metric::L2) > score_vectors(&q, &far, Metric::L2));
    }
}
