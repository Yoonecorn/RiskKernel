# RiskKernel 1.0.0

RiskKernel analyzes one-day portfolio risk and macro stress for linear US dollar stock and ETF portfolios. The Rust CLI and libraries share a portfolio accounting model across batch analysis, event replay, simulation, and stress. The Python Unified Macro Workbench compares multiple stress scenarios against the same holdings and reports position contributions, coverage, and scenario assumptions.

**[Read the manuscript (PDF)](docs/RiskKernel_Manuscript.pdf)** · **[Beginner user manual](docs/user-manual.md)**

## Capabilities

- Validate portfolio inputs and inspect gross, net, and position exposures.
- Estimate value at risk (VaR) and expected shortfall (ES) with historical returns, parametric models, or seeded simulation.
- Replay trades and price updates and reconcile incremental accounting against batch results.
- Compare historical endpoint moves, hypothetical price shocks, and conditional factor scenarios with Markdown or JSON output.

## Supported platform

RiskKernel 1.0.0 was qualified on **Apple Silicon macOS**. Build the portable CLI with Apple Command Line Tools and Rust **1.98.0**. The Workbench uses **CPython 3.12** and its standard library. The optional Accelerate backend targets macOS 15 or later on Apple Silicon. [Build and verification guide](docs/build-and-verify.md)

## Install and Quick Start

With repository access, install Apple Command Line Tools, rustup, and Python 3.12. Then run the following commands. The initial setup uses the network to obtain the source, toolchain, and locked Rust dependencies. The examples run locally. [Step-by-step setup](docs/user-manual.md#install-on-apple-silicon-macos)

```sh
git clone https://github.com/Yoonecorn/RiskKernel.git
cd RiskKernel
export CARGO_TARGET_DIR="$PWD/target"
rustup run --install 1.98.0 rustc --version
rustup run 1.98.0 cargo fetch --locked --target aarch64-apple-darwin
rustup run 1.98.0 cargo build --offline --release --locked -p riskkernel-cli
./target/release/riskkernel --version
./target/release/riskkernel exposure --case datasets/demo --no-diagnostics
./target/release/riskkernel risk --case datasets/demo --method historical \
  --confidence 0.95 --no-diagnostics
```

The fictional two-position portfolio has a $1,000 net asset value, $150 of gross exposure, and $50 of net exposure. Both one-day 95% historical VaR and ES round to $22.78. The four-day sample produces a thin-tail warning. [Five-minute Quick Start](docs/user-manual.md#five-minute-quick-start)

## Example macro risk analysis

The Workbench compares five scenarios for a fictional four-position portfolio with a $5,000 starting net asset value.

```sh
python3.12 -B scripts/unified_macro_workbench.py \
  --riskkernel ./target/release/riskkernel \
  --case examples/macro-factor-stress \
  --bundle examples/synthetic-stress/bundle.json \
  --format markdown
```

The direct shock gives a $200 portfolio loss. The complete historical endpoint scenario gives a $240 loss. The partial historical scenario covers three of four holdings and reports a $40 loss subtotal with the full-portfolio result unavailable. The two conditional factor scenarios give a $260 loss and a $260 gain. Use `--format json` for structured output. [Inputs and expected results](examples/synthetic-stress/README.md)

## Scientific limitations

The examples use fictional data to illustrate the software and its reporting. Statistical tail estimates depend on the return sample and model assumptions. Stress calculations hold the specified positions and cash fixed. Historical endpoint replay applies observed adjusted-close changes to those holdings. Conditional scenarios use supplied sensitivities and specified factor moves. The manuscript's empirical factor evaluation uses realized same-session moves, so it measures conditional fit. It does not establish forward forecast skill or causality. Reproducing the empirical analysis requires separately sourced market inputs.

## Documentation

- [Portfolio risk and stress workflows](docs/workflows.md)
- [Input and output contracts](docs/input-output.md) and [JSON schemas](docs/schemas/)
- [Mathematical conventions](docs/math-spec.md)
- [Build and verification guide](docs/build-and-verify.md)

## License and citation

Yoon Sing Yap developed RiskKernel independently. First-party software and documentation are available under the MIT License. Use the citation metadata when citing RiskKernel 1.0.0. [MIT License](LICENSE) · [Third-party components](THIRD_PARTY.md) · [CITATION.cff](CITATION.cff)
