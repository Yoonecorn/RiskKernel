# Macro factor stress example

This synthetic analytical case makes each sign and unit easy to check. Its instruments are fictional. Every coefficient, including each zero, is explicitly supplied in `exposures.csv`. Use sourced or explicitly supplied coefficients for a real portfolio.

From the repository root, use Python 3.12 and the pinned Rust toolchain:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$PWD/target"
cargo build --offline --release --locked -p riskkernel-cli
python3.12 -B scripts/macro_factor_stress.py \
  --riskkernel target/release/riskkernel --case examples/macro-factor-stress \
  --exposures examples/macro-factor-stress/exposures.csv \
  --scenarios examples/macro-factor-stress/factor-scenarios.csv
```

The combined selloff has modeled P&L of −$260.00, or −5.20% of starting NAV. Reversing the four shocks yields +$260.00 in this linear fixture.

## Units and input files

The exposures CSV has columns `instrument_id,factor,reference,sensitivity,provenance`. Use a `source:` note identifying the dated source or a `supplied:` note explaining the coefficient. The scenarios CSV has `scenario,factor,reference,shock,rationale`. Reference names must match exactly. Use one consistent reference per factor across the batch, with a distinct label for each factor.

| Factor | Shock units and sign | Supplied sensitivity | Instrument return contribution |
|---|---|---|---|
| `equity_market_return` | Decimal simple price return. Positive means equity prices rise | Signed unitless conditional beta | beta × shock |
| `treasury_yield_bp` | Basis points. Positive means Treasury yields rise | Nonnegative parallel Treasury duration (years) at fixed spread | −duration × bp / 10,000 |
| `credit_spread_bp` | Basis points of excess spread. Positive means spread widens | Nonnegative spread duration (years) at fixed Treasury yields | −duration × bp / 10,000 |
| `commodity_return` | Decimal simple price return. Positive means the specified commodity price rises | Signed unitless conditional beta to that reference | beta × shock |

Treasury yields and excess credit spreads are separate coordinates. An all-in credit yield change already includes Treasury rates and would overlap with a separate Treasury shock. Supply partial betas with the other modeled factors fixed. Marginal betas from a separate single-factor fit can embed other channels. The workbench validates row uniqueness and reference consistency. The source or input author is responsible for the economic meaning of each coefficient. [FINRA on duration](https://syndication.finra.org/content/duration-what-interest-rate-hike-could-do-your-bond-portfolio) · [S&P DJI on option-adjusted spread and spread duration](https://www.spglobal.com/spdji/tc/documents/methodologies/methodology-sp-us-high-yield-corporate-bond-strategy-indices.pdf)

## Coverage and P&L

Every nonzero requested factor needs a sensitivity for each held instrument. A supplied zero declares zero partial sensitivity. An omitted factor or explicit zero shock is inactive. If any active sensitivity is missing, the position is unavailable for the entire scenario. The report shows the covered subtotal and leaves full-portfolio P&L unavailable. A scenario with no covered position has no numeric subtotal.

The workbench sums factor contributions into one modeled return per covered instrument and submits it once to the existing stress engine. Factor dollars use the same signed starting position value. It reconciles both position and portfolio attribution to the engine's unrounded P&L within $0.01 before rounding the display. Cash stays unchanged. Invalid inputs or a net return below −100% prevent the report from being emitted.

The shocks are supplied assumptions. This separate command keeps them distinct from direct ETF scenarios and historical observed returns. The first-order model assumes constant sensitivities within a scenario and omits income, fees, convexity and factor interactions.
