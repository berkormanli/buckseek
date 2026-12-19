# Buckseek Wire Format Specification (v2, v1 read-compatible)

**Status:** Wire Format v2 (readers accept v1 and v2)
**Scope:** Canonical S3/R2 bucket layout, `.bidx` static hybrid index segment binary encoding, manifest schema, and CAS update protocol.

---

## 1. Design Invariants

1. **Immutability:** All `.bidx` segments and `.cbook` codebooks are write-once. Queries reading an older manifest snapshot never observe torn data.
2. **Range-Read Friendly:** Every hot lookup structure (term dictionary, IVF centroid table, metadata filter bitmaps) is packed into compact, contiguous byte ranges addressed by a fixed 32-byte trailer at EOF.
3. **Endianness & Integrity:** All fixed-width integers are **Little-Endian (LE)**. Every compressed block carries a **CRC-32C** checksum.
4. **Compression:** Zstandard (`zstd`) for doc stores & postings; Scalar Quantization (`SQ8` / `BQ1`) or Product Quantization (`PQ`) for vectors.

---

## 2. Bucket Key Layout

```text
<prefix>
├── format.json                                # Immutable index schema (dims, metric, quantization)
├── manifests/
│   └── head.json                              # CAS-guarded pointer (If-Match ETag)
├── codebooks/
│   └── <cb_id_8hex>.cbook                     # Trained IVF centroids + PQ sub-quantizers
├── segments/
│   ├── base/<seg_id_16hex>.bidx               # Compacted base hybrid index segment
│   └── delta/<seg_id_16hex>.bidx              # Small immutable delta segments
└── tombstones/
    └── <gen_8hex>.tomb                        # RoaringBitmap of deleted internal doc IDs
```

### `format.json` (Created once with `If-None-Match: *`)

```json
{
  "spec_version": 2,
  "dimensions": 1536,
  "metric": "cosine",
  "vector_quantization": "sq8",
  "bm25": {
    "k1": 1.2,
    "b": 0.75,
    "tokenizer": "english_porter_v2",
    "analyzer": "english",
    "field_weights": { "title": 3.0, "body": 1.0, "text": 1.0 }
  },
  "block_size_bytes": 65536
}
```
- **Analyzers (`bm25.analyzer`):** `"english"` (ASCII lowercase + Porter-style English stemmer), `"simple"` (Unicode lowercase only, no stemming), or `"turkish"` (locale-aware `İ`→`i`, `I`→`ı`, `I\u{0307}`→`i` with no English stemming).
- **v1 Backwards Compatibility:** Readers accept `spec_version: 1` and `.bidx` header `version: 1`. Legacy v1 `format.json` files with `tokenizer: "unicode_default"` and no `analyzer` resolve to `"simple"`.
- **v2 Term Keys:** Section 2/5 FST keys are field-scoped (`"{field}\0{term}"`) and fuzzy queries use `fst::automaton::Levenshtein` (plus O(len) adjacent-transposition probes for 1-edit transpositions).

---

## 3. Hybrid Segment Binary Format (`.bidx`)

A `.bidx` file packs **all** search structures for a set of documents into a single immutable object optimized for 1–2 round trips of HTTP `Range` GETs:

```text
+-------------------------------------------------------------------+
| Header (48 bytes): Magic "BKSK", version, doc_count, flags        |
+-------------------------------------------------------------------+
| Section 1: Vector Cluster Blocks (IVF Lists, SQ8/PQ quantized)    |
|   [Cluster 0 Block] [Cluster 1 Block] ... [Cluster M-1 Block]     |
+-------------------------------------------------------------------+
| Section 2: BM25 Inverted Posting Blocks (Varint + Bitpacked)      |
|   [Term Block 0] [Term Block 1] ... [Term Block T-1]              |
+-------------------------------------------------------------------+
| Section 3: Metadata Filter Bitmaps (RoaringBitmaps per field/val) |
+-------------------------------------------------------------------+
| Section 4: Doc Store Blocks (zstd-compressed IDs + stored JSON)   |
+-------------------------------------------------------------------+
| Section 5: Compact Directory (FST Term Dict + Cluster Offset Map) |
+-------------------------------------------------------------------+
| Trailer (32 bytes, always EOF-32..EOF):                           |
|   dir_offset (u64), dir_len (u32), dir_crc32 (u32),               |
|   centroids_offset (u64), centroids_len (u32), magic_end "KSKB"   |
+-------------------------------------------------------------------+
```

### Why This Layout Minimizes S3/R2 Latency
1. **Bootstrap (1 small Range GET):** Fetch `dir_offset..EOF` (or cache it in RAM/Worker memory). Now the client holds the entire FST term-to-block map and IVF centroid table in memory.
2. **Query Phase (1 parallel batch of Range GETs):**
   * **Vector path:** Compute distances to IVF centroids in RAM → pick top `nprobe` clusters (e.g., 4–8) → fetch those exact byte ranges from Section 1 in parallel.
   * **BM25 path:** Look up query tokens in the FST → fetch only the matching posting blocks from Section 2 in parallel.
   * **Filter path:** Fetch matching RoaringBitmaps from Section 3 in the same parallel batch.
3. **Hydrate Top-K (1 parallel batch of Range GETs):** Fuse scores (RRF), take top-K doc IDs, fetch only their Doc Store blocks from Section 4.

---

## 4. Manifest Schema (`manifests/head.json`)

```json
{
  "spec_version": 2,
  "generation": 19,
  "total_docs": 250400,
  "codebook_key": "codebooks/00000001.cbook",
  "updated_at": 1766130000000,
  "base_segments": [
    {
      "id": "000000000000000f",
      "key": "segments/base/000000000000000f.bidx",
      "doc_count": 250000,
      "dir_offset": 184220100,
      "dir_len": 192400
    }
  ],
  "delta_segments": [
    {
      "id": "0000000000000013",
      "key": "segments/delta/0000000000000013.bidx",
      "doc_count": 400,
      "dir_offset": 412000,
      "dir_len": 4800
    }
  ],
  "tombstones_key": "tombstones/00000013.tomb"
}
```

### Atomic Commits (`If-Match` CAS)
1. Writer builds a new `.bidx` delta segment (and updated `.tomb` if deleting/updating existing IDs) and uploads them to S3/R2.
2. Writer updates `manifests/head.json` with `If-Match: <prev_etag>`.
3. On `412 Precondition Failed`, writer reloads `head.json`, merges the new delta pointer into `delta_segments[]`, and retries (optimistic concurrency).
4. When `delta_segments.length > compactionThreshold` (default 16), `compact()` merges `base + deltas - tombstones` into a new compacted `.bidx` base segment and CAS-swaps `head.json`.
