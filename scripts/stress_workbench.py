"""Run RiskKernel price-return scenarios from an editable CSV."""

import argparse
import csv
from decimal import Decimal, InvalidOperation, ROUND_HALF_EVEN, localcontext
from hashlib import sha256
import html
from io import BytesIO, TextIOWrapper
import json
import math
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from typing import NamedTuple


COLUMNS = ["scenario", "instrument_id", "price_return", "rationale"]
CENT = Decimal("0.01")
# Binary64 spans decimal exponents -324 through 308. Leave room for an
# exact sum across that range and for dividing a large P&L by a small NAV.
REPORT_PRECISION = 700
DECIMAL_TOKEN = re.compile(r"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?")


class Shock(NamedTuple):
    price_return: Decimal
    rationale: str


def read_scenarios(path: Path, *, data: bytes | None = None) -> dict[str, dict[str, Shock]]:
    scenarios: dict[str, dict[str, Shock]] = {}
    if data is None:
        data = path.read_bytes()
    with TextIOWrapper(BytesIO(data), encoding="utf-8-sig", newline="") as source:
        reader = csv.reader(source, strict=True)
        try:
            if next(reader, None) != COLUMNS:
                raise ValueError(f"{path}: expected columns {','.join(COLUMNS)}")
            for row in reader:
                if not row:
                    continue
                location = f"{path}:{reader.line_num}"
                if len(row) != len(COLUMNS) or any(not field.strip() for field in row):
                    raise ValueError(f"{location}: expected four nonblank fields")
                name, instrument, raw_shock, rationale = row
                raw_shock = raw_shock.strip()
                try:
                    price_return = Decimal(raw_shock)
                except InvalidOperation as error:
                    raise ValueError(f"{location}: invalid price return {raw_shock!r}") from error
                if (not DECIMAL_TOKEN.fullmatch(raw_shock) or not price_return.is_finite()
                        or not math.isfinite(float(price_return)) or price_return < -1):
                    raise ValueError(f"{location}: price return must be finite and at least -1")
                shocks = scenarios.setdefault(name, {})
                if instrument in shocks:
                    raise ValueError(f"{location}: duplicate instrument {instrument!r} in {name!r}")
                shocks[instrument] = Shock(price_return, rationale)
        except (csv.Error, UnicodeError) as error:
            raise ValueError(f"{path}:{reader.line_num}: {error}") from error
    if not scenarios:
        raise ValueError(f"{path}: at least one shock row is required")
    return scenarios


def _scenario_json(name: str, shocks: dict[str, Shock]) -> str:
    # Decimal tokens have already been validated. Encode the strings as JSON
    # and let the stress engine parse the numeric tokens into binary64.
    rows = ",".join(
        f'{{"instrument_id":{json.dumps(instrument)},"price_return":{shock.price_return}}}'
        for instrument, shock in shocks.items()
    )
    return f'{{"schema_version":"1","name":{json.dumps(name)},"shocks":[{rows}]}}\n'


def _number(value) -> Decimal:
    if type(value) not in (int, Decimal) or not Decimal(value).is_finite():
        raise ValueError("expected a finite number in the stress response")
    return Decimal(value)


def _validate_report(document: dict, name: str, shocks: dict[str, Shock]) -> None:
    metadata, result = document["metadata"], document["results"]
    nav = _number(metadata["nav"])
    if (document["schema_version"] != "1" or document["command"] != "stress"
            or metadata["currency"] != "USD" or result["scenario"] != name or nav <= 0):
        raise ValueError("expected a USD stress report for this scenario with positive NAV")
    _number(result["cash_usd"])
    total = _number(result["portfolio_pnl_usd"])
    seen, shocked, pnls = set(), {}, []
    for row in result["positions"]:
        instrument = row["instrument_id"]
        if not isinstance(instrument, str) or instrument in seen:
            raise ValueError("invalid or repeated instrument in the stress response")
        seen.add(instrument)
        pnl = _number(row["pnl_usd"])
        pnls.append(pnl)
        if row["status"] == "shocked":
            shocked[instrument] = _number(row["price_return"])
        elif row["status"] != "unshocked" or row["price_return"] is not None or pnl != 0:
            raise ValueError(f"invalid unshocked row for {instrument!r}")
    if shocked.keys() != shocks.keys():
        raise ValueError("stress response does not contain the requested shocks")
    for instrument, returned in shocked.items():
        requested = shocks[instrument].price_return
        if float(returned).hex() != float(requested).hex():
            raise ValueError(
                f"price return for {instrument!r} differs after binary64 conversion "
                f"(requested {requested}, returned {returned})"
            )
    with localcontext() as context:
        context.prec = REPORT_PRECISION
        difference = abs(sum(pnls) - total)
    if difference > CENT:
        raise ValueError(f"unrounded position P&L differs from portfolio P&L by USD {difference}")


