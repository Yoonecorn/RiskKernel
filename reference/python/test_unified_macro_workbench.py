"""Independent CLI tests for routing, coverage and reconciliation."""

from decimal import Decimal
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

import pytest


SCRIPT = Path(__file__).resolve().parents[2] / "scripts/unified_macro_workbench.py"
DATE = "2026-11-20"
START, END, LATER = "2020-02-18", "2020-02-19", "2020-02-20"

# This engine double implements only ordinary signed price stress. It records
# requests to detect whether the unified workflow routed or skipped a scenario.
ENGINE = """\
import csv
from hashlib import sha256
import json
import os
from pathlib import Path
import sys

command = sys.argv[1]
case = Path(sys.argv[sys.argv.index("--case") + 1])
files = [case / "portfolio.json", case / "holdings.csv"]
portfolio = json.loads(files[0].read_bytes())
with files[1].open() as src:
    holdings = {r["instrument_id"]: float(r["quantity"]) * float(r["mark_price"])
                for r in csv.DictReader(src)}
inputs = [{"sha256": sha256(p.read_bytes()).hexdigest()} for p in files]
metadata = {
    "currency": "USD", "portfolio_as_of": portfolio["as_of"],
    "nav": portfolio["nav"], "inputs": inputs,
    "build": {"version": "1.0.0"}, "portfolio_revision": 0,
}
record = {"command": command}
if command == "exposure":
    result = {"cash": portfolio["cash"], "positions": [
        {"instrument_id": s, "dollars": v} for s, v in sorted(holdings.items())
    ]}
else:
    path = Path(sys.argv[sys.argv.index("--scenario") + 1])
    request = json.loads(path.read_bytes())
    record["request"] = request
    inputs.append({"sha256": sha256(path.read_bytes()).hexdigest()})
    shocks = {r["instrument_id"]: r["price_return"] for r in request["shocks"]}
    if request["name"] == os.environ.get("UNIFIED_TEST_CHANGED_CASE"):
        inputs[0]["sha256"] = "f" * 64
    positions = [
        {"instrument_id": s, "position_value_usd": v, "price_return": shocks.get(s),
         "status": "shocked" if s in shocks else "unshocked", "pnl_usd": v * shocks.get(s, 0)}
        for s, v in sorted(holdings.items())
    ]
    total = sum(row["pnl_usd"] for row in positions)
    if request["name"] == os.environ.get("UNIFIED_TEST_BROKEN_TOTAL"):
        total += 1
    result = {"scenario": request["name"], "cash_usd": portfolio["cash"],
              "positions": positions, "portfolio_pnl_usd": total}
with (case.parent / "calls.jsonl").open("a") as fp:
    print(json.dumps(record), file=fp)
print(json.dumps({"schema_version": "1", "command": command, "metadata": metadata, "results": result}))
"""


def write_json(path, body):
    path.write_text(json.dumps(body), encoding="utf-8")


@pytest.fixture
def setup(tmp_path):
    case, folder = tmp_path / "case", tmp_path / "inputs"
    case.mkdir()
    folder.mkdir()
    history = folder / "history"
    history.mkdir()
    write_json(case / "portfolio.json", {
        "schema_version": "1", "base_currency": "USD", "as_of": DATE,
        "nav": 1000, "cash": 200,
    })
    (case / "holdings.csv").write_text(
        "instrument_id,quantity,mark_price\nALPHA,10,100\nBRAVO,-5,100\nCHARLIE,3,100\n"
    )
    (folder / "direct.csv").write_text(
        "scenario,instrument_id,price_return,rationale\n"
        "Cross,ALPHA,-0.10,Decline\nCross,BRAVO,-0.04,Covering gain\n"
        "Reverse,ALPHA,0.05,Rally\nReverse,BRAVO,0.02,Short loses\n"
        "Reverse,CHARLIE,0,Explicit zero\n"
        "Ties,ALPHA,-0.01,Decline\nTies,BRAVO,0.02,Rally\n"
    )
    write_json(folder / "episodes.json", {"schema_version": "1", "episodes": [
        {"name": "Cross", "start": START, "end": END},
        {"name": "Missing all", "start": END, "end": LATER},
    ]})
    raw_prices = (
        f"instrument_id,date,adjusted_close\nALPHA,{START},100\nALPHA,{END},90\n"
        f"BRAVO,{END},25\nCAL,{LATER},51\n"
    ).encode()
    (history / "prices.csv").write_bytes(raw_prices)
    series = [
        {"instrument_id": s,"source_url": f"https://example.com/{s}",
         "retrieved_on": "2026-11-28", "raw_sha256": "a" * 64, "raw_file": f"{s}.json"}
        for s in ("ALPHA", "BRAVO", "CAL")
    ]
    series[1].update(inception_date=END, inception_source_url="https://example.com/inception")
    write_json(history / "manifest.json", {
        "schema_version": "1", "currency": "USD", "adjustment_method": "Fixture adjusted close",
        "prices_sha256": sha256(raw_prices).hexdigest(), "series": series,
    })
    (folder / "factor.csv").write_text(
        "scenario,factor,reference,shock,rationale\n"
        "Cross,equity_market_return,Market,-0.10,Modeled decrease\n"
        "Inactive,equity_market_return,Market,0,Explicit inactive factor\n"
    )
    (folder / "exposures.csv").write_text(
        "instrument_id,factor,reference,sensitivity,provenance\n"
        "ALPHA,equity_market_return,Market,2,supplied: known fixture beta\n"
        "BRAVO,equity_market_return,Market,1,source: fixture reference dated 2026-11-20\n"
    )
    bundle = folder / "bundle.json"
    write_json(bundle, {"schema_version": "1", "explicit": "direct.csv",
                        "historical": {"episodes": "episodes.json", "data": "history"},
                        "factor": {"scenarios": "factor.csv", "exposures": "exposures.csv"}})
    engine = tmp_path / "engine"
    engine.write_text(f"#!{sys.executable}\n" + ENGINE)
    engine.chmod(0o700)
    return case, folder, bundle, engine


