#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_NET_OFFLINE=true CARGO_TARGET_DIR="$PWD/target"
export UV_CACHE_DIR="$PWD/.cache/uv" UV_OFFLINE=true PYTHONPATH="$PWD"
export RAYON_NUM_THREADS=1 OMP_NUM_THREADS=1 OPENBLAS_NUM_THREADS=1
export VECLIB_MAXIMUM_THREADS=1 NUMBA_NUM_THREADS=1
samples=$(mktemp -d)
trap 'rm -rf "$samples"' EXIT
export RISK_KERNEL_STAT_EXPORT="$samples"
features=()
output=reports/stat-campaign.json
if [[ "${1:-}" == --accelerate ]]; then
  shift
  export RISK_KERNEL_STAT_ACCELERATE=1
  features=(--features accelerate)
  output=experiments/results/accelerate-stat-campaign.json
else
  unset RISK_KERNEL_STAT_ACCELERATE
fi
if [[ ${#features[@]} -gt 0 ]]; then
  cargo test --offline --locked --release -p riskkernel-simulation "${features[@]}" \
    tests::emit_campaign_samples -- --ignored --exact
else
  cargo test --offline --locked --release -p riskkernel-simulation \
    tests::emit_campaign_samples -- --ignored --exact
fi
uv run --frozen python scripts/stat_campaign.py "$samples" "${1:-$output}"