def _snapshot(document: dict) -> tuple:
    metadata, result = document["metadata"], document["results"]
    portfolio_input, holdings_input, _ = metadata["inputs"]
    return (metadata["portfolio_as_of"], metadata["nav"], result["cash_usd"],
            portfolio_input["sha256"], holdings_input["sha256"],
            tuple(row["instrument_id"] for row in result["positions"]))


def _build_identity(document: dict) -> tuple[str, str]:
    build = document["metadata"]["build"]
    if not isinstance(build, dict):
        raise ValueError("stress response has invalid RiskKernel build metadata")
    commit = build.get("git_commit")
    if isinstance(commit, str) and re.fullmatch(r"[0-9a-fA-F]{7,64}", commit):
        return "commit", commit
    version = build.get("version")
    if isinstance(version, str) and version.strip():
        return "version", version
    raise ValueError("stress response is missing the RiskKernel executable commit or version")


def run_scenarios(riskkernel: Path, case: Path,
                  scenarios: dict[str, dict[str, Shock]]) -> dict[str, dict]:
    documents = {}
    snapshot = None
    build_identity = None
    with tempfile.TemporaryDirectory(prefix="riskkernel-stress-") as folder:
        scenario_path = Path(folder) / "scenario.json"
        for name, shocks in scenarios.items():
            scenario_path.write_text(_scenario_json(name, shocks), encoding="utf-8")
            command = [str(riskkernel.resolve()), "stress", "--case", str(case.resolve()),
                       "--scenario", str(scenario_path), "--no-diagnostics", "--hash-inputs"]
            try:
                run = subprocess.run(command, capture_output=True, text=True, encoding="utf-8")
                if run.returncode:
                    reason = run.stderr.strip().splitlines()
                    detail = reason[0] if reason else "no error detail"
                    raise ValueError(f"stress exited {run.returncode}: {detail}")
                document = json.loads(run.stdout, parse_float=Decimal, parse_int=Decimal)
                _validate_report(document, name, shocks)
                current = _snapshot(document)
                if snapshot is not None and snapshot != current:
                    raise ValueError("portfolio snapshot differs across scenarios")
                current_build = _build_identity(document)
                if build_identity is not None and build_identity != current_build:
                    raise ValueError("RiskKernel executable identity differs across scenarios")
                snapshot = current
                build_identity = current_build
            except (OSError, KeyError, TypeError, ValueError) as error:
                raise ValueError(f"scenario {name!r}: {error}") from error
            documents[name] = document
    return documents


def _literal(text: str) -> str:
    """Render input text literally in Markdown table cells and list items."""
    text = html.escape(" ".join(text.splitlines()), quote=False)
    return re.sub(r"([\\`*_\[\]|~#$])", r"\\\1", text)


def _dollars(amount: Decimal) -> str:
    rounded = amount.quantize(CENT, rounding=ROUND_HALF_EVEN)
    sign = "-" if rounded < 0 else "+" if rounded > 0 else ""
    return f"{sign}${abs(rounded):,.2f}"


def _percent(ratio: Decimal) -> str:
    rounded = (ratio * 100).quantize(CENT, rounding=ROUND_HALF_EVEN)
    return f"{rounded:+.2f}%" if rounded else "0.00%"


def _table_row(cells) -> str:
    return "| " + " | ".join(cells) + " |"


