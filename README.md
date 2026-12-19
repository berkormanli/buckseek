<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="branding-pack/lockup/svg/buckseek-lockup-color-dark.svg">
    <img alt="buckseek" src="branding-pack/lockup/svg/buckseek-lockup-color.svg" height="64">
  </picture>
  <p><strong>Zero-server hybrid BM25 + vector search engine backed purely by S3, R2, or HTTP <code>Range</code> object storage.</strong></p>
</div>

---

**Buckseek** eliminates always-on search clusters for read-heavy, sporadic, or multi-tenant workloads. Built on a single Rust core with idiomatic SDKs for **Node / Bun / Deno**, **Cloudflare Workers**, **Python**, **Go**, and **Rust**.

- **Hybrid BM25F + Vector Search:** Combines true multi-field BM25F ranking (Porter-style English stemming, prefix/wildcard matching, Damerau-Levenshtein typo tolerance, and `<mark>` snippets) with semantic ANN vector search (IVF-SQ8 / BQ1 / PQ8 / F16) fused via Reciprocal Rank Fusion (RRF) or weighted sum.
- **HTTP `Range`-Native Index Layout:** Queries execute in ~80–250ms cold (2 RTT cold, 0 RTT warm) using ≤ 6 coalesced `Range` GET requests—zero full-index downloads, zero RAM-heavy servers.
- **Zero-Coordinator Incremental Updates:** New document batches append as immutable `.bidx` delta segments (`segments/delta/`) committed via S3/R2 conditional writes (`If-Match`), with client-side write batching (`queueUpsert` / `flush`) and threshold-triggered auto-compaction.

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

**Stability:** Buckseek is currently **pre-1.0 (`0.1.0`) / alpha**. Wire Format v1 (`.bidx`, `.cbook`, `.tomb`, `format.json`, `manifests/head.json`) is functional and verified across Rust, Node 22, Bun, Cloudflare Workers WASM, Go, Python, and live MinIO S3 CI tests, though minor API adjustments may occur before `1.0.0`. Prebuilt npm packages and release tarballs are published on `v*` git tags via `.github/workflows/release.yml`.

**Known Limits:**
- **Batch-oriented writes:** Optimized for read-heavy and sporadic workloads; high-frequency single-document writes should use `queueUpsert()` / `flush()` to avoid excessive delta segments.
- **Per-segment fuzzy & prefix scan:** Prefix and Damerau-Levenshtein fuzzy lookups scan the field's FST stream with edit-distance bounds; very large vocabularies may see higher CPU latency with `fuzzyMaxEdits > 1`.
- **Single-language stemmer:** The built-in stemmer targets English ASCII words (short tokens, digit-bearing identifiers like `r2`/`s3`/`sq8`, and non-ASCII words are preserved verbatim).
- **WASM / HTTP read-only constraints:** Browser and HTTP/CDN transports are strictly read-only (`ERR_READ_ONLY`), and Cloudflare Workers isolates default to a 24 MiB LRU cache.
- **Auto-compaction under heavy contention:** Threshold-triggered auto-compaction is best-effort; if another writer wins the `manifests/head.json` CAS swap during compaction, the upsert remains committed with `compacted: false`.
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
