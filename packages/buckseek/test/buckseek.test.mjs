import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { openIndex, BuckseekError } from "../src/index.mjs";

function createMockR2Bucket() {
  const objects = new Map();
  let seq = 1;
  let rangeGets = 0;

  function makeBody(bytes, etag) {
    return {
      httpEtag: etag,
      etag,
      async arrayBuffer() {
        return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
      },
    };
  }

  return {
    get rangeGets() {
      return rangeGets;
    },
    resetStats() {
      rangeGets = 0;
    },
    async get(key, options) {
      const rec = objects.get(key);
      if (!rec) return null;
      if (options?.onlyIf?.etagDoesNotMatch && rec.etag === options.onlyIf.etagDoesNotMatch) {
        return { httpEtag: rec.etag, etag: rec.etag };
      }
      if (options?.range) {
        rangeGets++;
        if (typeof options.range.offset === "number") {
          const start = options.range.offset;
          const end = Math.min(rec.bytes.length, start + options.range.length);
          return makeBody(rec.bytes.subarray(start, end), rec.etag);
        }
        if (typeof options.range.suffix === "number") {
          const start = Math.max(0, rec.bytes.length - options.range.suffix);
          return makeBody(rec.bytes.subarray(start), rec.etag);
        }
      }
      return makeBody(rec.bytes, rec.etag);
    },
    async put(key, value, options) {
      const existing = objects.get(key);
      if (options?.onlyIf?.etagDoesNotMatch === "*" && existing) return null;
      if (options?.onlyIf?.etagMatches && existing?.etag !== options.onlyIf.etagMatches) {
        return null;
      }
      const bytes = value instanceof Uint8Array ? new Uint8Array(value) : new Uint8Array(value);
      const etag = `"r2-${seq++}"`;
      objects.set(key, { bytes, etag });
      return { httpEtag: etag, etag };
    },
    async delete(key) {
      objects.delete(key);
    },
  };
}

function startRangeServer(rootDir) {
  let rangeHits = 0;
  const server = http.createServer((req, res) => {
    const key = (req.url || "/").replace(/^\/+/, "");
    const file = path.join(rootDir, key);
    if (!fs.existsSync(file) || fs.statSync(file).isDirectory()) {
      res.writeHead(404).end();
      return;
    }
    const data = fs.readFileSync(file);
    const stat = fs.statSync(file);
    const etag = `"sz-${stat.size}-${Math.floor(stat.mtimeMs)}"`;
    if (req.headers["if-none-match"] === etag) {
      res.writeHead(304, { ETag: etag }).end();
      return;
    }
    const range = req.headers.range;
    if (range && range.startsWith("bytes=")) {
      rangeHits++;
      const spec = range.slice(6);
      let start, end;
      if (spec.startsWith("-")) {
        const suf = Number(spec.slice(1));
        start = Math.max(0, data.length - suf);
        end = data.length - 1;
      } else {
        const [a, b] = spec.split("-");
        start = Number(a);
        end = b ? Math.min(data.length - 1, Number(b)) : data.length - 1;
      }
      const slice = data.subarray(start, end + 1);
      res.writeHead(206, {
        ETag: etag,
        "Accept-Ranges": "bytes",
        "Content-Range": `bytes ${start}-${end}/${data.length}`,
        "Content-Length": slice.length,
      });
      res.end(slice);
      return;
    }
    res.writeHead(200, { ETag: etag, "Accept-Ranges": "bytes", "Content-Length": data.length });
    res.end(data);
  });
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      resolve({
        url: `http://127.0.0.1:${server.address().port}`,
        get rangeHits() {
          return rangeHits;
        },
        reset() {
          rangeHits = 0;
        },
        close: () => new Promise((r) => server.close(r)),
      });
    });
  });
}

