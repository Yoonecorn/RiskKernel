"""Focused offline coverage and input checks for historical macro stress replay."""

import csv
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

import pytest


SCRIPT = Path(__file__).resolve().parents[2] / "scripts/historical_stress_replay.py"
START = "2020-02-18"
END = "2020-02-19"
NEXT = "2020-02-20"
PRICE_HEADER = "instrument_id,date,adjusted_close\n"
PRICE_ROWS = (
    f"SPLT,{START},50\nSPLT,{END},50\nSPLT,{NEXT},48\n"
    f"DIST,{START},100\nDIST,{END},102\n"
    f"NEW,{END},25\nNEW,{NEXT},26\n"
)

# An isolated deterministic stand-in records what the wrapper actually sends.
# Genuine Rust parity for the acquired data is checked separately.
ENGINE = """\
import csv
import hashlib
import json
from pathlib import Path
import sys

command = sys.argv[1]
case = Path(sys.argv[sys.argv.index("--case") + 1])
paths = [case / "portfolio.json", case / "holdings.csv"]
portfolio = json.loads(paths[0].read_bytes())
holdings = sorted(csv.DictReader(paths[1].open()), key=lambda row: row["instrument_id"])
inputs = [
    {"path": str(p), "bytes": p.stat().st_size, "sha256": hashlib.sha256(p.read_bytes()).hexdigest()}
    for p in paths
]
metadata = {
    "currency": "USD", "portfolio_as_of": portfolio["as_of"], "nav": portfolio["nav"],
    "portfolio_revision": 0, "inputs": inputs, "build": {"version": "1.0.0"},
}
with (case.parent / "engine-calls.jsonl").open("a") as fp:
    if command == "exposure":
        print(json.dumps({"command": command}), file=fp)
        result = {"positions": [{"instrument_id": row["instrument_id"]} for row in holdings],
                  "cash": portfolio["cash"]}
    elif command == "stress":
        request = json.loads(Path(sys.argv[sys.argv.index("--scenario") + 1]).read_bytes())
        print(json.dumps({"command": command, "request": request}), file=fp)
        inputs.append({"sha256": "c" * 64})
        shocks = {row["instrument_id"]: row["price_return"] for row in request["shocks"]}
        positions = []
        for row in holdings:
            instrument = row["instrument_id"]
            exposure = float(row["quantity"]) * float(row["mark_price"])
            shock = shocks.get(instrument)
            positions.append({"instrument_id": instrument, "position_value_usd": exposure,
                              "status": "unshocked" if shock is None else "shocked",
                              "price_return": shock, "pnl_usd": exposure * (shock or 0.0)})
        result = {"scenario": request["name"], "cash_usd": portfolio["cash"], "positions": positions,
                  "portfolio_pnl_usd": sum(row["pnl_usd"] for row in positions)}
    else:
        raise AssertionError(command)
print(json.dumps({"schema_version": "1", "command": command, "metadata": metadata, "results": result}))
"""


def write_json(path, value):
    path.write_text(json.dumps(value))


@pytest.fixture
def fixture(tmp_path):
    case = tmp_path / "case"
    data = tmp_path / "data"
    case.mkdir()
    data.mkdir()
    snapshots = [
        ("SPLT", 100), ("DIST", 200), ("NEW", 300), ("ABS", 400),
    ]
    write_json(case / "portfolio.json", {
        "schema_version": "1", "base_currency": "USD", "as_of": "2026-11-20",
        "nav": 1050, "cash": 50,
    })
    with (case / "holdings.csv").open("w", newline="") as fp:
        writer = csv.writer(fp)
        writer.writerow(["instrument_id", "quantity", "mark_price"])
        writer.writerows((instrument, 1, value) for instrument, value in snapshots)

    records = [
        {
            "instrument_id": symbol,
            "source_url": f"https://example.com/{symbol}",
            "retrieved_on": "2026-11-28",
            "raw_sha256": "a" * 64,
            "raw_file": f"{symbol}.json",
        }
        for symbol in ("SPLT", "DIST", "NEW")
    ]
    records[2].update({
        "inception_date": END,
        "inception_source_url": "https://example.com/fund/NEW",
    })
    manifest = {
        "schema_version": "1", "currency": "USD",
        "adjustment_method": "Fixture vendor split and cash-distribution adjusted close",
        "series": records,
    }
    save_prices(data, manifest, PRICE_ROWS)

    episodes = tmp_path / "episodes.json"
    save_episodes(episodes, ("Action window", START, END), ("Later window", END, NEXT))
    engine = tmp_path / "engine"
    engine.write_text(f"#!{sys.executable}\n" + ENGINE)
    engine.chmod(0o700)
    return case, episodes, data, engine


def save_prices(data, manifest, price_rows):
    prices = (PRICE_HEADER + price_rows).encode()
    (data / "prices.csv").write_bytes(prices)
    manifest["prices_sha256"] = sha256(prices).hexdigest()
    write_json(data / "manifest.json", manifest)


def save_episodes(path, *windows):
    write_json(path, {
        "schema_version": "1",
        "episodes": [{"name": label, "start": start, "end": end} for label, start, end in windows],
    })


