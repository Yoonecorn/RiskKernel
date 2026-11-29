"""Check the offline synthetic scenarios against their analytical P&L."""
from argparse import ArgumentParser
from decimal import Decimal
from pathlib import Path
import json
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
EXPECTED = {
    ("explicit", "Synthetic price shock"): (4, -200, -200, "unshocked"),
    ("historical", "Synthetic full window"): (4, -240, -240, "shocked"),
    ("historical", "Synthetic partial window"): (3, -40, None, "unavailable"),
    ("factor", "Combined selloff"): (4, -260, -260, "shocked"),
    ("factor", "Reverse shocks"): (4, 260, 260, "shocked"),
}


def check_amount(actual, expected):
    if expected is None:
        assert actual is None
    else:
        assert isinstance(actual, str)
        assert abs(Decimal(actual) - Decimal(expected)) <= Decimal("1e-9")


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--riskkernel", type=Path, default=ROOT / "target/release/riskkernel")
    args = parser.parse_args()
    command = [
        sys.executable, "-B", str(ROOT / "scripts/unified_macro_workbench.py"),
        "--riskkernel", str(args.riskkernel.resolve()),
        "--case", str(ROOT / "examples/macro-factor-stress"),
        "--bundle", str(ROOT / "examples/synthetic-stress/bundle.json"),
        "--format", "json",
    ]
    report = subprocess.check_output(command)
    assert subprocess.check_output(command) == report
    result = json.loads(report)
    assert result["schema_version"] == "1"
    scenarios = {(item["type"], item["name"]): item for item in result["scenarios"]}
    assert list(scenarios) == list(EXPECTED)
    for key, (covered, subtotal, full, gold_status) in EXPECTED.items():
        item = scenarios[key]
        assert item["coverage"] == {"covered": covered, "total": 4}
        check_amount(item["covered_subtotal_usd"], subtotal)
        check_amount(item["portfolio_pnl_usd"], full)
        rows = {row["instrument_id"]: row for row in item["positions"]}
        assert rows["GOLD_SAMPLE"]["status"] == gold_status
        if full is None:
            assert item["portfolio_pnl_nav_fraction"] is None
            assert rows["GOLD_SAMPLE"]["pnl_usd"] is None
        if gold_status == "unshocked":
            assert rows["GOLD_SAMPLE"]["price_return"] is None
            check_amount(rows["GOLD_SAMPLE"]["pnl_usd"], 0)
    print("Five synthetic stress scenarios passed, including partial coverage and byte-identical reruns.")


if __name__ == "__main__":
    main()