test("native backend hybrid search, fusion modes, filters, overwrite, compact, errors", async () => {
  const idx = await openIndex({
    bucket: "memory://ts-test",
    dimensions: 4,
    metric: "cosine",
    quantization: "sq8",
  });
  assert.equal(idx.backend, "native");

  const up = await idx.upsert([
    {
      id: "doc-1",
      text: "Disaggregated SQLite storage on Cloudflare R2 with HTTP Range reads",
      vector: new Float32Array([1, 0, 0, 0]),
      metadata: { category: "storage", year: 2026, tags: ["r2", "rust"] },
    },
    {
      id: "doc-2",
      text: "Hybrid BM25 and vector search fused via reciprocal rank fusion",
      vector: new Float32Array([0.8, 0.2, 0, 0]),
      metadata: { category: "search", year: 2025, tags: ["wasm"] },
    },
  ]);
  assert.equal(up.docsIndexed, 2);

  // Hybrid RRF + exact filter
  const hits = await idx.search({
    text: "SQLite R2 range reads",
    vector: [1, 0, 0, 0],
    filter: { category: "storage", year: { $gte: 2026 } },
    topK: 5,
    fusion: { mode: "rrf", k: 60 },
  });
  assert.equal(hits.length, 1);
  assert.equal(hits[0].id, "doc-1");

  // BM25-only & includeMetadata: false
  const bm25Only = await idx.search({
    text: "reciprocal rank fusion",
    includeMetadata: false,
    topK: 5,
  });
  assert.equal(bm25Only[0].id, "doc-2");
  assert.equal(bm25Only[0].metadata, undefined);

  // Weighted fusion + $in / $or filter
  const weighted = await idx.search({
    text: "SQLite",
    vector: [0.8, 0.2, 0, 0],
    fusion: { mode: "weighted", alpha: 0.5 },
    filter: { $or: [{ category: "storage" }, { category: "search" }] },
  });
  assert.equal(weighted.length, 2);

  // Overwrite deduplication
  await idx.upsert([
    {
      id: "doc-1",
      text: "Updated storage document",
      vector: [0, 1, 0, 0],
      metadata: { category: "storage", year: 2027 },
    },
  ]);
  const updated = await idx.search({ text: "Updated", topK: 5 });
  assert.equal(updated.length, 1);
  assert.equal(updated[0].metadata.year, 2027);
  const old = await idx.search({ text: "SQLite", topK: 5 });
  assert.equal(old.length, 0);

  // Delete & compact
  const del = await idx.delete(["doc-1"]);
  assert.equal(del.deletedCount, 1);
  const comp = await idx.compact();
  assert.equal(comp.totalDocs, 1);
  assert.equal(comp.reclaimedDocs, 2); // 1 overwritten + 1 deleted

  // refresh returns false when unchanged
  assert.equal(await idx.refresh(), false);

  // Dimension mismatch error code
  await assert.rejects(
    () => idx.search({ vector: [1, 0] }),
    (err) => err instanceof BuckseekError && err.code === "ERR_DIMENSION_MISMATCH"
  );
});

test("wasm backend with mock Cloudflare R2Bucket range binding and refresh", async () => {
  const r2 = createMockR2Bucket();
  const writer = await openIndex({
    bucket: r2,
    prefix: "docs-index",
    dimensions: 4,
    metric: "cosine",
  });
  assert.equal(writer.backend, "wasm");

  await writer.upsert([
    {
      id: "w-1",
      text: "Cloudflare Workers WASM hybrid search on R2 range reads",
      vector: [0.9, 0.1, 0, 0],
      metadata: { runtime: "workers", year: 2026 },
    },
    {
      id: "w-2",
      text: "Python PyO3 zero copy NumPy vector bindings",
      vector: [0, 1, 0, 0],
      metadata: { runtime: "python", year: 2025 },
    },
  ]);

  const reader = await openIndex({
    bucket: r2,
    prefix: "docs-index",
    readOnly: true,
  });

  r2.resetStats();
  const hits = await reader.search({
    text: "workers r2 range",
    vector: [0.9, 0.1, 0, 0],
    filter: { runtime: "workers" },
    topK: 5,
  });
  assert.equal(hits.length, 1);
  assert.equal(hits[0].id, "w-1");
  assert.ok(r2.rangeGets > 0 && r2.rangeGets <= 6, `expected 1..6 R2 range gets, got ${r2.rangeGets}`);

  // Warm query uses LRU cache -> 0 Range GETs
  r2.resetStats();
  await reader.search({
    text: "workers r2 range",
    vector: [0.9, 0.1, 0, 0],
    filter: { runtime: "workers" },
    topK: 5,
  });
  assert.equal(r2.rangeGets, 0);

  // Conditional refresh via etagDoesNotMatch
  assert.equal(await reader.refresh(), false);
  await writer.upsert([{ id: "w-3", text: "new edge doc", vector: [0, 0, 1, 0] }]);
  assert.equal(await reader.refresh(), true);

  // Read-only enforcement on R2 reader
  await assert.rejects(
    () => reader.delete(["w-1"]),
    (err) => err instanceof BuckseekError && err.code === "ERR_READ_ONLY"
  );
});

