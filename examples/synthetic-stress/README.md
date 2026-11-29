# Synthetic stress examples

The fixtures use fictional instruments and prices. They exercise the stress workflows on the same synthetic portfolio in [macro-factor-stress](../macro-factor-stress/README.md). The historical example replays invented closing prices and the factor example uses supplied assumptions.

From the repository root, after preparing the pinned toolchain and caching dependencies:

```sh
cargo build --release --locked --offline -p riskkernel-cli
target/release/riskkernel stress --case examples/macro-factor-stress \
  --scenario examples/synthetic-stress/scenario.json

python3.12 -B scripts/unified_macro_workbench.py \
  --riskkernel target/release/riskkernel \
  --case examples/macro-factor-stress \
  --bundle examples/synthetic-stress/bundle.json --format json

python3.12 -B scripts/check_synthetic_stress.py
```

The combined example reports the following signed dollar totals. The validator checks each result with a tolerance of USD 0.000000001 and compares repeated JSON output byte for byte.

| Workflow | Scenario | Covered positions | Covered P&L (USD) | Full P&L (USD) |
| --- | --- | ---: | ---: | ---: |
| Explicit price shock | Synthetic price shock | 4/4 | −200 | −200 |
| Historical replay | Synthetic full window | 4/4 | −240 | −240 |
| Historical replay | Synthetic partial window | 3/4 | −40 | Unavailable |
| Conditional factor mapping | Combined selloff | 4/4 | −260 | −260 |
| Conditional factor mapping | Reverse shocks | 4/4 | +260 | +260 |

The explicit shock leaves GOLD_SAMPLE unshocked with zero P&L. The partial history lacks a GOLD_SAMPLE ending close, so its P&L is unavailable and the workbench reports only the covered subtotal. The history manifest uses a reserved `example.invalid` URL to satisfy the provenance schema. The example reads local files and makes no network request.

To run price shocks or historical replay separately, use `scripts/stress_workbench.py --scenarios examples/synthetic-stress/scenarios.csv` or `scripts/historical_stress_replay.py --episodes examples/synthetic-stress/episodes.json --data examples/synthetic-stress/history`, with the same `--case` and `--riskkernel` arguments as above.