def render_report(scenarios: dict[str, dict[str, Shock]], documents: dict[str, dict],
                  scenario_csv_sha256: str) -> str:
    first = next(iter(documents.values()))
    metadata = first["metadata"]
    portfolio_input, holdings_input, _ = metadata["inputs"]
    build_kind, build_value = _build_identity(first)
    nav = _number(first["metadata"]["nav"])
    cash = _number(first["results"]["cash_usd"])
    results = {name: document["results"] for name, document in documents.items()}
    positions = {
        name: {row["instrument_id"]: row for row in result["positions"]}
        for name, result in results.items()
    }
    totals = {name: _number(result["portfolio_pnl_usd"]) for name, result in results.items()}
    lines = ["# RiskKernel macro scenario workbench", "",
             "ETF price shocks are illustrative assumptions. Parentheses show each applied price return.", ""]
    with localcontext() as context:
        context.prec = REPORT_PRECISION
        lines.extend([
            f"Starting NAV {_dollars(nav).lstrip('+')} and unchanged cash "
            f"{_dollars(cash).lstrip('+')}.",
            "Dollar amounts and percentages are rounded for display to two decimal places "
            "using nearest, ties to even.", "",
            _table_row(["Position", *map(_literal, scenarios)]),
            _table_row(["---"] + ["---:"] * len(scenarios)),
        ])
        for instrument in next(iter(positions.values())):
            cells = [_literal(instrument)]
            for name in scenarios:
                row = positions[name][instrument]
                pnl = _dollars(_number(row["pnl_usd"]))
                if row["status"] == "unshocked":
                    cells.append(f"Unshocked ({pnl})")
                else:
                    cells.append(f"{pnl} ({_percent(_number(row['price_return']))})")
            lines.append(_table_row(cells))
        lines.append(_table_row(["**Portfolio P&L**", *(_dollars(totals[n]) for n in scenarios)]))
        lines.append(_table_row(["**P&L / NAV**", *(_percent(totals[n] / nav) for n in scenarios)]))
        lines.extend(["", "## Largest loss drivers", ""])
        for name in scenarios:
            rows = positions[name]
            worst = min(_number(row["pnl_usd"]) for row in rows.values())
            drivers = [_literal(i) for i, row in rows.items() if row["pnl_usd"] == worst]
            amount = _dollars(worst) + (" each" if len(drivers) > 1 else "")
            summary = f"{', '.join(drivers)} ({amount})" if worst < 0 else "No losing positions"
            lines.append(f"- **{_literal(name)}** — {summary}.")
        lines.extend(["", "## Offsets that reverse", ""])
        offsets = []
        for instrument in next(iter(positions.values())):
            helps = [_literal(name) for name in scenarios
                     if totals[name] < 0 and positions[name][instrument]["pnl_usd"] > 0]
            hurts = [_literal(name) for name in scenarios if positions[name][instrument]["pnl_usd"] < 0]
            if helps and hurts:
                offsets.append(f"- **{_literal(instrument)}** offsets losses in {', '.join(helps)} "
                               f"and adds to losses in {', '.join(hurts)}.")
        lines.extend(offsets or ["None across these scenarios."])
        lines.extend(["", "## Shock rationale"])
        for name, shocks in scenarios.items():
            lines.extend(["", f"### {_literal(name)}", ""])
            for instrument, shock in shocks.items():
                lines.append(f"- **{_literal(instrument)}** {_percent(shock.price_return)} "
                             f"(input {_literal(str(shock.price_return))}) — {_literal(shock.rationale)}")
    lines.extend([
        "", "## Reproducibility", "",
        f"- Portfolio as-of date: {_literal(metadata['portfolio_as_of'])}",
        f"- Portfolio SHA-256: {_literal(portfolio_input['sha256'])}",
        f"- Holdings SHA-256: {_literal(holdings_input['sha256'])}",
        f"- Scenario CSV SHA-256: {scenario_csv_sha256}",
        f"- RiskKernel executable {build_kind}: {_literal(build_value)}",
    ])
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--riskkernel", type=Path, required=True, help="path to the stress-enabled binary")
    parser.add_argument("--case", type=Path, required=True, help="directory with portfolio.json and holdings.csv")
    parser.add_argument("--scenarios", type=Path, required=True, help="CSV of named ETF price shocks")
    args = parser.parse_args()
    try:
        csv_bytes = args.scenarios.read_bytes()
        scenarios = read_scenarios(args.scenarios, data=csv_bytes)
        documents = run_scenarios(args.riskkernel, args.case, scenarios)
        report = render_report(scenarios, documents, sha256(csv_bytes).hexdigest())
    except (OSError, ValueError) as error:
        print(f"stress workbench: {error}", file=sys.stderr)
        return 2
    sys.stdout.write(report)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