test("wasm openHttp against real HTTP/1.1 Range server (206, 304, ERR_READ_ONLY)", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "buckseek-wasm-http-"));
  const srv = await startRangeServer(dir);
  try {
    const writer = await openIndex({
      bucket: `file://${dir}`,
      dimensions: 4,
      metric: "cosine",
    });
    await writer.upsert([
      { id: "h-1", text: "served over wasm fetch range requests", vector: [1, 0, 0, 0], metadata: { cdn: true } },
    ]);

    const httpReader = await openIndex({
      bucket: srv.url,
      forceBackend: "wasm",
    });
    assert.equal(httpReader.backend, "wasm");

    srv.reset();
    const hits = await httpReader.search({ text: "fetch range", vector: [1, 0, 0, 0], topK: 5 });
    assert.equal(hits.length, 1);
    assert.equal(hits[0].id, "h-1");
    assert.ok(srv.rangeHits > 0 && srv.rangeHits <= 6, `expected 1..6 HTTP range hits, got ${srv.rangeHits}`);

    // Warm search hits isolate LRU cache
    srv.reset();
    await httpReader.search({ text: "fetch range", vector: [1, 0, 0, 0], topK: 5 });
    assert.equal(srv.rangeHits, 0);

    // 304 Not Modified refresh
    assert.equal(await httpReader.refresh(), false);

    // Write rejected with ERR_READ_ONLY
    await assert.rejects(
      () => httpReader.upsert([{ id: "nope", text: "blocked" }]),
      (err) => err instanceof BuckseekError && err.code === "ERR_READ_ONLY"
    );
  } finally {
    await srv.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("native backend persists across reopen on file:// URI with PQ8", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "buckseek-ts-"));
  const uri = `file://${dir}`;
  try {
    const writer = await openIndex({
      bucket: uri,
      dimensions: 4,
      metric: "cosine",
      quantization: "pq8",
    });
    await writer.upsert([
      { id: "p-1", text: "persisted segment on local disk", vector: [1, 0, 0, 0], metadata: { ok: true } },
    ]);

    const reader = await openIndex({ bucket: uri, readOnly: true });
    const hits = await reader.search({ text: "persisted disk", vector: [1, 0, 0, 0], topK: 3 });
    assert.equal(hits.length, 1);
    assert.equal(hits[0].id, "p-1");

    await assert.rejects(
      () => reader.compact(),
      (err) => err instanceof BuckseekError && err.code === "ERR_READ_ONLY"
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("BM25F multi-field search, stemming, fuzzy, snippets, write batching, and auto-compaction", async () => {
  const idx = await openIndex({
    bucket: "memory://bm25f-batch",
    dimensions: 4,
    writeBatchSize: 2,
    compactionThreshold: 2,
    autoCompact: true,
  });

  // Write batching: 1st doc stays buffered, 2nd flushes automatically
  const r1 = await idx.queueUpsert([
    {
      id: "doc-a",
      fields: {
        title: "Segment Compaction Design",
        body: "Buckseek indexes documents and compacts delta segments cleanly.",
      },
    },
  ]);
  assert.equal(r1, null);
  assert.equal(await idx.pendingCount(), 1);

  const r2 = await idx.queueUpsert([
    {
      id: "doc-b",
      fields: {
        title: "General Architecture Notes",
        body: "Brief mention of compaction and compaction cleanup in background notes.",
      },
    },
  ]);
  assert.ok(r2);
  assert.equal(r2.docsIndexed, 2);
  assert.equal(await idx.pendingCount(), 0);

  // Title-weighted BM25F hit wins + highlighted snippet returned
  const hits = await idx.search({ text: "compaction", topK: 5 });
  assert.equal(hits.length, 2);
  assert.equal(hits[0].id, "doc-a");
  assert.ok(hits[0].snippet && hits[0].snippet.includes("<mark>"));

  // Fuzzy typo match ("bucksek" -> "buckseek")
  const fuzzyHits = await idx.search({ text: "bucksek", topK: 5 });
  assert.equal(fuzzyHits.length, 1);
  assert.equal(fuzzyHits[0].id, "doc-a");

  // Extra upserts trigger non-blocking background auto-compaction when delta count > compactionThreshold (2)
  await idx.upsert([{ id: "doc-c", fields: { title: "One", body: "alpha" } }]);
  const res = await idx.upsert([{ id: "doc-d", fields: { title: "Two", body: "beta" } }]);
  assert.equal(res.needsCompaction, true);
  assert.equal(res.compactionScheduled, true);
  const bg = await idx.waitForCompaction();
  assert.ok(bg);
  assert.equal(bg.totalDocs, 4);

  // Explicit flush on empty queue returns 0 docsIndexed
  const noop = await idx.flush();
  assert.equal(noop.docsIndexed, 0);
});

test("Turkish analyzer preserves locale-aware case folding without English stemming", async () => {
  const idx = await openIndex({
    bucket: "memory://turkish-analyzer",
    dimensions: 4,
    analyzer: "turkish",
  });
  await idx.upsert([
    { id: "tr-1", fields: { title: "İSTANBUL", body: "İSTANBUL ve IŞIK hızında kitaplar." } },
    { id: "tr-2", fields: { title: "ISIK", body: "Karanlıkta ısık deneyi." } },
  ]);
  const hits = await idx.search({ text: "istanbul", topK: 5 });
  assert.equal(hits.length, 1);
  assert.equal(hits[0].id, "tr-1");
  assert.ok(hits[0].snippet && hits[0].snippet.includes("<mark>İSTANBUL</mark>"));

  const dotless = await idx.search({ text: "ısık", fuzzyMaxEdits: 0, topK: 5 });
  assert.equal(dotless.length, 1);
  assert.equal(dotless[0].id, "tr-2");
});
