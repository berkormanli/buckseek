# Changelog

All notable changes to Buckseek are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Multi-field BM25F scoring:** `Document.fields`, per-field length normalization (`BidxDirectory.field_names`, `field_avg_lens`, `field_doc_lens`), default `Bm25Config.field_weights` (`title: 3.0`, `body: 1.0`, `text: 1.0`), and query-time `SearchQuery.fieldWeights` override. Legacy single-field `text` documents continue to work seamlessly.
- **Keyword search enhancements:** Pure-Rust WASM-safe Porter-style English stemmer (preserving short tokens, digit-bearing tokens like `r2`/`s3`/`sq8`, and non-ASCII words), automatic prefix matching and trailing `*` wildcards, Damerau-Levenshtein typo tolerance (`fuzzyMaxEdits`, default `1`), and `<mark>...</mark>` excerpt snippets (`includeSnippets`, default `true`).
- **Threshold-triggered auto-compaction & write batching:** `autoCompact` (default `true`) and `compactionThreshold` trigger best-effort compaction on `upsert()` when delta segment count exceeds threshold. Client-side write batching via `writeBatchSize`, `queueUpsert` / `queue_upsert` / `QueueUpsert`, `flush` / `Flush`, and `pendingCount` / `pending_count`.
- **Binary decoder fuzzing (`proptest`):** Property-based tests in `crates/buckseek-core/tests/fuzz_decoders.rs` covering arbitrary bytes, CRC-sealed arbitrary payloads, and bit-flip/truncation mutations across all binary decoders.
- **Live MinIO S3 integration tests:** `crates/buckseek/tests/minio_integration.rs` runs hybrid BM25F + Range budget, 6-writer concurrent `If-Match` CAS, and orphan-segment crash recovery tests against a live MinIO instance (not `#[ignore]`).
- **CI & release automation:** Added `.github/workflows/ci.yml` (Rust + fuzz + WASM check + benchmarks, Node 22 + Bun JS tests, Go CGO, Python FFI, live MinIO service container) and `.github/workflows/release.yml` (5-target native NAPI/FFI/CLI matrix, npm publishing via `pnpm`, GitHub Releases).
- **Prebuilt per-platform native npm packaging:** Added `packages/native/npm/{darwin-arm64,darwin-x64,linux-x64-gnu,linux-arm64-gnu,win32-x64-msvc}` optional dependency packages with automatic local-first loading and transparent `@buckseek/wasm` fallback.
- **Bun test support:** Added `pnpm --filter buckseek test:bun` and integrated Bun into `scripts/test-all.sh` and CI.

### Fixed
- **S3/MinIO conditional writes:** Enabled `.with_conditional_put(S3ConditionalPut::ETagMatch)` in `object_store 0.11` (`crates/buckseek-storage/src/s3.rs`) so `If-None-Match: *` and `If-Match` succeed against live MinIO and S3-compatible stores.
- **Binary decoder hardening:** Replaced unchecked arithmetic and capacity allocations with checked math and payload-bounded limits in `bidx.rs`, `varint.rs`, `cbook.rs`, and `tombstone.rs`.
- **Go module path:** Updated `bindings/go/go.mod` from `github.com/buckseek/buckseek-go` to `github.com/berkormanli/buckseek/bindings/go`.

## [0.1.0] - 2026-12-19

### Added
- Initial Rust workspace (`buckseek-core`, `buckseek-storage`, `buckseek-index`, `buckseek-query`, `buckseek`, `buckseek-ffi`, `buckseek-wasm`, `buckseek-napi`, `buckseek-cli`).
- `.bidx` Wire Format v1 with CRC-32C block checks, zstd compression, FST term dictionary, RoaringBitmap metadata filters, IVF clustering, and SQ8/BQ1/PQ8/F16 quantization.
- Storage backends: `MemoryStore`, `LocalFsStore`, `ObjectStoreBackend` (S3/R2/MinIO), `HttpRangeStore`, and `CoalescingCachedStore` (16 KiB gap coalescing + byte-bounded LRU).
- Unified SDKs for TypeScript (`buckseek`, `@buckseek/native`, `@buckseek/wasm`), Cloudflare Workers R2 binding, Go (CGO), and Python (PyO3 / `ctypes` FFI).
- Production Swiss Monochrome branding pack and static documentation site (`site/`).
