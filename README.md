# RiskKernel 1.0.1

**[Read the scientific manuscript (PDF)](https://github.com/Yoonecorn/RiskKernel/blob/e8ffee3eb098bdd1de23e1b1d2b1643137f6b1f2/docs/RiskKernel_Manuscript.pdf)** · **[Start with the beginner user manual](docs/user-manual.md)**

## Overview

RiskKernel is a unified framework for one-day portfolio risk and macro stress analysis. It works with linear US dollar stock and exchange-traded fund (ETF) portfolios. The Rust command-line tool and libraries use the same holdings and cash accounting for risk estimates, trade replay, simulations, and stress tests. The Python Unified Macro Workbench compares several stress scenarios for the same portfolio and shows how much each holding contributed, which holdings were covered, and what assumptions were used.

## Features

- Check portfolio inputs and see the size of each holding and the portfolio’s gross and net exposures.
- Estimate value at risk (VaR), a loss threshold at a chosen confidence level, and expected shortfall (ES), the average loss in the corresponding worst outcomes. Use historical returns, a fitted model, or repeatable simulations.
- Replay trades and price updates and check step-by-step results against a fresh calculation of the whole portfolio.
- Compare past market moves, hypothetical shocks, and scenarios based on economic variables such as interest rates. Export reports as Markdown or JSON.

## Requirements

- **Apple Silicon Mac.** RiskKernel 1.0.1 was qualified on Apple Silicon macOS. The optional Accelerate backend requires macOS 15 or later on Apple Silicon.
- **Apple Command Line Tools and rustup.** The command-line tool builds with Rust **1.98.0**.
- **CPython 3.12.** The Workbench uses Python’s standard library.

Initial setup uses the network to clone the public repository and fetch the toolchain and locked Rust dependencies. The examples run locally. [Step-by-step setup](docs/user-manual.md#install-on-apple-silicon-macos)

<a name="install-and-quick-start"></a>

## Quick Start

Open Terminal and paste these commands in order to download and build RiskKernel and check its version.

```bash
git clone --branch v1.0.1 --single-branch https://github.com/Yoonecorn/RiskKernel.git
cd RiskKernel
export CARGO_TARGET_DIR="$PWD/target"
rustup run --install 1.98.0 rustc --version
rustup run 1.98.0 cargo fetch --locked --target aarch64-apple-darwin
rustup run 1.98.0 cargo build --offline --release --locked -p riskkernel-cli
./target/release/riskkernel --version
```

From the same Terminal window, inspect the fictional practice portfolio and estimate one-day risk from its saved returns.

```bash
./target/release/riskkernel exposure --case datasets/demo --no-diagnostics
./target/release/riskkernel risk --case datasets/demo --method historical \
  --confidence 0.95 --no-diagnostics
```

The two-position portfolio has a net asset value of USD 1,000. Gross exposure is USD 150 after adding position values without their signs. Net exposure is USD 50 after accounting for the signs. Both historical 95% VaR and ES round to USD 22.78. The four-day sample triggers a thin-tail warning because very few observations inform the largest losses. [Five-minute Quick Start](docs/user-manual.md#five-minute-quick-start)

## Macro Scenario Example

This separate fictional portfolio starts with four holdings and a net asset value of USD 5,000. Run the Workbench to compare five scenarios.

```bash
python3.12 -B scripts/unified_macro_workbench.py \
  --riskkernel ./target/release/riskkernel \
  --case examples/macro-factor-stress \
  --bundle examples/synthetic-stress/bundle.json \
  --format markdown
```

Profit and loss (P&L) is shown in US dollars. Negative values are losses. The covered subtotal adds up only the holdings with a result. Full portfolio P&L is available when all four holdings are covered.

| Scenario | Holdings covered | Covered subtotal (USD) | Full portfolio P&L (USD) |
| --- | ---: | ---: | ---: |
| Hypothetical price shock | 4/4 | −200 | −200 |
| Complete historical window | 4/4 | −240 | −240 |
| Partial historical window | 3/4 | −40 | Unavailable |
| Factor scenario: combined selloff | 4/4 | −260 | −260 |
| Factor scenario: reverse shocks | 4/4 | +260 | +260 |

Use `--format json` for structured output. [Example inputs and expected results](examples/synthetic-stress/README.md)

## Release history

See the [changelog](CHANGELOG.md) for the corrections in 1.0.1. The source archives include the software, documentation and synthetic examples. The manuscript is available separately in the repository.

## Scientific Manuscript

The manuscript and its supplementary methods describe the framework and its empirical evaluation. [RiskKernel manuscript (PDF)](https://github.com/Yoonecorn/RiskKernel/blob/e8ffee3eb098bdd1de23e1b1d2b1643137f6b1f2/docs/RiskKernel_Manuscript.pdf)

## Documentation

- [Beginner user manual](docs/user-manual.md)
- [Portfolio risk and stress workflows](docs/workflows.md)
- [Build and verification guide](docs/build-and-verify.md)
- [Input and output contracts](docs/input-output.md) and [JSON schemas](docs/schemas/)
- [Mathematical conventions](docs/math-spec.md)

## Limitations

The bundled examples use fictional data. Statistical estimates of extreme losses depend on the return sample and model assumptions. Stress calculations hold the specified positions and cash fixed. Historical replay applies changes between observed adjusted closing prices to those holdings. Conditional scenarios use supplied sensitivities and specified factor moves.

The manuscript’s factor evaluation uses realized moves from the same trading session and measures conditional fit. The evaluation does not establish forward forecast skill or causality. Reproducing the empirical analysis requires separately sourced market inputs.

## License

Yoon Sing Yap developed RiskKernel independently. The first-party software and user documentation use the MIT License. The manuscript PDF and third-party market inputs are outside that grant. Public redistribution terms for the manuscript and its empirical material have not been established. Use the citation metadata when citing RiskKernel 1.0.1. [MIT License](LICENSE) · [Third-party components](THIRD_PARTY.md) · [CITATION.cff](CITATION.cff)
