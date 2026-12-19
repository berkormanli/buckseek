# Buckseek System Architecture

This document covers Buckseek's internal crates, indexing & compaction pipelines, HTTP `Range` query execution, and Cloudflare Workers execution model.

---

## 1. Component Architecture

```mermaid
flowchart TB
    subgraph SDKs["Language SDKs"]
        TS["TypeScript (Node/Bun/Deno)"]
        CFW["Cloudflare Workers (WASM + R2)"]
        PY["Python (PyO3 + NumPy)"]
        GO["Go (CGO)"]
        RS["Rust Crate"]
    end

    subgraph Core["Rust Workspace"]
        Q["buckseek-query\nHybrid Planner, BM25F, IVF-SQ8/PQ, RRF Fusion"]
        I["buckseek-index\nTokenizer, K-Means Trainer, .bidx Builder, Compactor"]
        C["buckseek-core\nWire Codecs, FST, SIMD Math, RoaringBitmaps"]
        S["buckseek-storage\nRange ObjectStore (S3, R2, HTTP CDN, LRU Cache)"]
    end

    subgraph Storage["Static Persistence"]
        CACHE["In-Memory / Disk LRU\n(Directories + Hot Clusters)"]
        S3["S3 / R2 / Static HTTP CDN\n(.bidx, .cbook, head.json)"]
    end

    TS & CFW & PY & GO & RS --> Q & I
    Q & I --> C --> S
    S --> CACHE & S3
```

---

## 2. Crate Responsibilities

| Crate | Responsibility |
| :--- | :--- |
| **`buckseek-core`** | Pure, WASM-compatible wire format codecs, SIMD/portable cosine/dot/L2 kernels, SQ8/PQ quantizers, Unicode/BM25 tokenizer, RoaringBitmap filter evaluators. |
| **`buckseek-storage`** | Async `RangeStore` trait (`get_range`, `put_if_match`, `put_if_not_exists`) with implementations for `object_store` (S3/R2), raw HTTP CDN (read-only), Cloudflare R2 JS bridge, and bounded LRU block cache. |
| **`buckseek-index`** | In-memory segment builder, k-means IVF centroid trainer, `.bidx` writer, tombstone manager, and background/CLI segment compactor. |
| **`buckseek-query`** | Stateless hybrid query engine: manifest/directory loader, parallel `Range` batcher (coalescing adjacent byte ranges), BM25 + ANN scorers, pre-filter/post-filter planner, and RRF / weighted-sum rank fusion. |
| **`buckseek-ffi`** | Stable C-ABI exports (`cbindgen`) for Go and C consumers. |

---

## 3. Query Execution Pipeline (2-RTT Cold, 0-RTT Warm)

```mermaid
sequenceDiagram
    participant App
    participant Query as buckseek-query
    participant Cache as Local LRU Cache
    participant R2 as S3 / R2 Bucket

    App->>Query: search({ text, vector, filter, topK: 10 })
    Query->>Cache: Get head.json + Segment Directories
    alt Cold Start
        Cache->>R2: Range GET Directory + Centroids (1 RTT)
        R2-->>Cache: FST Term Map + IVF Centroids
    end
    Note over Query: Select top nprobe IVF clusters<br/>+ FST posting block offsets<br/>+ Filter bitmap offsets
    Query->>R2: Parallel Coalesced Range GETs (1 RTT)
    R2-->>Query: Quantized Vectors + BM25 Postings + Filter Bitmaps
    Note over Query: Score BM25 + ANN in RAM<br/>Apply Filter + RRF Fusion -> Top 10 IDs
    Query->>R2: Parallel Range GET Doc Store Blocks (1 RTT)
    R2-->>Query: Stored Metadata & Snippets
    Query-->>App: Top 10 Ranked Hits
```

### Latency Optimizations
* **Range Coalescing:** If two needed blocks are within 16 KiB of each other, `buckseek-storage` merges them into a single HTTP `Range` request to cut request overhead.
* **Two-Stage Reranking (Optional):** Store compact binary/SQ8 vectors in Section 1 for fast recall (top-100), then optionally rerank top-100 using full `f16`/`f32` vectors fetched alongside Doc Store blocks.
* **Small-Segment Fast Path:** Delta segments with < 2,000 docs skip IVF clustering and store a single contiguous flat quantized block fetched in 1 `Range` GET.

---

## 4. Cloudflare Workers Execution

Cloudflare Workers are an ideal runtime for Buckseek:
* **Zero Cold-Start Infrastructure:** The `@buckseek/wasm` bundle is < 400 KB gzipped.
* **Native R2 Binding:** Uses `env.BUCKET.get(key, { range: { offset, length } })` directly inside Cloudflare's network (single-digit ms per range read).
* **Isolate Memory Cache:** Segment directories and IVF centroids stay warm in isolate memory across requests; hot vector clusters can also be cached in Cloudflare's edge `caches.default`.
