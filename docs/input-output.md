# Input and output contracts

A case directory resolves the canonical filenames below. Explicit file flags override the location. All CSV files are UTF-8, have unique required headers, and reject unexpected columns. Dates are Gregorian `YYYY-MM-DD`. Numbers must be finite. JSON uses schema version `"1"`.

| File | Required fields | Optional |
|---|---|---|
| portfolio.json | schema_version, base_currency (USD), as_of, nav | cash |
| holdings.csv | instrument_id, quantity, mark_price | ticker, sector |
| returns.csv | date, instrument_id, return | |
| prices.csv | date, instrument_id, adjusted_price | |
| market_manifest.json | schema_version, return_convention (simple), source, as_of | adjustment_policy, calendar |
| trades.csv | sequence, instrument_id, delta_quantity, execution_price | fee |
| observations.csv | date, instrument_id, return | |
| events.csv | sequence, date, event_type, instrument_id, delta_quantity, execution_price, fee, mark_price, cash_amount, observation_date | unused payload fields must be empty |

Specify one input history. Adjusted price history requires positive prices and yields one fewer return date. Returns must be at least −1. Every date must include the same instruments. History may end no later than portfolio as_of. Manifest as_of must match history end. Event dates are nondecreasing, sequence values are strictly increasing unsigned integers, and event dates cannot precede portfolio as_of.

| Event type | Required payload | Optional payload |
|---|---|---|
| trade | instrument_id, delta_quantity, execution_price | fee |
| mark | instrument_id, mark_price | |
| cash_flow | cash_amount | |
| return_observation | observation_date | |
| model_refresh | | |

The envelope includes command, metadata, results, null_reasons, warnings and optional diagnostics. With diagnostics disabled it is deterministic. Failures are documented on stderr. A write failure while streaming to stdout may leave partial bytes. JSONL replay writes a successful completion marker only at the end.

| Exit | Meaning |
|---:|---|
| 0 | success |
| 2 | CLI usage |
| 3 | invalid data or schema |
| 4 | model or numerical error |
| 5 | I/O error |
| 6 | reconciliation mismatch |
| 7 | memory budget |
| 101 | unexpected panic |

## Command flags

Use `--case` or the corresponding `--portfolio`, `--holdings`, `--returns`, `--prices`, `--market-manifest`, `--events`, `--observations`, and `--trades` file overrides. Relative overrides resolve from the current working directory. Input provenance counts the bytes read by each parser. `--hash-inputs` also records their SHA-256 digests, including for streamed inputs. JSONL replay reports input provenance in its completion summary. `--no-diagnostics` removes wall-clock fields. `--format text` gives a summary. Use JSON with JSONL replay.

Named outputs and loss exports must be distinct from the inputs used by the command. `--force` permits replacing an existing output. Input paths and aliases remain protected.

Model flags select `--window`, `--representation dense|data|auto`, `--mean estimated|zero`, repeatable `--confidence`, `--annualization`, and `--thin-tail-threshold`. Risk commands select Gaussian or historical tails with `--method`. Batch risk optionally omits contributions with `--contributions none`.

Replay flags select `--model-update static|rolling`, `--on-invalid-event abort|skip`, a scheduled `--rebuild-every` cadence and reconciliation checkpoints with `--verify-every`. The final state is checked in both replay and reconcile. In JSONL mode, a line has status `committed` or `rejected` for an event. A successful stream ends with `{"status":"complete","summary":{...}}`. An interrupted stream lacks the completion line, and stderr gives the last committed sequence. Summary mode includes at most the first 100 rejected rows and a total count.

Simulation options are `--engine scalar|asset`, `--model gaussian|student-t`, `--df`, `--seed`, `--scenarios`, `--batch-size`, `--threads`, `--memory-budget-mib`, and `--export-losses`. The asset path requires the data representation. The binary loss export contains one little-endian binary64 value per scenario.

`results.logical_memory_bytes` is the conservative logical estimate checked after loading inputs and before model fitting or output. It charges the full loaded history, including rows outside `--window`. Fitting and simulation charges use the fitting window and run options. These charges include model and projection scratch, worker buffers and configured stacks, tail retention and bookkeeping, and loss-export chunks. The budget excludes parsing transients, portfolio and provenance data, allocator and runtime overhead, and output transport and serialization. Process RSS is measured separately. The CLI accepts a whole number of MiB, with 1 MiB equal to 1,048,576 bytes.

When a simulation writes both a named result and a loss export, it stages both files before publishing either. Existing files require `--force`. Replacing an existing loss file requires a regular file or symbolic link and a filesystem that allows an adjacent recovery hard link. If publication fails after a file was published, the command attempts to restore the previous file or remove a newly created file. It reports paths and errors for failed cleanup or restoration. Publication uses separate filesystem operations and assumes exclusive access to the destination paths. A process crash or concurrent writer can interrupt recovery. When the result goes to stdout, a write failure triggers the same loss-file recovery, while any bytes already streamed to stdout remain.

Asset simulation accepts `--backend auto|portable|accelerate`. Auto selects Accelerate in the feature-enabled release and portable projection otherwise. The selected backend is recorded in metadata. The portable backend keeps fixed arithmetic order across batch sizes. Accelerate preserves indexed draw identity and fixed-batch reproducibility across worker counts. Floating-point reduction order can vary with batch size and backend.

## Deterministic price stress

Run `riskkernel stress --case <case> --scenario <file.json>` with the usual USD portfolio and holdings files. The command uses the supplied marks and scenario alone.

```json
{
  "schema_version": "1",
  "name": "Equity selloff",
  "shocks": [{"instrument_id": "SPY", "price_return": -0.05}]
}
```

Use a nonblank name and at least one shock. Match instrument IDs exactly to the holdings and specify each ID at most once. A price return is a finite JSON number in decimal units. Use `-0.05` for a 5% price decline. The minimum return is `-1`, which sets the shocked price to zero. An explicit zero counts as a shock. Invalid data returns exit code 3. Arithmetic overflow returns code 4.

The result lists every holding in instrument ID order. Each shocked position's P&L is its signed position value (quantity × mark) times its price return. Positive P&L means a gain. An omitted holding is labeled `unshocked` and has a null return and zero P&L. The report shows the unchanged cash balance, which contributes zero P&L. The portfolio P&L sums the unrounded position P&Ls. CLI output retains binary64 precision with no cent rounding. The command preserves portfolio state and rejects output paths that alias its inputs.
