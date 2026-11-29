"""Independent analytical fixtures for the offline macro-factor CLI."""

import csv
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

import pytest


SCRIPT = Path(__file__).resolve().parents[2] / "scripts/macro_factor_stress.py"
EXPOSURE_HEADER = ["instrument_id", "factor", "reference", "sensitivity", "provenance"]
SCENARIO_HEADER = ["scenario", "factor", "reference", "shock", "rationale"]
FACTORS = ["equity_market_return", "treasury_yield_bp", "credit_spread_bp", "commodity_return"]
REFERENCES = ["Equity basket", "USD Treasury curve", "USD excess credit spread", "Gold price"]
INPUT_NOTE = "supplied: analytical test coefficient"
POSITIONS = [
    ("CMD", -5, 100, ("0", "0", "0", ".75")),
    ("CREDIT", 20, 100, ("0", "4", "3", "0")),
    ("EQ", 10, 100, ("1.2", "0", "0", "0")),
    ("RATE", -10, 100, ("0", "6", "0", "0")),
]

# Record the exact scenario bridge requests. The engine stand-in performs only
# ordinary single-price stress, independent of factor definitions and formulas.
ENGINE = """\
import csv
from hashlib import sha256
import json
import os
from pathlib import Path
import sys

command = sys.argv[1]
arg = sys.argv.index
case = Path(sys.argv[arg("--case") + 1])
paths = [case / "portfolio.json", case / "holdings.csv"]
portfolio = json.loads(paths[0].read_bytes())
with paths[1].open() as fp:
    holdings = sorted(csv.DictReader(fp), key=lambda row: row["instrument_id"])
inputs = [
    {"path": str(p), "bytes": p.stat().st_size, "sha256": sha256(p.read_bytes()).hexdigest()}
    for p in paths
]
metadata = {
    "currency": "USD", "portfolio_as_of": portfolio["as_of"], "nav": portfolio["nav"],
    "portfolio_revision": 0, "inputs": inputs, "build": {"version": "1.0.0"},
}
if command == "exposure":
    record = {"command": command}
    result = {"positions": [{"instrument_id": row["instrument_id"],
                            "dollars": float(row["quantity"]) * float(row["mark_price"])}
                           for row in holdings],
              "cash": portfolio["cash"]}
elif command == "stress":
    request = json.loads(Path(sys.argv[arg("--scenario") + 1]).read_bytes())
    record = {"command": command, "request": request}
    inputs.append({"sha256": "c" * 64})
    shocks = {row["instrument_id"]: row["price_return"] for row in request["shocks"]}
    corruption = json.loads(os.environ.get("FACTOR_TEST_CORRUPT_VALUES", "{}"))
    positions = []
    for row in holdings:
        instrument = row["instrument_id"]
        value = float(row["quantity"]) * float(row["mark_price"])
        shock = shocks.get(instrument)
        positions.append({
            "instrument_id": instrument,
            "position_value_usd": value + corruption.get(instrument, 0),
            "status": "unshocked" if shock is None else "shocked",
            "price_return": shock,
            "pnl_usd": value * (shock or 0),
        })
    result = {"scenario": request["name"], "cash_usd": portfolio["cash"],
              "positions": positions,
              "portfolio_pnl_usd": sum(row["pnl_usd"] for row in positions)}
else:
    raise AssertionError(command)
with (case.parent / "engine-calls.jsonl").open("a") as fp:
    fp.write(json.dumps(record) + "\\n")
print(json.dumps({"schema_version": "1", "command": command, "metadata": metadata, "results": result}))
"""


def write_csv(path, header, rows):
    with path.open("w", newline="") as fp:
        writer = csv.writer(fp)
        writer.writerow(header)
        writer.writerows(rows)


def scenario_rows(name, values):
    return [
        (name, factor, reference, value, "Analytical test move")
        for factor, reference, value in zip(FACTORS, REFERENCES, values)
    ]


