"""Focused checks of the workbench's validation and report provenance."""

from decimal import Decimal
from hashlib import sha256
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

import pytest


SCRIPT = Path(__file__).resolve().parents[2] / "scripts/stress_workbench.py"
spec = importlib.util.spec_from_file_location("stress_workbench", SCRIPT)
workbench = importlib.util.module_from_spec(spec)
spec.loader.exec_module(workbench)

COMMIT = "11ac69d7e528088483bafde732f1b811d30b8903"
PORTFOLIO_HASH = "a" * 64
HOLDINGS_HASH = "b" * 64
HEADER = "scenario,instrument_id,price_return,rationale\r\n"


def _report(name, shocks, commit=COMMIT):
    return {
        "schema_version": "1",
        "command": "stress",
        "metadata": {
            "portfolio_as_of": "2026-11-20",
            "currency": "USD",
            "nav": 100,
            "inputs": [
                {"sha256": PORTFOLIO_HASH},
                {"sha256": HOLDINGS_HASH},
                {"sha256": "c" * 64},
            ],
            "build": {"git_commit": commit, "version": "1.0.0"},
        },
        "results": {
            "scenario": name,
            "cash_usd": 0,
            "portfolio_pnl_usd": 0,
            "positions": [
                {
                    "instrument_id": instrument,
                    "status": "unshocked" if shock is None else "shocked",
                    "price_return": shock,
                    "pnl_usd": 0,
                }
                for instrument, shock in shocks.items()
            ],
        },
    }


@pytest.mark.parametrize(
    "requested, returned, match",
    [
        ("0.1000000000000000055511151231257827", "0.1", True),
        ("0.1", "0.10000000000000002", False),
        ("5e-324", "4.9406564584124654e-324", True),
        ("0", "5e-324", False),
        ("-0", "-0.0", True),
        ("-0", "0", False),
    ],
)
def test_shock_comparison_uses_exact_binary64(requested, returned, match):
    shocks = {"IEF": workbench.Shock(Decimal(requested), "Test price move")}
    response = _report("Test", {"IEF": Decimal(returned)})
    if match:
        workbench._validate_report(response, "Test", shocks)
    else:
        with pytest.raises(ValueError, match="IEF.*differs after binary64 conversion"):
            workbench._validate_report(response, "Test", shocks)


@pytest.mark.parametrize(
    "returned, diagnostic",
    [
        ({"IEF": Decimal("0.2"), "SPY": Decimal("0.1")}, "IEF.*differs after binary64"),
        ({"IEF": Decimal("0.1"), "SPY": None}, "does not contain the requested shocks"),
        ({"IEF": Decimal("0.1"), "SPY": Decimal("0.2"), "GLD": 0},
         "does not contain the requested shocks"),
    ],
)
def test_keeps_membership_checks_and_rejects_swapped_shocks(returned, diagnostic):
    shocks = {
        "IEF": workbench.Shock(Decimal("0.1"), "Treasury move"),
        "SPY": workbench.Shock(Decimal("0.2"), "Equity move"),
    }
    with pytest.raises(ValueError, match=diagnostic):
        workbench._validate_report(_report("Test", returned), "Test", shocks)


def _cli(monkeypatch, case, csv_path, engine):
    monkeypatch.setattr(workbench.subprocess, "run", engine)
    monkeypatch.setattr(
        sys, "argv",
        [str(SCRIPT), "--case", str(case), "--scenarios", str(csv_path),
         "--riskkernel", str(case / "riskkernel")],
    )
    return workbench.main()


def _read_request(command):
    return json.loads(Path(command[command.index("--scenario") + 1]).read_text())


@pytest.mark.parametrize("commit", [COMMIT, "development"])
def test_report_fingerprints_original_csv_bytes_and_engine_inputs(tmp_path, monkeypatch, capsys, commit):
    path = tmp_path / "scenarios.csv"
    source = ("\ufeff" + HEADER + 'Growth scare,IEF,0.04,"Flight to Treasuries"\r\n').encode()
    path.write_bytes(source)

    def engine(command, **kwargs):
        request = _read_request(command)
        assert request["shocks"] == [{"instrument_id": "IEF", "price_return": 0.04}]
        path.write_bytes(b"Changed after parsing")
        response = _report(request["name"], {"IEF": 0.04}, commit)
        return subprocess.CompletedProcess(command, 0, json.dumps(response), "")

    assert _cli(monkeypatch, tmp_path, path, engine) == 0
    captured = capsys.readouterr()
    assert captured.err == ""
    for expected in (
        "Portfolio as-of date: 2026-11-20",
        f"Portfolio SHA-256: {PORTFOLIO_HASH}",
        f"Holdings SHA-256: {HOLDINGS_HASH}",
        f"Scenario CSV SHA-256: {sha256(source).hexdigest()}",
        f"RiskKernel executable {'version: 1.0.0' if commit == 'development' else f'commit: {commit}'}",
    ):
        assert expected in captured.out
    assert sha256(path.read_bytes()).hexdigest() not in captured.out


def test_preserves_explicit_signed_zero_in_json_integer_response(tmp_path, monkeypatch, capsys):
    path = tmp_path / "scenarios.csv"
    path.write_text(HEADER + "Test,IEF,-0,Explicit zero\r\n")

    def engine(command, **kwargs):
        response = json.dumps(_report("Test", {"IEF": -0.0, "SPY": None}))
        response = response.replace('"price_return": -0.0', '"price_return": -0')
        return subprocess.CompletedProcess(command, 0, response, "")

    assert _cli(monkeypatch, tmp_path, path, engine) == 0
    assert "Unshocked ($0.00)" in capsys.readouterr().out


@pytest.mark.parametrize(
    "return_value, last_commit, diagnostic",
    [
        (0.10000000000000002, COMMIT, "differs after binary64 conversion"),
        (0.1, "1" * 40, "executable identity differs across scenarios"),
    ],
)
def test_later_scenario_failure_emits_no_partial_report(
    tmp_path, monkeypatch, capsys, return_value, last_commit, diagnostic,
):
    path = tmp_path / "scenarios.csv"
    path.write_text(HEADER + "First,IEF,0.1,Price increase\r\nLast,IEF,0.1,Price increase\r\n")

    def engine(command, **kwargs):
        name = _read_request(command)["name"]
        response = (
            _report(name, {"IEF": return_value}, last_commit) if name == "Last"
            else _report(name, {"IEF": 0.1})
        )
        return subprocess.CompletedProcess(command, 0, json.dumps(response), "")

    assert _cli(monkeypatch, tmp_path, path, engine) == 2
    captured = capsys.readouterr()
    assert captured.out == ""
    assert "scenario 'Last'" in captured.err and diagnostic in captured.err
