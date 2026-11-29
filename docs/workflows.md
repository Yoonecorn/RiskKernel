# Portfolio risk and stress workflows

These commands assume a portable release build at `target/release/riskkernel`. Run from the source root or substitute an installed executable.

## Batch risk, replay, and simulation

A case directory contains a portfolio file, holdings, and applicable observations. `datasets/demo` is a small fictional long/short portfolio. Compare batch exposure and risk, a what-if trade file, and rolling event replay.

```sh
target/release/riskkernel exposure --case datasets/demo --hash-inputs --no-diagnostics
target/release/riskkernel risk --case datasets/demo --method gaussian --no-diagnostics
target/release/riskkernel risk --case datasets/demo --method historical --no-diagnostics
target/release/riskkernel what-if --case datasets/demo --no-diagnostics
target/release/riskkernel replay --case datasets/demo --model-update rolling --output-mode jsonl
target/release/riskkernel reconcile --case datasets/demo --model-update rolling --verify-every 1
target/release/riskkernel simulate --case datasets/demo --engine scalar \
  --model student-t --df 5 --scenarios 8193 --seed 42 --no-diagnostics
```

Exposure uses starting quantities and marks. A risk result concerns one day and can include volatility, value at risk, expected shortfall, and Euler volatility contributions. An empirical tail with few effective observations warrants care. Replay reports final state and supports independent batch reconciliation. A successful JSONL replay ends with a `complete` record.

Simulations use an indexed stream and fixed aggregation conventions. Record the seed, model, backend, and batch and worker settings when comparing runs. A binary loss export stores one little-endian binary64 number per scenario. The logical memory budget is an allocation bound for selected working data. Process resident memory includes additional overhead.

## Run one direct price shock

Use a USD case and a JSON scenario with held instrument IDs and decimal simple price returns. The following shell example writes the scenario to a new temporary directory.

```sh
trial=$(mktemp -d)
cat > "$trial/scenario.json" <<'JSON'
{
  "schema_version": "1",
  "name": "Synthetic price shock",
  "shocks": [{"instrument_id": "A", "price_return": -0.05}]
}
JSON
target/release/riskkernel stress --case datasets/demo --scenario "$trial/scenario.json"
```

Instrument `A` has $100 of signed exposure in the demo. Its −5% scenario contributes −$5. The omitted holding stays unshocked and contributes zero. Cash stays unchanged. RiskKernel sums position profit and loss (P&L) before presentation rounding.

## Compare scenarios in the workbench

```sh
python3.12 -B scripts/unified_macro_workbench.py \
  --riskkernel target/release/riskkernel \
  --case examples/macro-factor-stress \
  --bundle examples/synthetic-stress/bundle.json \
  --format json
```

The bundle lists the local paths to one or more scenario groups. Relative paths resolve from the bundle file, and the portfolio case is a separate argument. Inspect the bundled files before creating a case.

| Mode | Inputs and interpretation |
| --- | --- |
| Hypothetical | Supply decimal simple ETF price returns. A missing direct shock leaves the identified position unshocked. |
| Historical | Supply an episode with exact trading-date endpoints and fingerprinted adjusted closes. The historical return revalues the fixed holdings in the specified portfolio. |
| Factor | Supply sensitivities, their provenance, and the factor moves. The workbench maps them to a first-order conditional return and provides factor dollar attribution. |

Each position has a coverage status. A missing historical endpoint or required active factor sensitivity gives an unavailable position. A partly covered portfolio has a covered subtotal. A fully covered portfolio also has a total P&L and NAV impact. With zero coverage, the subtotal is unavailable. Check coverage before comparing scenario rankings.

Factor setups use decimal equity and commodity returns and basis points for Treasury yields and excess credit spreads. The workbench expects supplied sensitivities. The conditional estimates depend on the specified moves and sensitivities. Historical episode returns, hypothetical shocks, and factor estimates carry different assumptions and horizons.

See [the factor example](../examples/macro-factor-stress/README.md), [input/output contracts](input-output.md), and [mathematical conventions](math-spec.md) for details. Use `riskkernel <command> --help` for current CLI flags.
