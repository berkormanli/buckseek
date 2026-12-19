use buckseek_core::math::{cosine_similarity, dot_scalar, l2_distance_sq};
use buckseek_core::quantize::{encode_sq8, score_sq8, SplitMix64};
use buckseek_core::Metric;
use std::time::Instant;

fn main() {
    let mut rng = SplitMix64::new(1337);
    let dims = 1536;
    let a: Vec<f32> = (0..dims).map(|_| rng.next_f32() * 2.0 - 1.0).collect();
    let b: Vec<f32> = (0..dims).map(|_| rng.next_f32() * 2.0 - 1.0).collect();
    let sq8 = encode_sq8(&b);
    let na = cosine_similarity(&a, &a).sqrt().max(1.0);
    let iters = 50_000;

    let t0 = Instant::now();
    let mut acc = 0.0f32;
    for _ in 0..iters {
        acc += dot_scalar(&a, &b);
    }
    let dt_scalar = t0.elapsed();

    let t1 = Instant::now();
    for _ in 0..iters {
        acc += cosine_similarity(&a, &b);
    }
    let dt_cos = t1.elapsed();

    let t2 = Instant::now();
    for _ in 0..iters {
        acc += l2_distance_sq(&a, &b);
    }
    let dt_l2 = t2.elapsed();

    let t3 = Instant::now();
    for _ in 0..iters {
        acc += score_sq8(&a, na, &sq8, Metric::Cosine);
    }
    let dt_sq8 = t3.elapsed();

    println!(
        "buckseek-core distance bench ({dims}-dim x {iters}): dot_scalar={dt_scalar:?} cosine_simd={dt_cos:?} l2_simd={dt_l2:?} sq8_asym={dt_sq8:?} checksum={acc:.2}"
    );
}
