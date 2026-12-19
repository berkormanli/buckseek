#!/usr/bin/env bash
set -euo pipefail

echo "=== 1/6 Rust Workspace Tests (all features, incl. proptest fuzzing, CLI E2E, HTTP Range, LocalFs, PQ8) ==="
cargo test --workspace --all-features

echo ""
echo "=== 2/6 WASM Target Check (wasm32-unknown-unknown) ==="
cargo check --target wasm32-unknown-unknown \
  -p buckseek-core \
  -p buckseek-storage \
  -p buckseek-index \
  -p buckseek-query \
  -p buckseek-wasm

echo ""
echo "=== 3/6 TypeScript SDK Tests — Node.js (Native NAPI + WASM R2Bucket + WASM HTTP Range + file://) ==="
pnpm --filter buckseek test

echo ""
echo "=== 4/6 TypeScript SDK Tests — Bun ==="
if command -v bun >/dev/null 2>&1; then
  pnpm --filter buckseek test:bun
else
  echo "SKIP: bun not installed"
fi

echo ""
echo "=== 5/6 Go SDK Tests (CGO buckseek-ffi) ==="
(cd bindings/go && go test -v ./...)

echo ""
echo "=== 6/6 Python SDK Tests (FFI + NumPy + Quantizations + file://) ==="
PYTHONPATH=bindings/python/python pytest bindings/python/tests -v

echo ""
echo "All Buckseek test suites passed!"
