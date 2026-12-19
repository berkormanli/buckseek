//! Deterministic seeded K-Means++ IVF centroid trainer.

use buckseek_core::cbook::Codebook;
use buckseek_core::math::{cluster_distance, normalize};
use buckseek_core::quantize::SplitMix64;
use buckseek_core::Metric;

pub fn train_kmeans(
    vectors: &[Vec<f32>],
    dimensions: usize,
    k: usize,
    metric: Metric,
    max_iters: usize,
    seed: u64,
) -> Codebook {
    if vectors.is_empty() || k == 0 {
        return Codebook {
            dimensions: dimensions as u32,
            metric,
            centroids: vec![vec![0.0; dimensions]],
        };
    }

    let k = k.min(vectors.len()).max(1);
    let mut rng = SplitMix64::new(seed);

    // K-Means++ initialization
    let mut centroids = Vec::with_capacity(k);
    let first = rng.next_usize(vectors.len());
    centroids.push(maybe_norm(&vectors[first], metric));

    let mut dists = vec![f32::MAX; vectors.len()];
    while centroids.len() < k {
        let last = centroids.last().unwrap();
        let mut total = 0.0f64;
        for (i, v) in vectors.iter().enumerate() {
            let d = cluster_distance(v, last, metric).max(0.0);
            if d < dists[i] {
                dists[i] = d;
            }
            total += dists[i] as f64;
        }
        if total <= 1e-12 {
            let idx = rng.next_usize(vectors.len());
            centroids.push(maybe_norm(&vectors[idx], metric));
            continue;
        }
        let target = (rng.next_f32() as f64) * total;
        let mut acc = 0.0f64;
        let mut chosen = vectors.len() - 1;
        for (i, &d) in dists.iter().enumerate() {
            acc += d as f64;
            if acc >= target {
                chosen = i;
                break;
            }
        }
        centroids.push(maybe_norm(&vectors[chosen], metric));
    }

    // Lloyd iterations
    let mut assignments = vec![0usize; vectors.len()];
    let mut sums = vec![vec![0.0f32; dimensions]; k];
    let mut counts = vec![0usize; k];

    for _ in 0..max_iters {
        let mut changed = false;
        for (i, v) in vectors.iter().enumerate() {
            let best = nearest_centroid(v, &centroids, metric);
            if assignments[i] != best {
                assignments[i] = best;
                changed = true;
            }
        }
        for s in &mut sums {
            s.fill(0.0);
        }
        counts.fill(0);

        for (i, v) in vectors.iter().enumerate() {
            let c = assignments[i];
            counts[c] += 1;
            let dst = &mut sums[c];
            for (d, &x) in v.iter().enumerate() {
                dst[d] += x;
            }
        }
        for c in 0..k {
            if counts[c] > 0 {
                let inv = 1.0 / counts[c] as f32;
                for x in &mut sums[c] {
                    *x *= inv;
                }
                centroids[c] = maybe_norm(&sums[c], metric);
            }
        }
        if !changed {
            break;
        }
    }

    Codebook {
        dimensions: dimensions as u32,
        metric,
        centroids,
    }
}

pub fn nearest_centroid(v: &[f32], centroids: &[Vec<f32>], metric: Metric) -> usize {
    let mut best_idx = 0usize;
    let mut best_dist = f32::INFINITY;
    for (i, c) in centroids.iter().enumerate() {
        let d = cluster_distance(v, c, metric);
        if d < best_dist {
            best_dist = d;
            best_idx = i;
        }
    }
    best_idx
}

pub fn recommended_cluster_count(doc_count: usize) -> usize {
    if doc_count < 64 {
        1
    } else {
        ((doc_count as f64).sqrt().round() as usize).clamp(4, 256)
    }
}

fn maybe_norm(v: &[f32], metric: Metric) -> Vec<f32> {
    if metric == Metric::Cosine {
        normalize(v)
    } else {
        v.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use buckseek_core::math::norm;

    #[test]
    fn test_kmeans_deterministic_and_edge_cases() {
        let vecs = vec![
            vec![1.0, 0.0, 0.0, 0.0],
            vec![0.9, 0.1, 0.0, 0.0],
            vec![0.0, 1.0, 0.0, 0.0],
            vec![0.1, 0.9, 0.0, 0.0],
        ];
        let cb1 = train_kmeans(&vecs, 4, 2, Metric::Cosine, 10, 42);
        let cb2 = train_kmeans(&vecs, 4, 2, Metric::Cosine, 10, 42);
        assert_eq!(cb1.centroids, cb2.centroids);
        for c in &cb1.centroids {
            assert!((norm(c) - 1.0).abs() < 1e-4);
        }

        // Empty input yields 1 zero centroid
        let empty = train_kmeans(&[], 4, 8, Metric::L2, 5, 1);
        assert_eq!(empty.centroids.len(), 1);

        // k > vectors.len() clamps safely
        let clamped = train_kmeans(&vecs, 4, 99, Metric::Dot, 5, 1);
        assert_eq!(clamped.centroids.len(), vecs.len());

        assert_eq!(recommended_cluster_count(10), 1);
        assert_eq!(recommended_cluster_count(100), 10);
        assert_eq!(recommended_cluster_count(1_000_000), 256);
    }
}
