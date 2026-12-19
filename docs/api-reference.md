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
| `analyzer` | `"english" \| "simple" \| "turkish"` | `"english"` | Per-index text analyzer controlling locale-aware case folding (`İ`→`i`, `I`→`ı` for Turkish) and optional stemming (English only). |
| `maxCacheBytes` | `number` | `134217728` (128 MiB) / `25165824` (24 MiB on Workers) | Bounded LRU cache for directories and blocks. |
| `readOnly` | `boolean` | `false` | Disables `upsert`, `queueUpsert`, `flush`, `delete`, and `compact`. |
| `compactionThreshold` | `number` | `16` | Delta segment count threshold triggering non-blocking background auto-compaction after `upsert`. |
| `autoCompact` | `boolean` | `true` | Schedule background compaction on native runtimes when `delta_segments.len() > compactionThreshold`. |
| `writeBatchSize` | `number` | `0` | Buffer size for `queueUpsert()` before auto-flushing a single `.bidx` segment (`0` = flush immediately). |

---

## 2. Core Operations

### `openIndex(config) -> Index`
Loads `format.json` and `manifests/head.json` (or initializes a new index if empty and writable).

### `index.upsert(docs: Document[]) -> UpsertResult`
Writes a new immutable `.bidx` delta segment to S3/R2 and atomically advances `manifests/head.json` via `If-Match`. When `autoCompact` is `true` and delta count exceeds `compactionThreshold`, **schedules** background compaction without blocking the write (`compactionScheduled: true`).
```typescript
interface Document {
  id: string;
  text?: string;                    // Legacy single-field text (mapped to field "text")
  fields?: Record<string, string>;  // Multi-field BM25F text (e.g. { title, body })
  vector?: Float32Array | number[];
  metadata?: Record<string, string | number | boolean | string[]>;
}

interface UpsertResult {
  generation: number;
  segmentKey: string;
  docsIndexed: number;
  totalDocs: number;
  compactionScheduled: boolean;
  needsCompaction: boolean;
}
```

### `index.waitForCompaction() -> CompactResult | null`
Awaits any in-flight background auto-compaction task and refreshes the local manifest. Returns `null` if no compaction was running or if it lost a CAS race.

### `index.isCompacting() -> boolean`
Returns `true` while a background compaction task is active on this handle.

### `index.queueUpsert(docs: Document[]) -> UpsertResult | null`
Buffers documents client-side and flushes automatically into one `.bidx` segment once buffered count reaches `writeBatchSize` (or immediately if `writeBatchSize === 0`). Returns `null` when still buffering.

### `index.flush() -> UpsertResult`
Flushes all buffered documents from `queueUpsert()` into a single delta segment (safe no-op if buffer is empty).

### `index.pendingCount() -> number`
Returns the number of documents currently buffered by `queueUpsert()`.

### `index.delete(ids: string[]) -> DeleteResult`
Appends matching internal doc IDs to a new RoaringBitmap tombstone object and CAS-updates `head.json`.

### `index.search(query: SearchQuery) -> SearchHit[]`
Executes keyword-only (multi-field BM25F with Porter stemming, prefix/wildcard, Damerau-Levenshtein fuzzy matching, and `<mark>` snippets), vector-only, or hybrid search via parallel HTTP `Range` GETs.
```typescript
interface SearchQuery {
  text?: string;
  vector?: Float32Array | number[];
  filter?: Record<string, unknown>; // eq, in, range ($gte, $lte), $and, $or
  topK?: number;                    // default: 10
  nprobe?: number;                  // IVF clusters to probe (default: 8)
  fusion?: { mode: "rrf"; k?: number } | { mode: "weighted"; alpha: number };
  includeMetadata?: boolean;        // default: true
  fieldWeights?: Record<string, number>; // overrides default { title: 3.0, body: 1.0, text: 1.0 }
  prefixMatching?: boolean;         // default: true (also supports trailing `*` wildcards)
  fuzzyMaxEdits?: number;           // Damerau-Levenshtein distance (default: 1; 0 disables)
  includeSnippets?: boolean;        // default: true (`<mark>...</mark>` window)
}

interface SearchHit {
  id: string;
  score: number;
  bm25Score?: number;
  vectorScore?: number;
  metadata?: Record<string, unknown>;
  snippet?: string;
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

### Go (`github.com/berkormanli/buckseek/bindings/go`)
```go
import "github.com/berkormanli/buckseek/bindings/go"

idx, err := buckseek.OpenIndex(ctx, buckseek.Config{Bucket: "s3://bucket/kb", Dimensions: 1536})
hits, err := idx.Search(ctx, buckseek.Query{Text: "rust wasm", Vector: vec, TopK: 10})
```