def run(fixture):
    case, episodes, data, engine = fixture
    return subprocess.run(
        [sys.executable, "-B", str(SCRIPT), "--riskkernel", str(engine), "--case", str(case),
         "--episodes", str(episodes), "--data", str(data)],
        capture_output=True, text=True,
    )


def calls(fixture):
    return [
        json.loads(line) for line in
        (fixture[0].parent / "engine-calls.jsonl").read_text().splitlines()
    ]


def report_row(report, label):
    return next(line for line in report.splitlines() if line.startswith(f"| {label} |"))


def test_adjusted_closes_and_partial_coverage_are_not_zero_filled(fixture):
    case, _, data, _ = fixture
    before = {p: p.read_bytes() for p in case.iterdir()}
    done = run(fixture)
    assert done.returncode == 0, done.stderr
    invoked = calls(fixture)
    assert [call["command"] for call in invoked] == ["exposure", "stress", "stress"]
    first, second = [{row["instrument_id"]: row["price_return"] for row in call["request"]["shocks"]}
                     for call in invoked[1:]]
    # A 2-for-1 split could give raw 100→50, while adjusted 50→50 must yield zero.
    # A cash distribution could give raw 105→102, while adjusted 100→102 is +2%.
    assert first == {"DIST": 0.02, "SPLT": 0}
    assert second == {"NEW": 0.04, "SPLT": -0.04}
    report = done.stdout
    assert all(date in report for date in (START, END, NEXT))
    assert "Unavailable" in report_row(report, "NEW")
    assert "inception" in report_row(report, "NEW").lower()
    assert END in report_row(report, "NEW")
    assert "Unavailable" in report_row(report, "DIST")
    assert NEXT in report_row(report, "DIST")
    assert report_row(report, "ABS").count("Unavailable") == 2
    assert "0.00%" in report_row(report, "SPLT")
    assert all(amount in report for amount in ("$4.00", "$8.00", "$50.00"))
    total = next(line for line in report.splitlines() if line.startswith("|") and "Portfolio P&L" in line)
    assert total.count("Unavailable") == 2
    manifest = json.loads((data / "manifest.json").read_text())
    assert manifest["prices_sha256"] in report
    assert "Fixture vendor split and cash-distribution adjusted close" in report
    assert "The example uses reconstructed adjusted closes." in report
    assert "Published total-return indices follow their own reinvestment rules." in report
    assert "https://example.com/SPLT" in report and "2026-11-28" in report
    assert before == {p: p.read_bytes() for p in case.iterdir()}


def test_no_covered_holding_emits_no_stress_request(fixture):
    case, episodes, _, _ = fixture
    (case / "holdings.csv").write_text("instrument_id,quantity,mark_price\nABS,1,400\n")
    portfolio = json.loads((case / "portfolio.json").read_text())
    portfolio["nav"] = 450
    write_json(case / "portfolio.json", portfolio)
    save_episodes(episodes, ("No coverage", START, END))
    done = run(fixture)
    assert done.returncode == 0, done.stderr
    assert [c["command"] for c in calls(fixture)] == ["exposure"]
    assert "Unavailable" in report_row(done.stdout, "ABS")
    for label in ("Covered subtotal", "Portfolio P&L"):
        row = next(r for r in done.stdout.splitlines() if r.startswith("|") and label in r)
        assert "Unavailable" in row and "$0.00" not in row


def assert_failure(done, *diagnostics):
    assert done.returncode == 2, done
    assert done.stdout == ""
    assert all(text in done.stderr.lower() for text in diagnostics), done.stderr


@pytest.mark.parametrize("invalid_date", ["2020-02-22", "2020-02-17"])
def test_nontrading_date_is_rejected_without_rolling(fixture, invalid_date):
    _, path, _, _ = fixture
    if invalid_date < START:
        save_episodes(path, ("Holiday", invalid_date, END))
    else:
        save_episodes(path, ("Weekend", START, invalid_date))
    assert_failure(run(fixture), invalid_date)


def test_rejects_stale_price_fingerprint(fixture):
    _, _, data, _ = fixture
    (data / "prices.csv").write_text(PRICE_HEADER + PRICE_ROWS.replace(",102", ",103"))
    assert_failure(run(fixture), "sha-256")


@pytest.mark.parametrize("bad_row", [
    f"DIST,{END},102\n",
    f"DIST,{NEXT},NaN\n",
    f"DIST,{NEXT},0\n",
    f"UNDECLARED,{NEXT},5\n",
])
def test_rejects_invalid_observations_even_with_matching_fingerprint(fixture, bad_row):
    _, _, data, _ = fixture
    manifest = json.loads((data / "manifest.json").read_text())
    save_prices(data, manifest, PRICE_ROWS + bad_row)
    assert_failure(run(fixture))


@pytest.mark.parametrize("windows", [
    [("Same name", START, END), ("Same name", END, NEXT)],
    [("Reverse", END, START)],
    [("Not ISO", "20200218", END)],
])
def test_invalid_episode_documents_produce_no_partial_output(fixture, windows):
    _, path, _, _ = fixture
    save_episodes(path, *windows)
    assert_failure(run(fixture))
