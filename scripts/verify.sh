#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_NET_OFFLINE=true
export CARGO_TARGET_DIR="$PWD/target"
export UV_CACHE_DIR="${UV_CACHE_DIR:-$PWD/.cache/uv}"
export UV_OFFLINE=true
expected=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
compiler=$(rustc -vV)
printf '%s\n' "$compiler"
grep -qx "release: $expected" <<< "$compiler"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --release --locked
cargo build --release --locked
uv run --frozen pytest reference/python
scripts/cli_smoke.sh
uv run --frozen python -B scripts/check_synthetic_stress.py
replay_dir=$(mktemp -d)
trap 'rm -rf "$replay_dir"' EXIT
cargo test --release --locked -p riskkernel-incremental long_replay_reports_pre_rebuild_drift -- --nocapture \
  | sed -n 's/^RISK_KERNEL_REPLAY_EVIDENCE=//p' > "$replay_dir/rust.json"
uv run --frozen python -m reference.python.replay_check "$replay_dir/rust.json" "$replay_dir/python.json"
printf 'Independent Python replay checkpoints passed.\n'
if [[ "$(uname -s)" = Darwin ]]; then
    libraries=$(otool -L target/release/riskkernel)
    printf '%s\n' "$libraries"
    awk 'NR > 1 && $1 !~ /^\/(usr\/lib|System\/Library)\// { bad=1 } END { exit bad || NR < 2 }' <<< "$libraries"
fi

if [[ "$(uname -m)" = arm64 && "$(uname -s)" = Darwin ]]; then
    cargo clippy --workspace --all-targets --locked --features riskkernel-cli/accelerate -- -D warnings
    cargo test --release --locked -p riskkernel-simulation --features accelerate
    cargo build --release --locked -p riskkernel-cli --features accelerate
    target/release/riskkernel simulate --case datasets/demo --engine asset --backend accelerate --scenarios 1024 > /dev/null
    libraries=$(otool -L target/release/riskkernel)
    printf '%s\n' "$libraries"
    awk 'NR > 1 && $1 !~ /^\/(usr\/lib|System\/Library)\// { bad=1 } END { exit bad || NR < 2 }' <<< "$libraries"
fi
