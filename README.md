<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="branding-pack/lockup/svg/buckseek-lockup-color-dark.svg">
    <img alt="buckseek" src="branding-pack/lockup/svg/buckseek-lockup-color.svg" height="64">
  </picture>
  <p><strong>Zero-server hybrid BM25 + vector search engine backed purely by S3, R2, or HTTP <code>Range</code> object storage.</strong></p>
</div>

---

**Buckseek** eliminates always-on search clusters for read-heavy, sporadic, or multi-tenant workloads. Built on a single Rust core with idiomatic SDKs for **Node / Bun / Deno**, **Cloudflare Workers**, **Python**, **Go**, and **Rust**.

- **Hybrid BM25F + Vector Search:** Combines true multi-field BM25F ranking (per-index `english`/`simple`/`turkish` analyzer with locale-aware case folding, FST prefix/wildcard matching, FST `Levenshtein` automaton typo tolerance, and `<mark>` snippets) with semantic ANN vector search (IVF-SQ8 / BQ1 / PQ8 / F16) fused via Reciprocal Rank Fusion (RRF) or weighted sum.
- **HTTP `Range`-Native Index Layout (Wire Format v2):** Queries execute in ~80–250ms cold (2 RTT cold, 0 RTT warm) using ≤ 6 coalesced `Range` GET requests—zero full-index downloads, zero RAM-heavy servers. Readers accept both v1 and v2 segments.
- **Zero-Coordinator Incremental Updates:** New document batches append as immutable `.bidx` delta segments (`segments/delta/`) committed via S3/R2 conditional writes (`If-Match`), with client-side write batching (`queueUpsert` / `flush`) and non-blocking background auto-compaction (`compactionScheduled`, `waitForCompaction`).

---

## Documentation Index

| Document | Purpose |
| :--- | :--- |
| [Wire Format v1](docs/wire-format-v1.md) | Bucket layout, `.bidx` binary segment layout (BM25F postings + quantized vector clusters + trailer), manifests, and CAS rules. |
| [Architecture](docs/architecture.md) | Crate boundaries, indexing pipeline, HTTP `Range` query execution, RRF hybrid fusion, caching, and Cloudflare Workers execution. |
| [API Reference](docs/api-reference.md) | Unified cross-language API contract (`openIndex`, `upsert`, `queueUpsert`, `flush`, `search`, `compact`, errors) for TypeScript, Rust, Python, and Go. |
| [Implementation Roadmap](docs/implementation-roadmap.md) | Phased engineering milestones (M0–M4), deliverables, and acceptance criteria. |
| [Development Guide](docs/development-guide.md) | Toolchain setup (`cargo`, `pnpm`, `bun`, `napi-rs`, `wasm-pack`, `maturin`, `go`), local MinIO/R2 testing, and benchmarks. |
| [Changelog](CHANGELOG.md) | Release history and unreleased changes. |

---

## Installation

```bash
# Node.js / Bun / Deno (ships prebuilt per-platform native addons; falls back to WASM)
pnpm add buckseek
# or with Bun:
bun add buckseek

# Rust
cargo add buckseek

# Go (CGO binding to buckseek-ffi)
go get github.com/berkormanli/buckseek/bindings/go

# Python (PyO3/Maturin wheel or ctypes FFI bridge)
pip install buckseek
```

> **From source / without published registry artifacts:** run `pnpm install && pnpm --filter @buckseek/wasm build && pnpm --filter @buckseek/native build` (no manual Rust setup needed once tagged releases publish `@buckseek/native-{darwin-arm64,darwin-x64,linux-x64-gnu,linux-arm64-gnu,win32-x64-msvc}`).

---

## Quick Taste

```typescript
import { openIndex } from "buckseek";

const index = await openIndex({
  bucket: "s3://my-bucket/docs-index", // or Cloudflare R2Bucket binding
  dimensions: 1536,
  metric: "cosine",
  writeBatchSize: 100,        // optional client-side write batching
  compactionThreshold: 16,    // auto-compact when delta segments exceed 16
  autoCompact: true,
});

// 1. Index multi-field documents (creates an immutable .bidx delta segment in S3/R2)
await index.upsert([
  {
    id: "doc-42",
    fields: {
      title: "Disaggregated Storage on R2",
      body: "Hybrid BM25F and vector search over HTTP Range reads.",
    },
    vector: embeddingFloat32Array,
    metadata: { category: "storage", year: 2026 },
  },
]);

// 2. Hybrid BM25F + Vector search via ≤ 6 coalesced HTTP Range GETs (works in CF Workers!)
const hits = await index.search({
  text: "disaggregat* r2 range",
  vector: queryEmbedding,
  filter: { category: "storage" },
  fieldWeights: { title: 3.0, body: 1.0 },
  prefixMatching: true,
  fuzzyMaxEdits: 1,
  includeSnippets: true,
  topK: 10,
  fusion: { mode: "rrf", k: 60 },
});
```

