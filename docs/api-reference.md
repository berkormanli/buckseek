# Buckseek API Reference (Unified Cross-Language Contract)

---

## 1. Configuration (`IndexConfig`)

| Option | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `bucket` | `string \| R2Bucket \| HttpUrl` | *(required)* | S3 URI (`s3://bucket/prefix`), Cloudflare `R2Bucket`, or read-only HTTP/CDN base URL. |
| `endpoint` | `string?` | `undefined` | Custom S3/R2/MinIO endpoint. |
| `dimensions` | `number` | *(required on init)* | Vector dimensionality (e.g., `384`, `768`, `1536`). |
| `metric` | `"cosine" \| "dot" \| "l2"` | `"cosine"` | Distance metric. |
| `quantization` | `"sq8" \| "bq1" \| "pq8" \| "f16"` | `"sq8"` | On-disk vector compression format. |
| `maxCacheBytes` | `number` | `134217728` (128 MiB) / `25165824` (24 MiB on Workers) | Bounded LRU cache for directories and blocks. |
| `readOnly` | `boolean` | `false` | Disables `upsert`, `delete`, and `compact`. |

---

## 2. Core Operations

### `openIndex(config) -> Index`
Loads `format.json` and `manifests/head.json` (or initializes a new index if empty and writable).

### `index.upsert(docs: Document[]) -> UpsertResult`
Writes a new immutable `.bidx` delta segment to S3/R2 and atomically advances `manifests/head.json` via `If-Match`.
```typescript
interface Document {
  id: string;
  text?: string;
  vector?: Float32Array | number[];
  metadata?: Record<string, string | number | boolean | string[]>;
}
```

### `index.delete(ids: string[]) -> DeleteResult`
Appends matching internal doc IDs to a new RoaringBitmap tombstone object and CAS-updates `head.json`.

### `index.search(query: SearchQuery) -> SearchHit[]`
Executes keyword-only, vector-only, or hybrid search via parallel HTTP `Range` GETs.
```typescript
interface SearchQuery {
  text?: string;
  vector?: Float32Array | number[];
  filter?: Record<string, unknown>; // eq, in, range ($gte, $lte), $and, $or
  topK?: number;                    // default: 10
  nprobe?: number;                  // IVF clusters to probe (default: 8)
  fusion?: { mode: "rrf"; k?: number } | { mode: "weighted"; alpha: number };
  includeMetadata?: boolean;        // default: true
}

interface SearchHit {
  id: string;
  score: number;
  bm25Score?: number;
  vectorScore?: number;
  metadata?: Record<string, unknown>;
}
```

### `index.refresh() -> boolean`
Performs a conditional `GET manifests/head.json` (`If-None-Match`); returns `true` if a newer generation was loaded.

### `index.compact(options?) -> CompactResult`
Merges `base_segments + delta_segments` (dropping tombstones), retrains IVF centroids if doc count grew >2×, and CAS-swaps `head.json`.

---

## 3. Error Taxonomy

| Code | Meaning |
| :--- | :--- |
| `ERR_DIMENSION_MISMATCH` | Query or document vector length does not match `format.json`. |
| `ERR_CAS_CONFLICT` | Manifest CAS retry budget exhausted under extreme concurrent writes. |
| `ERR_CORRUPT_BLOCK` | CRC-32C mismatch on fetched `.bidx` range. |
| `ERR_READ_ONLY` | Write attempted against a `readOnly` or HTTP-only index. |
| `ERR_STORAGE` | Underlying S3/R2/HTTP error. |

---

## 4. Multi-Language Examples

### Rust
```rust
let idx = buckseek::open_index(IndexConfig::s3("s3://bucket/kb").dimensions(1536)).await?;
let hits = idx.search(SearchQuery::hybrid("rust wasm", &query_vec).top_k(10)).await?;
```

### Python
```python
from buckseek import open_index
idx = open_index(bucket="s3://bucket/kb", dimensions=1536)
hits = idx.search(text="rust wasm", vector=query_np_array, top_k=10)
```

### Go
```go
idx, err := buckseek.OpenIndex(ctx, buckseek.Config{Bucket: "s3://bucket/kb", Dimensions: 1536})
hits, err := idx.Search(ctx, buckseek.Query{Text: "rust wasm", Vector: vec, TopK: 10})
```
