#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build --release -p evolution-server --example loadgen
docker build -t "${BENCH_IMAGE:=evolution-rust:local}" .
export BENCH_IMAGE
python3 bench/real/run.py "$@"
