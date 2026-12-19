# Buckseek Benchmarks & Cost Projections

All local measurements below were executed on Apple Silicon (`aarch64-apple-darwin`) via `benchmarks/run_benchmarks.sh` using the release profile.

---

## 1. Distance Kernel Throughput (`buckseek-core`)

`1536`-dimensional vectors × `50,000` iterations (`cargo bench -p buckseek-core`):

| Kernel | Total (50k ops) | Per Vector |
| :--- | ---: | ---: |
| `l2_simd` (`aarch64` NEON) | `19.62 ms` | `0.39 µs` |
| `dot_scalar` (4-wide unrolled) | `23.87 ms` | `0.48 µs` |
| `cosine_simd` (`aarch64` NEON) | `67.89 ms` | `1.36 µs` |
| `sq8_asym` (asymmetric f32 × SQ8) | `74.09 ms` | `1.48 µs` |

---

## 2. End-to-End 10k-Doc IVF-SQ8 Benchmark (`buckseek bench`)

Command: `./target/release/buckseek bench --docs 10000 --dims 384 --queries 30`

| Metric | Measured Value |
| :--- | ---: |
| Documents | `10,000` |
| Dimensions | `384` |
| Quantization | `SQ8` (8-bit scalar) |
| `nprobe` | `8` |
| Raw `f32` vector size | `14.65 MiB` |
| Total `.bidx` index size (vectors + BM25 + FST + filters + zstd doc store) | **`4.66 MiB`** (3.14× smaller) |
| Build time (K-Means++ + `.bidx` pack + CRC-32C) | `2,414.25 ms` |
| Cold hybrid query (local store, `nprobe=8`) | `6.99 ms` (`815.8 KiB` read, `11` Range GETs) |
| Warm query latency (p50 / p95) | **`1.52 ms` / `2.12 ms`** |
| **Recall@10** | **`0.9867` (98.67%)** |

> **Note:** On the `600`-doc integration test with `nprobe=4` and coalescing enabled (`16 KiB` gap), cold hybrid search executes in **≤ 6 HTTP `Range` GETs** (verified over both `MemoryStore` and a real TCP HTTP/1.1 `206 Partial Content` server). Lowering `nprobe` or increasing coalescing gap reduces request count on high-latency S3 endpoints.

---

## 3. Projected Monthly Storage & Request Costs (1536-dim SQ8)

Assumes `~1.54 KiB` per SQ8-encoded 1536-dim vector + ~25% overhead for BM25 postings, FST, filters, and zstd doc store (~`1.93 KiB/doc`), and `4` Range GETs per cold query (with `0` egress fees on Cloudflare R2):

| Corpus Size | Approx. `.bidx` Size | AWS S3 Storage / mo (\$0.023/GB) | Cloudflare R2 Storage / mo (\$0.015/GB) | 1M Cold Queries (S3 GET \$0.0004/1k) | 1M Cold Queries (R2 Class B \$0.36/M) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| **100k docs** | `~188 MiB` | `< \$0.01` | `< \$0.01` | `~\$1.60` | `~\$1.44` |
| **1M docs** | `~1.88 GiB` | `~\$0.04` | `~\$0.03` | `~\$1.60` | `~\$1.44` |
| **10M docs** | `~18.8 GiB` | `~\$0.43` | `~\$0.28` | `~\$1.60` | `~\$1.44` |

*(Costs are illustrative order-of-magnitude estimates based on standard public list pricing and exclude embedding generation and Worker compute time. Warm LRU hits reduce Class B / GET counts proportionally.)*
