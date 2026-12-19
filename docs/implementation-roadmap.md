# Buckseek Implementation Roadmap

---

## Milestone 0: Core Codecs & Math (`buckseek-core`, `buckseek-storage`)
- [x] Scaffold Cargo workspace (`buckseek-{core,storage,index,query,ffi,wasm,napi,cli}`) and `pnpm` workspace.
- [x] Implement SIMD-accelerated (`aarch64` NEON) + portable cosine, dot-product, and L2 distance kernels.
- [x] Implement SQ8, BQ1, PQ8 (with ADC lookup tables), and F16 quantizers plus BM25 Unicode tokenizer + varint posting encoder.
- [x] Implement `.bidx` binary writer/reader with 48-byte header, 32-byte trailer, and CRC-32C block checks.
- [x] Implement `RangeStore` trait (`MemoryStore`, `LocalFsStore`, `object_store` S3/R2, read-only HTTP `Range` client) with byte-range coalescing (`16 KiB` gap).
- [x] **Acceptance Criteria:** Round-trip `.bidx` tests pass; range coalescer merges adjacent ranges and verifies checksums.

## Milestone 1: Single-Segment Build & Hybrid Query (`buckseek-index`, `buckseek-query`)
- [x] Implement deterministic K-Means++ IVF trainer (`codebooks/*.cbook`) and IVF cluster packing.
- [x] Implement FST term dictionary + BM25F scorer + RoaringBitmap metadata pre-filtering.
- [x] Implement RRF and weighted-sum hybrid rank fusion.
- [x] **Acceptance Criteria:** Verified cold hybrid query completes with ≤ 6 HTTP `Range` requests (both `MemoryStore` and real TCP HTTP/1.1 `Range` server) and >0.92 recall@10 (`0.9867` on 10k-doc `buckseek bench`).

## Milestone 2: Incremental Deltas, Tombstones & Compaction
- [x] Implement `upsert()` writing delta `.bidx` segments + `If-Match` CAS manifest updates.
- [x] Implement `delete()` with RoaringBitmap tombstones.
- [x] Implement `compact()` merging base + deltas + centroid retraining + GC of old segments.
- [x] **Acceptance Criteria:** 8 concurrent writers safely retry CAS without losing documents; compacted index reclaims 100% of deleted doc space.

## Milestone 3: TypeScript SDK (Node / Bun / Deno) & Cloudflare Workers
- [x] Build `@buckseek/native` (NAPI-RS) and `@buckseek/wasm` (`wasm-bindgen` + R2 binding + `fetch()` HTTP Range bridge, `pkg-node` & `pkg-bundler`).
- [x] Publish unified `buckseek` TS package auto-selecting native vs WASM.
- [x] Ship `examples/cloudflare-worker-rag` serving hybrid search directly from R2.
- [x] **Acceptance Criteria:** Identical hybrid search suite passes on native NAPI, WASM mock `R2Bucket`, and `file://` cross-open persistence.

## Milestone 4: Python & Go SDKs + CLI + Benchmarks
- [x] Build Python PyO3 / Maturin scaffold + `ctypes` FFI bridge with NumPy `ndarray` ingestion.
- [x] Build Go SDK wrapping `buckseek-ffi` (`memory://`, `file://`, `s3://`, `http(s)://`).
- [x] Build `buckseek-cli` (`init`, `upsert`, `search`, `delete`, `compact`, `inspect`, `bench`).
- [x] Publish reproducible latency/cost benchmarks (`benchmarks/run_benchmarks.sh`, `docs/benchmarks.md`).
