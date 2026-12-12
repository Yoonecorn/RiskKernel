# Build and verify RiskKernel

Run these commands from the source root. RiskKernel 1.0.1 pins Rust 1.98.0. The Python validation environment pins CPython 3.12.14 and packages in `uv.lock`. The workbench itself uses only the Python standard library.

## Set up dependencies

Install the requested Rust toolchain and components with `rustup`. Install `uv` for the optional Python reference tests. Prepare both caches while network access is available.

```sh
export CARGO_TARGET_DIR="$PWD/target"
export UV_CACHE_DIR="$PWD/.cache/uv"
rustup toolchain install 1.98.0 --profile minimal --component rustfmt --component clippy
cargo fetch --locked
uv sync --locked
```

For a machine with restricted networking, provision the toolchain and matching Cargo and uv caches in advance. Cargo and uv offline checks use dependencies already present in those caches.

## Run the full release verifier

From the source root with the dependencies provisioned, run `bash scripts/verify.sh`. It sets Cargo and uv to offline mode, runs the portable checks below, compares incremental replay with independent Python checkpoints, and checks the Accelerate backend on Apple Silicon. Run it in a clean checkout because it writes local build and cache files.

## Build and check the portable CLI

```sh
cargo fmt --all -- --check
cargo clippy --offline --workspace --all-targets --locked -- -D warnings
cargo test --offline --workspace --locked
cargo test --offline --release --workspace --locked
cargo build --offline --release --locked -p riskkernel-cli
uv run --offline --frozen pytest reference/python
uv run --offline --frozen python -m scripts.cli_smoke
python3.12 -B scripts/check_synthetic_stress.py
target/release/riskkernel --version
```

The test suite includes synthetic numerical, parsing, replay, simulation, and stress checks. The independent Python reference is a validation tool. The installed Rust executable does not need it for normal use. See [the workflow guide](workflows.md) for smoke commands. See the [manuscript PDF](https://github.com/Yoonecorn/RiskKernel/blob/e8ffee3eb098bdd1de23e1b1d2b1643137f6b1f2/docs/RiskKernel_Manuscript.pdf) for empirical methods and results.

The optional synthetic distribution campaign exports seeded samples and compares them with independent analytical distributions. Run `bash scripts/stat_campaign.sh target/stat-campaign.json` after provisioning the locked dependencies. On Apple Silicon, pass `--accelerate` before the output path to validate the Accelerate backend.

Install the executable from the source tree with `cargo install --offline --locked --path crates/riskkernel-cli`. To use the Python workbench with the installed executable, pass `--riskkernel "$(command -v riskkernel)"` and keep the workbench scripts from the same release.

Builds from a Git checkout record the checked-out commit in `metadata.build.git_commit`. When building from an archive with a known source revision, set `RISK_KERNEL_COMMIT` to that hexadecimal commit ID. The revision identifies the base commit of a checkout, including when it has uncommitted edits.

## Optional Apple Accelerate backend

On Apple Silicon with macOS 15 or later, place the feature-enabled build in a separate target directory. The documented portable binary remains in `target/release/`.

```sh
MACOSX_DEPLOYMENT_TARGET=15.0 CARGO_TARGET_DIR=target/accelerate cargo build --offline --release --locked \
  -p riskkernel-cli --features accelerate
target/accelerate/release/riskkernel simulate --case datasets/demo \
  --engine asset --backend accelerate --scenarios 1024 --seed 42
```

The portable and Accelerate backends share indexed scenario draws. The Accelerate projection may change floating-point reduction order across batch sizes. Match the backend and batch size when comparing exact exports. Release qualification used Apple Silicon. Build results and performance on other targets need their own verification.

## Runtime with local inputs

After installation, run the CLI against a local case directory. Launch the standard-library workbench with an absolute interpreter and executable path if the environment has a restricted `PATH`. Use `--hash-inputs` and `--no-diagnostics` for comparison-friendly CLI output. Keep input paths, configuration, and binary identity consistent when comparing reports byte for byte.