def run(setup, format="json"):
    case, _, bundle, engine = setup
    return subprocess.run(
        [sys.executable, "-B", str(SCRIPT), "--riskkernel", str(engine),
         "--case", str(case), "--bundle", str(bundle), "--format", format],
        cwd=case, capture_output=True, text=True,
    )


def result(setup):
    p = run(setup)
    assert (p.returncode, p.stderr) == (0, ""), p
    return json.loads(p.stdout)


def rows(scenario):
    return {row["instrument_id"]: row for row in scenario["positions"]}


def test_all_routes_keep_unrounded_engine_totals_and_type_identity(setup):
    case, folder, bundle, _ = setup
    originals = {p: p.read_bytes() for d in (case, folder, folder / "history")
                 for p in d.iterdir() if p.is_file()}
    report = result(setup)
    values = report["scenarios"]
    assert [(v["type"], v["name"]) for v in values] == [
        ("explicit", "Cross"), ("explicit", "Reverse"), ("explicit", "Ties"),
        ("historical", "Cross"), ("historical", "Missing all"),
        ("factor", "Cross"), ("factor", "Inactive"),
    ]
    checks = [
        (3, -80, -80, "-.08"), (3, 40, 40, ".04"),
        (3, -20, -20, "-.02"), (1, -100, None, None),
        (0, None, None, None), (2, -150, None, None), (3, 0, 0, "0"),
    ]
    for value, (covered, subtotal, full, nav_change) in zip(values, checks, strict=True):
        assert value["coverage"] == {"covered": covered, "total": 3}
        for key, expected in (("covered_subtotal_usd", subtotal), ("portfolio_pnl_usd", full),
                              ("portfolio_pnl_nav_fraction", nav_change)):
            actual = value[key]
            if expected is None:
                assert actual is None
            else:
                assert isinstance(actual, str)
                assert Decimal(actual) == Decimal(expected)
        pnl = [Decimal(row["pnl_usd"]) for row in value["positions"] if row["pnl_usd"] is not None]
        if subtotal is None:
            assert not pnl
        else:
            assert abs(sum(pnl) - subtotal) <= Decimal("0.01")

    assert rows(values[0])["CHARLIE"]["status"] == "unshocked"
    assert rows(values[0])["CHARLIE"]["price_return"] is None
    assert rows(values[1])["CHARLIE"]["status"] == "shocked"
    assert Decimal(rows(values[1])["CHARLIE"]["price_return"]) == 0
    assert rows(values[3])["BRAVO"]["status"] == "unavailable"
    assert "inception" in rows(values[3])["BRAVO"]["reason"]
    assert rows(values[3])["CHARLIE"]["pnl_usd"] is None
    assert rows(values[5])["CHARLIE"]["pnl_usd"] is None
    assert "equity_market_return" in rows(values[5])["CHARLIE"]["reason"]
    assert [r["instrument_id"] for r in values[2]["loss_drivers"]] == ["ALPHA", "BRAVO"]
    assert [r["instrument_id"] for r in values[1]["offsets"]] == ["ALPHA"]
    assert [r["instrument_id"] for r in report["hedge_reversals"]] == ["ALPHA", "BRAVO"]
    assert report["bundle_sha256"] == sha256(originals[bundle]).hexdigest()
    assert report["portfolio"]["portfolio_sha256"] == sha256(originals[case / "portfolio.json"]).hexdigest()
    assert report["inputs"]["historical"]["prices_sha256"] == sha256(
        originals[folder / "history/prices.csv"]
    ).hexdigest()
    assert {p: p.read_bytes() for p in originals} == originals
    calls = [json.loads(line) for line in (case.parent / "calls.jsonl").read_text().splitlines()]
    assert [c["command"] for c in calls] == ["exposure"] + ["stress"] * 6