---

## Target Runtimes

| Runtime | Package | Transport / Binding |
| :--- | :--- | :--- |
| **Rust** | `buckseek` | Native (`object_store` + NEON/portable distance kernels) |
| **Node / Bun / Deno** | `buckseek` (`@buckseek/native`) | Prebuilt NAPI-RS native addons (with `@buckseek/wasm` fallback) |
| **Cloudflare Workers** | `buckseek` (`@buckseek/wasm`) | WASM + native `R2Bucket` range binding |
| **Python** | `buckseek` | PyO3 / Maturin wheels (with `ctypes` FFI bridge & NumPy support) |
| **Go** | `github.com/berkormanli/buckseek/bindings/go` | CGO (`buckseek-ffi`) |

---

## Stability Statement & Known Limits

**Stability:** Buckseek is currently **pre-1.0 (`0.1.0`) / alpha**. Wire Format v2 (`SPEC_VERSION = 2`, `BIDX_VERSION = 2`, backwards-compatible with v1 readers) is verified in CI across Rust, Node 22, Bun, Cloudflare Workers WASM, Go, Python, and live MinIO S3 tests, though minor API adjustments may occur before `1.0.0`. Prebuilt npm packages and release tarballs are published on `v*` git tags via `.github/workflows/release.yml` (`macos-15`, `macos-15-intel`, Linux x64/arm64, Windows x64).

**Known Limits:**
- **Batch-oriented writes:** Optimized for read-heavy and sporadic workloads; high-frequency single-document writes should use `queueUpsert()` / `flush()` to avoid excessive delta segments.
- **Transposition & edit-distance limits:** Fuzzy lookup uses `fst::automaton::Levenshtein` (capped at `fuzzyMaxEdits = 2`) plus O(len) adjacent-transposition probes for 1-edit transpositions—fast without scanning the full term dictionary.
- **Language analyzers:** Choose `analyzer: "english"` (Porter-style English stemming), `"simple"` (Unicode lowercase only, no stemming), or `"turkish"` (locale-aware `İ`→`i`, `I`→`ı` case folding, no English stemming). Other language-specific stemmers are not yet built in.
- **WASM / HTTP read-only constraints:** Browser and HTTP/CDN transports are strictly read-only (`ERR_READ_ONLY`), background auto-compaction runs on native runtimes only (WASM returns `needsCompaction: true` so callers can schedule `compact()` via `ctx.waitUntil`), and Workers isolates default to a 24 MiB LRU cache.
- **Non-blocking background compaction:** Threshold-triggered auto-compaction spawns asynchronously on native runtimes so `upsert()` never blocks (`compactionScheduled: true`). Call `waitForCompaction()` if you need to await completion before shutdown. If another writer wins the `manifests/head.json` CAS swap during compaction, the upsert remains committed.
- **Object-storage conditional PUTs:** Multi-writer safety requires an S3/R2 backend supporting `If-None-Match: *` and `If-Match` ETags (enabled via `S3ConditionalPut::ETagMatch` for S3/MinIO).

See [CHANGELOG.md](CHANGELOG.md) for detailed release notes.

---

## Repository Layout

```text
buckseek/
├── crates/            # Rust workspace: core, storage, index, query, buckseek, ffi, wasm, napi
├── packages/          # pnpm workspace: @buckseek/wasm, @buckseek/native, buckseek TS SDK
├── bindings/          # Go (CGO) and Python (PyO3 / ctypes) SDK bindings
├── examples/          # Cloudflare Workers RAG example (R2 binding)
├── docs/              # Wire format v1, architecture, API reference, roadmap, dev guide
├── branding-pack/     # Production brand kit (symbols, outlined lockups, favicons, app icons, OG cards)
└── site/              # Zero-dependency static landing page & documentation site (Coolify-ready)
```

---

## Brand Assets

Buckseek uses the **Aperture Bucket** mark in a flat **Swiss Monochrome** palette with an outlined SIL OFL **Instrument Sans Bold** wordmark (zero live `<text>`, zero gradients/filters/rasters).

- Guidelines, clear space, minimum sizes, colour codes & favicon snippet: [branding-pack/README.md](branding-pack/README.md)
- Contact sheet: [branding-pack/preview/brand-sheet.png](branding-pack/preview/brand-sheet.png)
- Interactive presentation board: [branding-pack/preview/presentation-board.html](branding-pack/preview/presentation-board.html)
- GitHub Social Preview (`1280×640`): [branding-pack/social/buckseek-og-dark.png](branding-pack/social/buckseek-og-dark.png)