@pytest.fixture
def inputs(tmp_path):
    case = tmp_path / "case"
    case.mkdir()
    (case / "portfolio.json").write_text(json.dumps({
        "schema_version": "1", "base_currency": "USD", "as_of": "2026-11-20",
        "nav": 5000, "cash": 3500,
    }))
    write_csv(case / "holdings.csv", ["instrument_id", "quantity", "mark_price"],
              (row[:3] for row in POSITIONS))
    exposures = tmp_path / "exposures.csv"
    write_csv(exposures, EXPOSURE_HEADER, (
        (instrument, factor, reference, value, INPUT_NOTE)
        for instrument, _, _, values in POSITIONS
        for factor, reference, value in zip(FACTORS, REFERENCES, values)
    ))
    scenarios = tmp_path / "scenarios.csv"
    write_csv(scenarios, SCENARIO_HEADER, [
        *scenario_rows("Forward", ("-.10", "100", "150", ".08")),
        *scenario_rows("Reverse", (".10", "-100", "-150", "-.08")),
    ])
    engine = tmp_path / "engine"
    engine.write_text(f"#!{sys.executable}\n" + ENGINE)
    engine.chmod(0o700)
    return case, exposures, scenarios, engine


def run(inputs):
    case, exposures, scenarios, engine = inputs
    return subprocess.run(
        [sys.executable, "-B", str(SCRIPT), "--riskkernel", str(engine), "--case", str(case),
         "--exposures", str(exposures), "--scenarios", str(scenarios)],
        capture_output=True, text=True,
    )


def calls(inputs):
    path = inputs[0].parent / "engine-calls.jsonl"
    return [json.loads(line) for line in path.read_text().splitlines()]


def changes(request):
    return {row["instrument_id"]: row["price_return"] for row in request["shocks"]}


def scenario_report(report, name):
    _, _, section = report.partition(f"\n## {name}\n")
    return section.split("\n## ", 1)[0]


def report_row(report, name):
    return next(line for line in report.splitlines() if line.startswith(f"| {name} |"))


def assert_error(done):
    assert done.returncode == 2, done
    assert not done.stdout
    assert done.stderr


def test_combined_forward_and_reverse_use_one_net_stress_per_instrument(inputs):
    case, exposures, scenarios, _ = inputs
    paths = [*case.iterdir(), exposures, scenarios]
    before = {p: p.read_bytes() for p in paths}
    done = run(inputs)
    assert done.returncode == 0, done.stderr
    assert done.stderr == ""
    trace = calls(inputs)
    assert [entry["command"] for entry in trace] == ["exposure", "stress", "stress"]
    forward, reverse = [entry["request"] for entry in trace[1:]]
    assert forward["name"] == "Forward"
    assert reverse["name"] == "Reverse"
    # Standalone hand calculation: 1.2*(-.10), -6*100/10000,
    # (-4*100 - 3*150)/10000, and .75*.08 respectively.
    expected = {"EQ": -.12, "RATE": -.06, "CREDIT": -.085, "CMD": .06}
    assert len(forward["shocks"]) == len(expected)
    assert len(reverse["shocks"]) == len(expected)
    assert changes(forward) == expected
    assert changes(reverse) == {name: -value for name, value in expected.items()}

    assert "modeled macro factor shocks" in done.stdout.lower()
    forward_report = scenario_report(done.stdout, "Forward")
    reverse_report = scenario_report(done.stdout, "Reverse")
    # Signed exposure order (CMD -500, CREDIT +2000, EQ +1000, RATE -1000)
    # gives forward -30, -170, -120 and +60, and the reverse negates these.
    for symbol, forward_pnl, reverse_pnl in (
        ("CMD", "-$30.00", "+$30.00"),
        ("CREDIT", "-$170.00", "+$170.00"),
        ("EQ", "-$120.00", "+$120.00"),
        ("RATE", "+$60.00", "-$60.00"),
    ):
        assert forward_pnl in report_row(forward_report, symbol)
        assert reverse_pnl in report_row(reverse_report, symbol)
    credit = report_row(forward_report, "CREDIT")
    assert "-4.00% / -$80.00" in credit and "-4.50% / -$90.00" in credit
    assert "+6.00% / -$30.00" in report_row(forward_report, "CMD")
    subtotals = report_row(forward_report, "**Covered factor P&L**")
    assert all(x in subtotals for x in ("-$120.00", "-$20.00", "-$90.00", "-$30.00"))
    assert "- Portfolio P&L: -$260.00" in forward_report
    assert "- Portfolio P&L: +$260.00" in reverse_report
    assert "4/4" in forward_report and "4/4" in reverse_report
    assert "$3,500.00" in done.stdout
    for token in [*REFERENCES, INPUT_NOTE, *(sha256(blob).hexdigest() for blob in before.values())]:
        assert token in done.stdout
    assert {p: p.read_bytes() for p in paths} == before