def test_both_formats_share_semantics_and_repeat_exactly(setup):
    for format in ("json", "markdown"):
        first, second = run(setup, format), run(setup, format)
        assert (first.returncode, first.stderr) == (0, ""), first
        assert (second.returncode, second.stderr, second.stdout) == (0, "", first.stdout)
        assert "Missing all" in first.stdout
    markdown = first.stdout
    assert "inception" in markdown and "known fixture beta" in markdown
    assert "https://example.com/ALPHA" in markdown
    assert "Unavailable" in markdown
    assert "ALPHA" in markdown and "BRAVO" in markdown


def test_markdown_summary_ranks_full_losses_and_warns_about_partial_coverage(setup):
    response = run(setup, "markdown")
    assert (response.returncode, response.stderr) == (0, "")
    summary, comparison = response.stdout.split("## Scenario comparison", 1)
    warnings, ranking = summary.split("### Largest full-portfolio losses", 1)

    assert "## Executive summary" in warnings
    assert "**Missing coverage.** Full portfolio P&L and NAV impact are unavailable" in warnings
    assert "1/3 positions covered, covered subtotal -$100.00. Missing positions: BRAVO, CHARLIE." in warnings
    assert "2/3 positions covered, covered subtotal -$150.00. Missing positions: CHARLIE." in warnings
    assert "0/3 positions covered, no covered subtotal." in warnings
    assert ranking.index("| Cross | Assumed ETF returns | -$80.00") < ranking.index("| Ties |")
    assert "| Ties | Assumed ETF returns | -$20.00 | -2.00% | ALPHA (-$10.00), BRAVO (-$10.00) |" in ranking
    assert "Observed adjusted-close history" not in ranking and "Modeled factor estimates" not in ranking
    assert "| Cross | Modeled factor estimates | Unavailable | Unavailable |" in comparison

    hedge, analysis = comparison.split("## Hedge behavior", 1)[1].split("## Detailed analysis", 1)
    assert "| BRAVO | Cross [explicit], Cross [factor] | Reverse [explicit], Ties [explicit] |" in hedge
    details, provenance = analysis.split("## Data and reproducibility", 1)
    assert "Observed window 2020-02-18 to 2020-02-19." in details
    assert "Covered loss offsets: ALPHA (+$50.00)" in details
    assert "Historical prices CSV SHA-256" in provenance


def test_markdown_summary_handles_no_full_loss_or_reversal(setup):
    _, _, bundle, _ = setup
    write_json(bundle, {"schema_version": "1", "factor": {
        "scenarios": "factor.csv", "exposures": "exposures.csv",
    }})
    response = run(setup, "markdown")
    assert (response.returncode, response.stderr) == (0, "")
    assert "No fully covered scenario has a portfolio loss." in response.stdout
    assert "No holding both offset a loss and lost value" in response.stdout


def test_markdown_summary_calls_out_when_no_scenario_has_full_coverage(setup):
    _, folder, bundle, _ = setup
    write_json(bundle, {"schema_version": "1", "historical": {
        "episodes": "episodes.json", "data": "history",
    }})
    write_json(folder / "episodes.json", {"schema_version": "1", "episodes": [
        {"name": "Missing all", "start": END, "end": LATER},
    ]})
    response = run(setup, "markdown")
    assert (response.returncode, response.stderr) == (0, "")
    assert "Full-portfolio losses cannot be ranked because every scenario has missing coverage." in response.stdout
    assert "0/3 positions covered, no covered subtotal." in response.stdout


def assert_invalid(response, detail):
    assert response.returncode == 2, response
    assert response.stdout == "" and detail.lower() in response.stderr.lower(), response


@pytest.mark.parametrize("damage, detail", [
    ("missing_input", "factor.csv"),
    ("invalid_shock", "price return"),
    ("duplicate_nested", "duplicate"),
    ("unknown_section", "bundle.json"),
    ("empty_bundle", "section"),
])
def test_invalid_inputs_fail_with_no_partial_stdout(setup, damage, detail):
    _, folder, bundle, _ = setup
    if damage == "missing_input":
        (folder / "factor.csv").unlink()
    elif damage == "invalid_shock":
        (folder / "direct.csv").write_text("scenario,instrument_id,price_return,rationale\nBad,ALPHA,-1.1,Invalid\n")
    elif damage == "duplicate_nested":
        bundle.write_text(
            '{"schema_version":"1","historical":{"episodes":"episodes.json","data":"history","data":"other"}}'
        )
    elif damage == "unknown_section":
        write_json(bundle, {"schema_version": "1", "explicit": "direct.csv", "other": "extra"})
    else:
        write_json(bundle, {"schema_version": "1"})
    assert_invalid(run(setup), detail)


@pytest.mark.parametrize("variable, name, detail", [
    ("UNIFIED_TEST_CHANGED_CASE", "Inactive", "snapshot"),
    ("UNIFIED_TEST_BROKEN_TOTAL", "Reverse", "position P&L"),
])
def test_engine_contracts_cannot_be_bypassed_across_groups(setup, monkeypatch, variable, name, detail):
    monkeypatch.setenv(variable, name)
    assert_invalid(run(setup), detail)
