#!/usr/bin/env bash
set -euo pipefail

echo "=== Buckseek Distance Kernel Benchmarks ==="
cargo bench -p buckseek-core

echo ""
echo "=== Buckseek 10k-doc (384-dim) IVF-SQ8 Benchmark ==="
cargo run --release -p buckseek-cli -- bench --docs 10000 --dims 384 --queries 30