def test_fractional_basis_points_and_signed_beta_without_inactive_exposures(inputs):
    _, exposures, scenarios, _ = inputs
    source = "source: Synthetic test note dated 2026-11-28"
    write_csv(exposures, EXPOSURE_HEADER, [
        ("EQ", FACTORS[0], REFERENCES[0], "-0.5", source),
        ("EQ", FACTORS[1], REFERENCES[1], "2.5", INPUT_NOTE),
    ])
    write_csv(scenarios, SCENARIO_HEADER, [
        ("Partly modeled", FACTORS[0], REFERENCES[0], "0.2", "Price factor"),
        ("Partly modeled", FACTORS[1], REFERENCES[1], "2.5", "Fractional basis points"),
        ("Partly modeled", FACTORS[2], REFERENCES[2], "0", "Explicit zero"),
    ])
    done = run(inputs)
    assert done.returncode == 0, done.stderr
    # -0.5 * .2 - 2.5 * 2.5 / 10000 = -.100625.
    assert changes(calls(inputs)[-1]["request"]) == {"EQ": -.100625}
    assert "1/4" in done.stdout
    assert "Unavailable" in report_row(done.stdout, "CREDIT")
    assert FACTORS[0] in report_row(done.stdout, "CREDIT")
    assert FACTORS[1] in report_row(done.stdout, "CREDIT")
    assert "0.00% / $0.00" in report_row(done.stdout, "EQ")
    assert source in done.stdout
    # -100.625 rounds half-even to -100.62.
    assert "- Covered subtotal: -$100.62" in done.stdout
    assert "- Portfolio P&L: Unavailable" in done.stdout


def test_missing_one_exposure_does_not_publish_partial_instrument_pnl(inputs):
    _, exposures, _, _ = inputs
    rows = list(csv.reader(exposures.read_text().splitlines()))
    write_csv(exposures, EXPOSURE_HEADER, [
        row for row in rows[1:] if row[:2] != ["CREDIT", FACTORS[2]]
    ])
    done = run(inputs)
    assert done.returncode == 0, done.stderr
    assert changes(calls(inputs)[1]["request"]) == {"EQ": -.12, "RATE": -.06, "CMD": .06}
    before = scenario_report(done.stdout, "Forward")
    assert "3/4" in before
    assert FACTORS[2] in report_row(before, "CREDIT")
    assert "$170.00" not in report_row(before, "CREDIT")
    assert "- Covered subtotal: -$90.00" in before
    assert "- Portfolio P&L: Unavailable" in before


def test_all_missing_exposures_and_explicitly_zero_scenario_are_distinct(inputs):
    _, exposures, scenarios, _ = inputs
    write_csv(exposures, EXPOSURE_HEADER, [])
    write_csv(scenarios, SCENARIO_HEADER, [
        ("Missing inputs", FACTORS[0], REFERENCES[0], "-.10", "Nonzero"),
        ("Zero shock", FACTORS[0], REFERENCES[0], "0", "Explicit zero"),
    ])
    done = run(inputs)
    assert done.returncode == 0, done.stderr
    request = calls(inputs)
    assert [entry["command"] for entry in request] == ["exposure", "stress"]
    assert request[1]["request"]["name"] == "Zero shock"
    assert changes(request[1]["request"]) == {symbol: 0 for symbol, *_ in POSITIONS}
    missing = scenario_report(done.stdout, "Missing inputs")
    assert "- Covered subtotal: Unavailable" in missing
    assert "- Portfolio P&L: Unavailable" in missing
    assert "0/4" in missing
    zero = scenario_report(done.stdout, "Zero shock")
    assert "- Portfolio P&L: $0.00" in zero
    assert "4/4" in zero


@pytest.mark.parametrize("bad_factor, shock", [
    (FACTORS[0], "-1.01"), (FACTORS[3], "-1.01"), (FACTORS[1], "NaN"),
    (FACTORS[2], "Infinity"), (FACTORS[2], "10bp"), (FACTORS[0], "1e9999"),
    (FACTORS[3], "not-a-number"), ("historical_etf_return", "0.02"),
])
def test_rejects_invalid_scenario_shocks_without_partial_output(inputs, bad_factor, shock):
    _, _, scenarios, _ = inputs
    write_csv(scenarios, SCENARIO_HEADER, [
        *scenario_rows("First", ("-.10", "100", "150", ".08")),
        ("Bad", bad_factor, "Bad reference", shock, "Must reject batch"),
    ])
    assert_error(run(inputs))


