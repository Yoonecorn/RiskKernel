#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
export UV_CACHE_DIR="${UV_CACHE_DIR:-$PWD/.cache/uv}" UV_OFFLINE=true
uv run --frozen python -m scripts.cli_smoke
