#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build --release -p evolution-server --bins --example loadgen
python3 bench/real/run.py "$@"