@pytest.mark.parametrize("factor, value, provenance", [
    (FACTORS[1], "-1", INPUT_NOTE),
    (FACTORS[2], "-1", INPUT_NOTE),
    (FACTORS[0], "NaN", INPUT_NOTE),
    (FACTORS[3], "2", "no explicitly supplied or sourced coefficient"),
    (FACTORS[1], "2", "supplied:"),
    (FACTORS[2], "2", "source:"),
])
def test_rejects_invalid_sensitivities(inputs, factor, value, provenance):
    _, exposures, _, _ = inputs
    write_csv(exposures, EXPOSURE_HEADER, [
        ("EQ", factor, REFERENCES[FACTORS.index(factor)], value, provenance),
    ])
    assert_error(run(inputs))


@pytest.mark.parametrize("mutation", [
    "duplicate_exposure", "unheld_exposure", "duplicate_scenario",
    "exposure_reference", "scenario_reference", "reused_reference",
    "wrong_header", "empty_scenario",
])
def test_rejects_ambiguous_or_misidentified_rows(inputs, mutation):
    _, exposures, scenarios, _ = inputs
    e = list(csv.reader(exposures.read_text().splitlines()))
    s = list(csv.reader(scenarios.read_text().splitlines()))
    if mutation == "duplicate_exposure":
        e.append(e[1])
    elif mutation == "unheld_exposure":
        e[1][0] = "UNKNOWN"
    elif mutation == "duplicate_scenario":
        s.append(s[1])
    elif mutation == "exposure_reference":
        e[1][2] += " other"
    elif mutation == "scenario_reference":
        s[5][2] += " other"
    elif mutation == "reused_reference":
        for row in e[1:] + s[1:]:
            if row[1] == FACTORS[1]:
                row[2] = REFERENCES[0]
    elif mutation == "empty_scenario":
        del s[1:]
    else:
        e[0][2] = "benchmark"
    write_csv(exposures, e[0], e[1:])
    write_csv(scenarios, s[0], s[1:])
    assert_error(run(inputs))


def test_invalid_net_return_is_not_clipped(inputs):
    _, _, scenarios, _ = inputs
    write_csv(scenarios, SCENARIO_HEADER, [
        *scenario_rows("Forward", ("-.10", "100", "150", ".08")),
        ("Unbounded beta loss", FACTORS[0], REFERENCES[0], "-1", "Beta 1.2"),
    ])
    assert_error(run(inputs))


def test_only_net_return_must_be_at_least_negative_one(inputs):
    _, exposures, scenarios, _ = inputs
    write_csv(exposures, EXPOSURE_HEADER, [
        ("EQ", FACTORS[0], REFERENCES[0], "4", INPUT_NOTE),
        ("EQ", FACTORS[2], REFERENCES[2], "5", INPUT_NOTE),
    ])
    write_csv(scenarios, SCENARIO_HEADER, [
        ("Offsetting terms", FACTORS[0], REFERENCES[0], "-0.5", "Standalone term below -100%"),
        ("Offsetting terms", FACTORS[2], REFERENCES[2], "-2500", "Opposite standalone term"),
    ])
    done = run(inputs)
    assert done.returncode == 0, done.stderr
    assert changes(calls(inputs)[-1]["request"]) == {"EQ": -0.75}
    row = report_row(done.stdout, "EQ")
    assert "-200.00% / -$2,000.00" in row and "+125.00% / +$1,250.00" in row
    assert "- Covered subtotal: -$750.00" in done.stdout


@pytest.mark.parametrize("corruptions", [
    {"EQ": 100},
    {"EQ": 0.05, "CREDIT": 0.07},
])
def test_reconciliation_checks_individual_and_aggregate_attribution(inputs, monkeypatch, corruptions):
    # The second perturbation contributes discrepancies of 0.006 and 0.00595
    # USD to two different rows. Both individual differences are within a
    # cent, but the combined difference exceeds that tolerance.
    monkeypatch.setenv("FACTOR_TEST_CORRUPT_VALUES", json.dumps(corruptions))
    assert_error(run(inputs))
