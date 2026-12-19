<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="branding-pack/lockup/svg/buckseek-lockup-color-dark.svg">
    <img alt="buckseek" src="branding-pack/lockup/svg/buckseek-lockup-color.svg" height="64">
  </picture>
  <p><strong>Zero-server hybrid BM25 + vector search engine backed purely by S3, R2, or HTTP <code>Range</code> object storage.</strong></p>
</div>

---

**Buckseek** eliminates always-on search clusters for read-heavy, sporadic, or multi-tenant workloads. Built on a single Rust core with idiomatic SDKs for **Node / Bun / Deno**, **Cloudflare Workers**, **Python**, **Go**, and **Rust**.

- **Hybrid BM25 + Vector Search:** Combines exact keyword ranking (BM25F inverted index) with semantic ANN vector search (IVF-SQ8 / BQ1 / PQ8 / F16) fused via Reciprocal Rank Fusion (RRF) or weighted sum.
- **HTTP `Range`-Native Index Layout:** Queries execute in ~80–250ms cold (2 RTT cold, 0 RTT warm) using ≤ 6 coalesced `Range` GET requests—zero full-index downloads, zero RAM-heavy servers.
- **Zero-Coordinator Incremental Updates:** New document batches append as immutable `.bidx` delta segments (`segments/delta/`) committed via S3/R2 conditional writes (`If-Match`) and periodically compacted.

---

## Documentation Index

| Document | Purpose |
| :--- | :--- |
| [Wire Format v1](docs/wire-format-v1.md) | Bucket layout, `.bidx` binary segment layout (BM25 postings + quantized vector clusters + trailer), manifests, and CAS rules. |
| [Architecture](docs/architecture.md) | Crate boundaries, indexing pipeline, HTTP `Range` query execution, RRF hybrid fusion, caching, and Cloudflare Workers execution. |
| [API Reference](docs/api-reference.md) | Unified cross-language API contract (`openIndex`, `upsert`, `search`, `compact`, errors) for TypeScript, Rust, Python, and Go. |
| [Implementation Roadmap](docs/implementation-roadmap.md) | Phased engineering milestones (M0–M4), deliverables, and acceptance criteria. |
| [Development Guide](docs/development-guide.md) | Toolchain setup (`cargo`, `pnpm`, `napi-rs`, `wasm-pack`, `maturin`, `go`), local MinIO/R2 testing, and benchmarks. |

---

## Quick Taste

```typescript
import { openIndex } from "buckseek";

const index = await openIndex({
  bucket: "s3://my-bucket/docs-index", // or Cloudflare R2Bucket binding
  dimensions: 1536,
  metric: "cosine",
});

// 1. Index documents (creates an immutable .bidx delta segment in S3/R2)
await index.upsert([
  {
    id: "doc-42",
    text: "Disaggregated SQLite storage on Cloudflare R2 with HTTP Range reads",
    vector: embeddingFloat32Array,
    metadata: { category: "storage", year: 2026 },
  },
]);

// 2. Hybrid BM25 + Vector search via ≤ 6 coalesced HTTP Range GETs (works in CF Workers!)
const hits = await index.search({
  text: "SQLite R2 range reads",
  vector: queryEmbedding,
  filter: { category: "storage" },
  topK: 10,
  fusion: { mode: "rrf", k: 60 },
});
```

---

## Target Runtimes

| Runtime | Package | Transport / Binding |
| :--- | :--- | :--- |
| **Rust** | `buckseek` | Native (`object_store` + NEON/portable distance kernels) |
| **Node / Bun / Deno** | `buckseek` (`@buckseek/native`) | NAPI-RS native addon |
| **Cloudflare Workers** | `buckseek` (`@buckseek/wasm`) | WASM + native `R2Bucket` range binding |
| **Python** | `buckseek` | PyO3 / Maturin wheels (with `ctypes` FFI bridge & NumPy support) |
| **Go** | `github.com/buckseek/buckseek-go` | CGO (`buckseek-ffi`) |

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
