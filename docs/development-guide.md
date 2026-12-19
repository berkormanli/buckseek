# Buckseek Development Guide

---

## 1. Prerequisites
- **Rust 1.82+** with `wasm32-unknown-unknown` target (`rustup target add wasm32-unknown-unknown`)
- **`wasm-pack`**, **Node 22+**, **`pnpm` 9+** (always use `pnpm`, never `npm`)
- **Python 3.10+ & `maturin`**, **Go 1.23+**
- **Docker** (optional, for local MinIO S3 integration tests)

## 2. Local S3 / R2 Test Setup
```bash
docker run -d --name buckseek-minio -p 9000:9000 \
  -e MINIO_ROOT_USER=minioadmin -e MINIO_ROOT_PASSWORD=minioadmin \
  quay.io/minio/minio server /data

export BUCKSEEK_TEST_ENDPOINT="http://127.0.0.1:9000"
export BUCKSEEK_TEST_BUCKET="buckseek-dev"
export AWS_ACCESS_KEY_ID="minioadmin"
export AWS_SECRET_ACCESS_KEY="minioadmin"
```

## 3. Build & Test Commands
```bash
# Rust core + benchmarks
cargo test --workspace
cargo bench -p buckseek-core

# TypeScript / NAPI / WASM (pnpm)
pnpm install
pnpm --filter @buckseek/native build
pnpm --filter @buckseek/wasm build
pnpm --filter buckseek test

# Python
cd bindings/python && maturin develop --release && pytest

# Go
cargo build --release -p buckseek-ffi && cd bindings/go && go test ./...
```

## 4. Engineering Conventions
1. **WASM-First Core:** `buckseek-core` and `buckseek-query` must compile cleanly to `wasm32-unknown-unknown` with zero OS/disk assumptions.
2. **Request-Count Budgets:** Every query integration test MUST assert an upper bound on HTTP `Range` request count (not just correctness) to prevent accidental N+1 regressions.
3. **Deterministic Quantization:** All IVF/SQ8 tests must seed PRNGs deterministically so golden `.bidx` conformance fixtures remain reproducible across platforms.
