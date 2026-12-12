# RiskKernel 1.0.1 user manual

This guide uses RiskKernel 1.0.1 and its bundled fictional examples. Start with installation. The Quick Start takes about five minutes once the software is installed.

- [Install on Apple Silicon macOS](#install-on-apple-silicon-macos)
- [Five-minute Quick Start](#five-minute-quick-start)
- [Prepare a portfolio](#prepare-a-portfolio)
- [Calculate and interpret one-day risk](#calculate-and-interpret-one-day-risk)
- [Run stress scenarios](#run-stress-scenarios)
- [Read the Unified Macro Workbench report](#read-the-unified-macro-workbench-report)
- [Troubleshooting](#troubleshooting)
- [Glossary and limitations](#glossary-and-limitations)

## What RiskKernel does

RiskKernel reads a saved portfolio of stocks and exchange-traded funds (ETFs) valued in US dollars. It uses the same holdings and cash to answer different questions.

| Question | Use |
| --- | --- |
| How much is invested, and how much is short? | Exposure |
| How large might a one-day loss be under a fitted model or historical sample? | Statistical risk and simulation |
| How did a sequence of saved trades and price updates change risk? | Event replay |
| What would the same holdings gain or lose under specified market moves? | Stress analysis |

It works in Terminal on local files. Supply your own prices, returns, and scenario assumptions. RiskKernel has no live quote service, trading connection, or automatic forecasting service.

## Install on Apple Silicon macOS

### 1. Open Terminal and check your Mac

Open Terminal from **Applications → Utilities**. Paste each command block and press Return. The first command prints the processor architecture. The second prints the location of Apple's developer tools.

```sh
uname -m
xcode-select -p
```

Expect `arm64` for Apple Silicon. An `x86_64` result can mean Terminal is running under Rosetta. Use a native Apple Silicon Terminal session for these steps. If the developer tools check gives an error, follow Apple's installation steps and then run the check again. [Apple Command Line Tools](https://developer.apple.com/documentation/xcode/installing-the-command-line-tools/)

### 2. Set up Rust and Python

Install **rustup**, the Rust toolchain manager, using the official instructions. Open a new Terminal window afterward. [Install Rust](https://www.rust-lang.org/tools/install/)

Install a macOS build of **Python 3.12** for the Workbench. Choose a 3.12 release from the download list. It uses Python's built-in libraries. [Python downloads for macOS](https://www.python.org/downloads/macos/)

The first command below selects Rust 1.98.0 and installs it if needed. The second checks that Terminal can find Python 3.12.

```sh
rustup run --install 1.98.0 rustc --version
python3.12 --version
```

Look for version lines starting with `rustc 1.98.0` and `Python 3.12.`. An Internet connection is needed to obtain missing tools and download dependencies during setup.

### 3. Open the source folder and build RiskKernel

Clone the repository using the command in the [README](../README.md#install-and-quick-start), or double-click your RiskKernel source archive in Finder to extract it. To open the source folder in Terminal, type `cd` followed by a space. Drag the cloned or extracted folder into Terminal and press Return. This makes it your current folder. Keep this Terminal window open for the examples.

The following commands check where you are. The release folder contains `Cargo.toml`, which defines the Rust packages, and `rust-toolchain.toml`, which records the allowed toolchain.

```sh
pwd
ls Cargo.toml rust-toolchain.toml
```

Cargo builds the software. `CARGO_TARGET_DIR` puts the build under this folder's `target` directory. `fetch` prepares dependencies for Apple Silicon. `--locked` uses the package's recorded versions. `--release` builds the optimized program. `-p riskkernel-cli` selects the package that supplies the `riskkernel` command. `--offline` uses the dependencies already fetched.

```sh
export CARGO_TARGET_DIR="$PWD/target"
rustup run 1.98.0 cargo fetch --locked --target aarch64-apple-darwin
rustup run 1.98.0 cargo build --offline --release --locked -p riskkernel-cli
./target/release/riskkernel --version
```

Expect `riskkernel-cli 1.0.1`. The executable is now ready inside the release folder. All examples below call it by that path. Setup may take longer the first time. The commands that analyze files can run offline.

## Five-minute Quick Start

### 1. Check the practice portfolio and see its exposure

The `datasets/demo` folder contains two fictional holdings. A **long** holding gains when its price rises. A **short** holding loses when its price rises. Its `portfolio.json` records the date, cash, and starting value. Its `holdings.csv` records quantities and prices. The `returns.csv` and `market_manifest.json` files supply daily price changes and describe their source. The command option `--case` tells RiskKernel which folder to read. `--no-diagnostics` removes timing details and keeps the result and warnings.

```sh
./target/release/riskkernel validate --case datasets/demo --no-diagnostics
./target/release/riskkernel exposure --case datasets/demo --no-diagnostics
```

In the first result, find `"valid": true` and `"assets": 2`. In the exposure result, look for cash of $950, gross exposure of $150, and net exposure of $50. Gross adds the position values without their signs. Net keeps the signs. The starting value, called **net asset value** (NAV), is $1,000. It is cash plus the net signed value of the holdings.

### 2. Estimate a one-day loss threshold

`risk` calculates statistical risk. `--method historical` uses the saved daily returns for the same holdings. `--confidence 0.95` selects a 95% loss quantile. The output is JSON, a plain-text format with named fields.

```sh
./target/release/riskkernel risk --case datasets/demo --method historical \
  --confidence 0.95 --no-diagnostics
```

Under `results`, find the `tail` list. Its `var` is **value at risk** (VaR), a loss threshold. Its `es` is **expected shortfall** (ES), the average loss in the worst 5% of the sample, with fractional weight at the boundary if needed. Both round to **$22.78** here. The history has only four days of returns. The `thin_tail` warning tells you that the worst slice relies on very little data.

### 3. Compare five stress scenarios

The Unified Macro Workbench runs several local scenarios against one saved portfolio. This example uses a different fictional portfolio in `examples/macro-factor-stress`. Its `portfolio.json` and `holdings.csv` define four holdings and a $5,000 starting NAV.

The `bundle.json` file lists each group of inputs. It points to `scenarios.csv` for direct price assumptions, `episodes.json` for date windows, and `history/prices.csv` and `history/manifest.json` for adjusted closing prices and their source notes. It also points to `factor-scenarios.csv` for economic moves and `exposures.csv` for how each holding responds to them. All inputs here are fictional. See [Run stress scenarios](#run-stress-scenarios) for the file fields.

`python3.12 -B` runs the Workbench script without writing Python bytecode files. `--riskkernel` selects the executable, `--case` selects the portfolio folder, and `--bundle` selects the input list. `--format markdown` gives tables and explanations in a text report.

```sh
python3.12 -B scripts/unified_macro_workbench.py \
  --riskkernel ./target/release/riskkernel \
  --case examples/macro-factor-stress \
  --bundle examples/synthetic-stress/bundle.json \
  --format markdown
```

Find **Scenario comparison**. Profit and loss (P&L) is in dollars. A negative value is a loss. Coverage counts the holdings with usable P&L, including deliberate zero P&L for unshocked holdings.

| Scenario | Input type | Coverage | Full portfolio P&L | P&L / NAV |
| --- | --- | ---: | ---: | ---: |
| Synthetic price shock | Hypothetical | 4/4 | −$200.00 | −4.00% |
| Synthetic full window | Historical replay with invented closes | 4/4 | −$240.00 | −4.80% |
| Synthetic partial window | Historical replay with invented closes | 3/4 | Unavailable | Unavailable |
| Combined selloff | Conditional factor estimate | 4/4 | −$260.00 | −5.20% |
| Reverse shocks | Conditional factor estimate | 4/4 | +$260.00 | +5.20% |

The partial window covers three holdings. Their subtotal is −$40.00. Check the missing position before interpreting the result.

## Prepare a portfolio

A **case** is a folder that holds your input files. Use a separate folder for each portfolio. A CSV is a plain-text table with a header and comma-separated columns. Export it as UTF-8. A JSON file is structured plain text. Use a text editor and keep the field names and quotation marks shown in the example. Write dates as `YYYY-MM-DD` and enter prices and amounts without dollar signs or thousands separators.

### Files for all portfolio workflows

| File | Fields |
| --- | --- |
| `portfolio.json` | `schema_version` is the string `"1"`. `base_currency` is `"USD"`. `as_of` is the portfolio date. `nav` is positive starting net asset value. `cash` is optional. If supplied, cash plus the net signed value of the positions must reconcile to NAV within the [accounting tolerance](math-spec.md#accounting-and-exposure). If omitted, RiskKernel calculates cash as NAV minus the net signed holdings value. |
| `holdings.csv` | `instrument_id` is a unique label that you also use in the other files. `quantity` is positive for long and negative for short. `mark_price` is the positive USD price per share used for the starting valuation. `ticker` and `sector` are optional labels. |

Exposure and basic stress use these portfolio files without fitting daily risk.

### Additional files for daily risk

| File | Fields |
| --- | --- |
| `returns.csv` | `date,instrument_id,return`. One simple return per instrument per date. For example, `-0.02` means a 2% decline. Use returns of at least `-1`. |
| `prices.csv` | Alternative to `returns.csv`. Use `date,instrument_id,adjusted_price` and positive adjusted prices. The program computes a return between adjacent dates. Supply at least three price dates to get two returns. |
| `market_manifest.json` | `schema_version` is `"1"`. `return_convention` is `"simple"`. `source` describes the data. `as_of` must equal the last history date. Optional `adjustment_policy` and `calendar` describe how the series was prepared. |

Keep only one daily history file in the case. Supply at least two return dates. Each date must have the same instruments, including every holding. The history must end on or before the portfolio date. Keep the return and price adjustment conventions consistent. A missing row needs investigation. A zero return means that the price stayed flat.

### Make a small practice case

This example creates one fictional holding worth $100, with $900 in cash and $1,000 NAV. It supplies two daily returns and records their source. `mktemp -d` makes a new temporary folder. `trial` stores its path. Each `cat` block writes the lines up to its matching closing marker. Paste the whole block, including the lines that contain just `JSON` or `CSV`. The files in the release folder stay untouched.

```sh
trial=$(mktemp -d)
cat > "$trial/portfolio.json" <<'JSON'
{"schema_version":"1","base_currency":"USD","as_of":"2026-01-06","nav":1000,"cash":900}
JSON
cat > "$trial/holdings.csv" <<'CSV'
instrument_id,quantity,mark_price
SAMPLE,2,50
CSV
cat > "$trial/returns.csv" <<'CSV'
date,instrument_id,return
2026-01-05,SAMPLE,-0.02
2026-01-06,SAMPLE,0.01
CSV
cat > "$trial/market_manifest.json" <<'JSON'
{"schema_version":"1","return_convention":"simple","source":"Manual practice values","as_of":"2026-01-06"}
JSON
./target/release/riskkernel validate --case "$trial" --no-diagnostics
```

Expect `"valid": true` and `"assets": 1`. Keep this Terminal session if you want to reuse `trial` for the direct stress example below. In your own case, start with these headers and replace the sample rows with data you are authorized to use.

## Calculate and interpret one-day risk

RiskKernel applies each day's asset returns to the saved signed holdings to obtain portfolio changes. It treats a dollar decline as a positive **loss**. This sign convention is the reverse of stress P&L, where a decline is negative.

- **Volatility** is the size of daily fluctuations around the average. In the output, `results.volatility` is in USD. `nav_volatility` is a fraction of NAV. The demo's daily volatility is about $18.26, or 1.83% of NAV. Annualized volatility scales the daily value by the square root of the annualization factor. VaR and ES still refer to one day.
- **VaR at 95%** is the model's 95th percentile of loss. Roughly 5% of losses are above that threshold in a continuous model. In a small historical sample, ties and discrete ranks matter. Loss can be larger than VaR.
- **ES at 95%** averages the worst 5% of the modeled or sampled loss distribution. The historical demo gives the same VaR and ES because its tail uses only the largest loss. The two measures can differ.
- **Volatility contributions** break portfolio volatility into signed amounts. They depend on how each holding moves with the rest of the portfolio. They answer a different question from scenario loss drivers.

### Try another model and run a simulation

`--method gaussian` uses a bell-shaped distribution fitted to the daily history. The same demo at 95% gives VaR of about $30.03 and ES of about $37.66. Compare these with the historical result to see how the model choice changes the tail estimate.

`simulate` draws losses from a model fitted to the same history. `--engine scalar` draws portfolio losses directly. `--model gaussian` sets the bell-shaped model. `--scenarios 1024` requests 1,024 draws. `--seed 42` fixes the starting point for the random draws so the example can be repeated with the same setup.

```sh
./target/release/riskkernel risk --case datasets/demo --method gaussian \
  --confidence 0.95 --no-diagnostics
./target/release/riskkernel simulate --case datasets/demo --engine scalar \
  --model gaussian --scenarios 1024 --seed 42 --confidence 0.95 --no-diagnostics
```

At this seed and configuration, the simulation's VaR is about $31.56 and its ES about $39.01. They are estimates from a finite number of draws. More draws reduce simulation sampling noise. The fitting history still has four days. RiskKernel also supports asset-level draws and Student-t simulation. See the [simulation options](input-output.md#command-flags).

### Replay saved changes

Use replay when you want to process saved trades, new marks, cash flows, or new return observations. The demo's `events.csv` gives actions with a sequence and date. `observations.csv` supplies the individual asset returns referenced by observation events. The starting files are the same daily risk case. For your own event files, see the [event columns and rules](input-output.md#input-and-output-contracts).

`reconcile` checks the incremental calculation against a batch recomputation. `--model-update rolling` updates the fitted history when a new return observation arrives. `--verify-every 1` checks each accepted event.

```sh
./target/release/riskkernel reconcile --case datasets/demo \
  --model-update rolling --verify-every 1 --no-diagnostics
```

Find five accepted events and five checkpoints in `results`. The ending `metadata.nav` is 1000.75. The command processes the saved events without editing the case files.

## Run stress scenarios

Stress holds the portfolio's quantities and cash fixed for each scenario. Its return assumptions come from one of three sources. The Workbench can compare all three in one report.

### Hypothetical price shocks

Supply a direct percentage move for each affected asset. Use decimals and match the holding's exact instrument ID. A price return of `-1` means a 100% fall. An omitted holding is **unshocked** and contributes zero. An explicit zero is a supplied shock of zero.

To run one shock without the Workbench, use the practice case you created above. If you opened a new Terminal, return to the release folder and run the practice-case block again to recreate `trial`. Add `scenario.json` using `schema_version` `"1"`, a nonblank `name`, and a nonempty `shocks` list. Each shock needs an `instrument_id` and a numeric `price_return`. Use each ID once. `--scenario` tells the `stress` command where to read that file.

```sh
cat > "$trial/scenario.json" <<'JSON'
{
  "schema_version": "1",
  "name": "Manual practice shock",
  "shocks": [{"instrument_id": "SAMPLE", "price_return": -0.05}]
}
JSON
./target/release/riskkernel stress --case "$trial" \
  --scenario "$trial/scenario.json" --no-diagnostics
```

Find `portfolio_pnl_usd` of −5. The holding is worth $100 at the start, so a 5% price fall loses $5. Against $1,000 NAV the loss is 0.5%. For Workbench batches, use a [CSV of hypothetical shocks](../examples/synthetic-stress/scenarios.csv) with the columns `scenario,instrument_id,price_return,rationale`. The rationale explains the assumption. Rows with the same scenario name belong together.

### Historical replay

This applies the return between two historical closes to the saved holdings. Use the same adjustment convention at both dates. For a return intended to include distributions, use closes with the documented distribution adjustment. A series that omits distributions answers a different question. The bundled replay uses invented closes so you can see how this works without market downloads.

| File | What to put in it |
| --- | --- |
| [`episodes.json`](../examples/synthetic-stress/episodes.json) | Use `schema_version` `"1"` and an `episodes` list. Give each window a unique `name`, a `start`, and a later `end`. Both dates must be recorded in the history. |
| [`history/prices.csv`](../examples/synthetic-stress/history/prices.csv) | Use the header `instrument_id,date,adjusted_close`. Supply one positive adjusted close per available instrument and date. The return is end close divided by start close, minus one. If a holding lacks either close on a recorded date, that holding is unavailable. |
| [`history/manifest.json`](../examples/synthetic-stress/history/manifest.json) | Use `schema_version` `"1"` and `currency` `"USD"`. `adjustment_method` describes how the closes were adjusted. `prices_sha256` is the fingerprint of the exact `prices.csv` bytes. `series` lists each instrument, its `source_url`, `retrieved_on` date, `raw_file` name, and `raw_sha256` fingerprint. The Workbench checks the prices file against its fingerprint. Use an HTTP(S) source URL and give the raw file name without a folder path. These source fields document provenance. The Workbench reads the prepared closes locally. |

Keep this history separate from the daily risk case's price and manifest files. Use exact recorded dates and keep missing observations visible. The replay applies the chosen historical moves to the saved portfolio snapshot. It does not model trades you might have made during the window. Reports can include endpoint prices and source notes. Check data permissions before sharing a report.

To see how the historical fingerprint is made, run `shasum` with `-a 256` to select SHA-256. The first field in the result is the fingerprint. It matches `prices_sha256` in the bundled manifest. When preparing your own history, use the path to your prepared prices file.

```sh
shasum -a 256 examples/synthetic-stress/history/prices.csv
```

### Factor-based stress

A **factor** is a market driver, such as Treasury yields. Supply both the factor change and the **sensitivity**, which describes the asset's expected response per unit of change. The Workbench combines these into a conditional estimate for each holding. It uses the coefficients you supply.

| Factor name | Enter the shock in | Supply this sensitivity |
| --- | --- | --- |
| `equity_market_return` | Decimal price return. `-0.10` means a 10% fall. | Equity beta, a signed multiplier |
| `treasury_yield_bp` | Basis points. `100` means a rise of one percentage point. | Treasury duration in years, zero or positive |
| `credit_spread_bp` | Basis points of **excess** yield over Treasury. A positive shock means the spread widens. | Spread duration in years, zero or positive |
| `commodity_return` | Decimal price return. `0.08` means an 8% rise. | Commodity beta, a signed multiplier |

Each row of [`factor-scenarios.csv`](../examples/macro-factor-stress/factor-scenarios.csv) has `scenario,factor,reference,shock,rationale`. Use a consistent market reference label for each factor and a different label for each factor. Each row of [`exposures.csv`](../examples/macro-factor-stress/exposures.csv) has `instrument_id,factor,reference,sensitivity,provenance`. Match reference labels exactly. Begin the provenance with `source:` or `supplied:` and say where the value came from.

Use one row per holding and active factor. A factor with a nonzero shock is active. Use an explicit sensitivity of zero when you have reason to assume no response. A missing required sensitivity makes that holding unavailable. An omitted factor or a zero factor shock is inactive. Keep Treasury rate moves separate from credit spread moves so you avoid counting the same yield change twice.

For example, in Combined selloff a 100-basis-point Treasury yield rise and a duration of six years imply about a 6% price decline for RATE_SAMPLE. The portfolio is short that holding, so it gains $60. This is an estimate given the stated shocks and sensitivities. It does not tell you what shocks will happen or when.

### Make a Workbench bundle

Start from the [example bundle](../examples/synthetic-stress/bundle.json). The bundle needs `schema_version` `"1"` and at least one group.

- `explicit` is the path to the direct-shock CSV.
- `historical` gives `episodes` for the windows file and `data` for the folder containing `prices.csv` and `manifest.json`.
- `factor` gives `scenarios` for factor moves and `exposures` for sensitivities.

Relative paths start in the folder holding the bundle. The release example uses factor files in a sibling folder. Keep that layout when copying the example, or update the paths. The portfolio remains separate and is selected with `--case`. Use the Quick Start command with your new paths.

To save a fresh copy of the synthetic Workbench report, `report_dir` uses a new temporary folder. The `>` symbol sends the report to a file. Use `--format json` in place of `--format markdown` when a program will read the report.

```sh
report_dir=$(mktemp -d)
python3.12 -B scripts/unified_macro_workbench.py \
  --riskkernel ./target/release/riskkernel \
  --case examples/macro-factor-stress \
  --bundle examples/synthetic-stress/bundle.json \
  --format markdown > "$report_dir/stress-report.md"
printf '%s\n' "$report_dir/stress-report.md"
```

Open the printed file path in your text editor. The file contains all five scenarios.

## Read the Unified Macro Workbench report

1. **Check Coverage.** Read the top warning and the Coverage column. Full portfolio P&L and P&L / NAV require full coverage. With partial coverage, the covered subtotal is the sum for the available positions. With zero coverage, there is no subtotal.
2. **Check Return basis.** Hypothetical returns are assumptions, historical returns come from the selected endpoints, and factor returns are estimates given the specified inputs. Scenario horizons can differ. A row showing a large loss does not say that its scenario is more likely.
3. **Read P&L and P&L / NAV.** Multiply the starting signed dollar value of a holding by its scenario return. Sum the dollar contributions before rounding. Cash is unchanged. P&L / NAV is that total divided by starting NAV. In Combined selloff, −$260 ÷ $5,000 is −5.20%.
4. **Find the loss driver.** In **Detailed analysis**, look for the largest negative position P&L. CREDIT_SAMPLE loses $170 in Combined selloff. Its factor detail shows $80 from the Treasury yield rise and $90 from the spread widening. The **Largest full-portfolio losses** table includes only fully covered losses.
5. **Check hedge behavior across rows.** A holding offsets losses when its P&L is positive alongside a covered loss elsewhere. RATE_SAMPLE offsets $60 in Combined selloff and loses $60 in Reverse shocks. A position can offset risk in one scenario and add to losses in another.

**Unshocked and unavailable are different.** GOLD_SAMPLE is unshocked in the hypothetical example. It counts as covered and contributes $0. In the partial historical example the same holding lacks the ending close. Its P&L is unavailable, and there is no full portfolio total or NAV impact.

## Troubleshooting

| What you see | What to check |
| --- | --- |
| Rust or Python command missing | Follow the linked installer steps and open a new Terminal. Use Python 3.12 for the Workbench. Use `rustup run` as in the guide to select the qualified Rust toolchain. |
| `No such file or directory` for the executable or a sample input | Return to the extracted release folder. Check that it contains both setup files and follow the build step. Quote paths that contain spaces. In Workbench bundles, check paths from the bundle's folder. |
| Cargo cannot fetch dependencies or says an offline package is missing | Check connectivity during setup and run the dependency fetch before the offline build. On a disconnected Mac, provision the same toolchain and locked dependency cache first. |
| Invalid input, unknown instrument, or wrong NAV | Match IDs across files, keep the exact headers, and enter numbers without blanks, NaN, or infinity. Check the portfolio date and the starting cash and holdings calculation. If `cash` is present, it must be consistent with `nav`. |
| Missing instrument on a daily return date | Check the CSV for missing rows or mismatched IDs. Supply aligned observations. Zero is an observation and changes the calculation. |
| `stale_model` or `history_gap` | Check the age and date coverage of the daily history. The stale warning means history ends before the portfolio date. The gap warning flags more than five weekdays between observations. Check your source and exchange calendar. |
| `thin_tail` | The historical or simulated sample has too little effective tail mass at that confidence. For historical risk, check the available history and report the sample size. For simulation, check the draw count and the fitted model separately. |
| Workbench reports missing adjusted close or sensitivity | Check both exact trading dates for the holding, or check that the holding has a sensitivity and matching reference for each active factor. A date absent from the whole history makes the episode invalid. |
| Historical `SHA-256 does not match manifest` | Use the matching price file and manifest. If you intentionally prepared a new prices file, record its new SHA-256 with the source and adjustment details. |
| Factor scenario rejected despite complete coverage | Check units, duplicate rows, and invalid sensitivities. A net modeled price return below −100% cannot be applied. |
| A command reports an error | Read the first error line. The native CLI documents usage, data, model, and file errors in the [input/output reference](input-output.md#input-and-output-contracts). For a report saved via `>`, check that the command succeeded and the file has content before using it. |

## Glossary and limitations

| Term | Plain meaning |
| --- | --- |
| Basis point | One hundredth of a percentage point. 100 basis points equals one percentage point. |
| Beta | Multiplier that maps a factor's price return to the asset's estimated return. |
| Duration | Sensitivity, in years, used to approximate a price change for a small yield or spread change. |
| ETF | Exchange-traded fund. |
| Gross and net exposure | Gross adds the magnitudes of all position values. Net adds them with their signs. |
| Long and short | A long holding tends to gain when its price rises. A short holding tends to lose when its price rises. |
| Mark | The price per share used to value a holding at the start. |
| NAV | Net asset value. Cash plus the signed value of all holdings. |
| P&L | Profit and loss. Positive is a gain and negative is a loss. |
| VaR and ES | Value at risk is a loss threshold at a chosen confidence. Expected shortfall is the average of the worst slice of losses. |

The scope is one-day risk for linear USD stock and ETF holdings, plus fixed-position stress scenarios over specified moves. The stress methods omit rebalancing, transaction and financing costs, liquidity effects, and option behavior. Factor results rely on chosen inputs and a first-order approximation with constant sensitivities. Cash is held fixed in stress. Historical results depend on the chosen window and return basis. Statistical estimates depend on the data and model and can miss extreme losses.

For implementation details see [input and output contracts](input-output.md), [mathematical conventions](math-spec.md), [build and verification](build-and-verify.md), and the [manuscript](https://github.com/Yoonecorn/RiskKernel/blob/e8ffee3eb098bdd1de23e1b1d2b1643137f6b1f2/docs/RiskKernel_Manuscript.pdf).
