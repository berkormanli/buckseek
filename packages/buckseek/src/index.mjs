export class BuckseekError extends Error {
  constructor(code, message) {
    super(message);
    this.name = "BuckseekError";
    this.code = code;
  }
}

function normalizeVector(v) {
  if (!v) return undefined;
  return v instanceof Float32Array ? Array.from(v) : v;
}

function normalizeDocs(docs) {
  return docs.map((d) => ({
    ...d,
    vector: normalizeVector(d.vector),
  }));
}

function normalizeQuery(q) {
  return {
    ...q,
    vector: normalizeVector(q.vector),
  };
}

function wrapError(err) {
  if (err && typeof err === "object" && typeof err.code === "string" && err.code.startsWith("ERR_")) {
    return new BuckseekError(err.code, err.message ?? String(err));
  }
  const msg = err?.message ?? String(err);
  const match = msg.match(/^(ERR_[A-Z_]+):\s*(.*)$/s);
  if (match) {
    return new BuckseekError(match[1], match[2]);
  }
  return new BuckseekError("ERR_STORAGE", msg);
}

function isR2Bucket(b) {
  return b && typeof b === "object" && typeof b.get === "function" && typeof b.put === "function";
}

export class Index {
  constructor(handle, backend) {
    this._handle = handle;
    this.backend = backend;
  }

  async upsert(docs) {
    try {
      const raw = await this._handle.upsert(JSON.stringify(normalizeDocs(docs)));
      return JSON.parse(raw);
    } catch (e) {
      throw wrapError(e);
    }
  }

  async queueUpsert(docs) {
    try {
      const raw = await this._handle.queueUpsert(JSON.stringify(normalizeDocs(docs)));
      return raw == null ? null : JSON.parse(raw);
    } catch (e) {
      throw wrapError(e);
    }
  }

  async flush() {
    try {
      const raw = await this._handle.flush();
      return JSON.parse(raw);
    } catch (e) {
      throw wrapError(e);
    }
  }

  async pendingCount() {
    try {
      return await this._handle.pendingCount();
    } catch (e) {
      throw wrapError(e);
    }
  }

  async delete(ids) {
    try {
      const raw = await this._handle.delete(JSON.stringify(ids));
      return JSON.parse(raw);
    } catch (e) {
      throw wrapError(e);
    }
  }

  async search(query) {
    try {
      const raw = await this._handle.search(JSON.stringify(normalizeQuery(query)));
      return JSON.parse(raw);
    } catch (e) {
      throw wrapError(e);
    }
  }

  async refresh() {
    try {
      return await this._handle.refresh();
    } catch (e) {
      throw wrapError(e);
    }
  }

  async compact() {
    try {
      const raw = await this._handle.compact();
      return JSON.parse(raw);
    } catch (e) {
      throw wrapError(e);
    }
  }

  async waitForCompaction() {
    try {
      const raw = await this._handle.waitForCompaction();
      return raw == null ? null : JSON.parse(raw);
    } catch (e) {
      throw wrapError(e);
    }
  }

  async isCompacting() {
    try {
      return await this._handle.isCompacting();
    } catch (e) {
      throw wrapError(e);
    }
  }
}

export async function openIndex(config) {
  const { bucket, prefix = "", forceBackend, ...rest } = config;
  const wasmCfgJson = JSON.stringify(rest);
  const nativeCfgJson = JSON.stringify({
    ...rest,
    bucket: typeof bucket === "string" ? bucket : undefined,
  });

  if (isR2Bucket(bucket) || forceBackend === "wasm") {
    const wasmMod = await import("@buckseek/wasm");
    try {
      let handle;
      if (isR2Bucket(bucket)) {
        handle = await wasmMod.WasmIndex.openR2(bucket, prefix, wasmCfgJson);
      } else if (typeof bucket === "string" && (bucket.startsWith("http://") || bucket.startsWith("https://"))) {
        handle = await wasmMod.WasmIndex.openHttp(bucket, wasmCfgJson);
      } else {
        handle = await wasmMod.WasmIndex.openMemory(wasmCfgJson);
      }
      return new Index(handle, "wasm");
    } catch (e) {
      throw wrapError(e);
    }
  }

  try {
    const { createRequire } = await import("node:module");
    const require = createRequire(import.meta.url);
    const nativeMod = require("@buckseek/native");
    const handle = await nativeMod.NativeIndex.open(nativeCfgJson);
    return new Index(handle, "native");
  } catch (err) {
    // Transparently fall back to WASM if native addon isn't available on this runtime.
    const wasmMod = await import("@buckseek/wasm");
    try {
      const handle =
        typeof bucket === "string" && (bucket.startsWith("http://") || bucket.startsWith("https://"))
          ? await wasmMod.WasmIndex.openHttp(bucket, wasmCfgJson)
          : await wasmMod.WasmIndex.openMemory(wasmCfgJson);
      return new Index(handle, "wasm");
    } catch (e) {
      throw wrapError(e);
    }
  }
}
