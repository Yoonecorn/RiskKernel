"""Map explicit macro factor shocks to ETF price stress using supplied exposures."""

import argparse
import csv
from decimal import Decimal, DecimalException, localcontext
from hashlib import sha256
from io import BytesIO, TextIOWrapper
import math
from pathlib import Path
import sys
from typing import NamedTuple

from historical_stress_replay import read_portfolio
from stress_workbench import (
    CENT,
    DECIMAL_TOKEN,
    REPORT_PRECISION,
    Shock,
    _build_identity,
    _dollars,
    _literal,
    _number,
    _percent,
    _snapshot,
    _table_row,
    run_scenarios,
)


EXPOSURE_COLUMNS = ["instrument_id", "factor", "reference", "sensitivity", "provenance"]
SCENARIO_COLUMNS = ["scenario", "factor", "reference", "shock", "rationale"]
RETURN_FACTORS = {"equity_market_return", "commodity_return"}
DURATION_FACTORS = {"treasury_yield_bp", "credit_spread_bp"}
FACTOR_IDS = RETURN_FACTORS | DURATION_FACTORS
BP_PER_UNIT = Decimal(10_000)


class Exposure(NamedTuple):
    sensitivity: Decimal
    reference: str
    provenance: str


class FactorShock(NamedTuple):
    amount: Decimal
    reference: str
    rationale: str


def _csv_rows(path, data, columns):
    with TextIOWrapper(BytesIO(data), encoding="utf-8-sig", newline="") as source:
        reader = csv.reader(source, strict=True)
        try:
            if next(reader, None) != columns:
                raise ValueError(f"{path}: expected columns {','.join(columns)}")
            for row in reader:
                if len(row) != len(columns) or any(not field.strip() for field in row):
                    raise ValueError(f"{path}:{reader.line_num}: expected {len(columns)} nonblank fields")
                yield f"{path}:{reader.line_num}", row
        except (csv.Error, UnicodeError) as error:
            raise ValueError(f"{path}:{reader.line_num}: {error}") from error


def _input_number(token, location, label):
    token = token.strip()
    if not DECIMAL_TOKEN.fullmatch(token):
        raise ValueError(f"{location}: {label} must be a finite decimal in binary64 range")
    try:
        number = Decimal(token)
    except DecimalException as error:
        raise ValueError(f"{location}: {label} must be a finite decimal in binary64 range") from error
    binary = float(number)
    if not math.isfinite(binary) or (number != 0 and binary == 0):
        raise ValueError(f"{location}: {label} must be a finite decimal in binary64 range")
    return number


def _validate_reference(factor, reference, references, location):
    if factor not in FACTOR_IDS:
        raise ValueError(f"{location}: unknown factor {factor!r}")
    expected = references.get(factor)
    if expected is not None and reference != expected:
        raise ValueError(f"{location}: reference mismatch for {factor!r}, expected {expected!r}")
    for other_factor, other_reference in references.items():
        if other_factor != factor and other_reference == reference:
            raise ValueError(
                f"{location}: reference {reference!r} is shared by factors {other_factor!r} and {factor!r}"
            )
    references[factor] = reference


def read_scenarios(path, data):
    scenarios, references = {}, {}
    for location, (name, factor, reference, raw, rationale) in _csv_rows(path, data, SCENARIO_COLUMNS):
        _validate_reference(factor, reference, references, location)
        amount = _input_number(raw, location, "shock")
        if factor in RETURN_FACTORS and amount < -1:
            raise ValueError(f"{location}: simple return shock must be greater than or equal to -1")
        scenario = scenarios.setdefault(name, {})
        if factor in scenario:
            raise ValueError(f"{location}: duplicate factor {factor!r} in scenario {name!r}")
        scenario[factor] = FactorShock(amount, reference, rationale)
    if not scenarios:
        raise ValueError(f"{path}: at least one scenario row is required")
    return scenarios, references


def read_exposures(path, data, instruments, references):
    exposures = {}
    references = dict(references)
    held = set(instruments)
    for location, (instrument, factor, reference, raw, provenance) in _csv_rows(path, data, EXPOSURE_COLUMNS):
        if instrument not in held:
            raise ValueError(f"{location}: exposure refers to unheld instrument {instrument!r}")
        _validate_reference(factor, reference, references, location)
        sensitivity = _input_number(raw, location, "sensitivity")
        if factor in DURATION_FACTORS and sensitivity < 0:
            raise ValueError(f"{location}: duration must be nonnegative")
        prefix, _, detail = provenance.partition(":")
        if prefix not in ("source", "supplied") or not detail.strip():
            raise ValueError(f"{location}: provenance requires source: or supplied: with details")
        mapping = exposures.setdefault(instrument, {})
        if factor in mapping:
            raise ValueError(f"{location}: duplicate exposure for {instrument!r} and {factor!r}")
        mapping[factor] = Exposure(sensitivity, reference, provenance)
    return exposures


def map_shocks(scenarios, exposures, instruments):
    requests, modeled, missing = {}, {}, {}
    for name, shocks in scenarios.items():
        requests[name], modeled[name], missing[name] = {}, {}, {}
        active = {factor for factor, shock in shocks.items() if shock.amount != 0}
        for instrument in instruments:
            sensitivities = exposures.get(instrument, {})
            absent = [f for f in shocks if f in active and f not in sensitivities]
            if absent:
                missing[name][instrument] = absent
                continue
            returns = {}
            for factor, shock in shocks.items():
                if factor not in active:
                    returns[factor] = Decimal(0)
                    continue
                contribution = sensitivities[factor].sensitivity * shock.amount
                if factor in DURATION_FACTORS:
                    contribution = -contribution / BP_PER_UNIT
                if not math.isfinite(float(contribution)):
                    raise ValueError(f"scenario {name!r}, {instrument!r}: factor {factor!r} return exceeds binary64 range")
                returns[factor] = contribution
            net = sum(returns.values(), Decimal(0))
            if not math.isfinite(float(net)) or net < -1:
                raise ValueError(f"scenario {name!r}, {instrument!r}: net modeled return must be finite and at least -1")
            modeled[name][instrument] = returns
            requests[name][instrument] = Shock(net, "Sum of independent modeled factor returns")
    return {name: shocks for name, shocks in requests.items() if shocks}, modeled, missing


def attribute(portfolio, modeled, documents, scenarios):
    positions, subtotals, totals = {}, {}, {}
    expected = (portfolio.as_of.isoformat(), *portfolio[1:])
    for name, document in documents.items():
        snapshot = (*_snapshot(document), _build_identity(document))
        if snapshot != expected:
            raise ValueError(f"scenario {name!r}: portfolio or executable differs from exposure")
        positions[name] = {}
        subtotals[name] = dict.fromkeys(scenarios[name], Decimal(0))
        totals[name] = _number(document["results"]["portfolio_pnl_usd"])
        for row in document["results"]["positions"]:
            instrument = row["instrument_id"]
            if instrument not in modeled[name]:
                continue
            value = _number(row["position_value_usd"])
            pnl = _number(row["pnl_usd"])
            factors = {factor: value * move for factor, move in modeled[name][instrument].items()}
            if not all(math.isfinite(float(amount)) for amount in factors.values()):
                raise ValueError(f"scenario {name!r}, {instrument!r}: factor P&L exceeds binary64 range")
            difference = abs(sum(factors.values()) - pnl)
            if difference > CENT:
                raise ValueError(f"scenario {name!r}, {instrument!r}: factor P&L reconciliation exceeds $0.01")
            positions[name][instrument] = (_number(row["price_return"]), pnl, factors)
            for factor, amount in factors.items():
                subtotals[name][factor] += amount
        if abs(sum(subtotals[name].values()) - totals[name]) > CENT:
            raise ValueError(f"scenario {name!r}: portfolio factor P&L reconciliation exceeds $0.01")
    return positions, subtotals, totals


def render_report(scenarios, exposures, portfolio, exposed_hash, scenario_hash,
                  modeled, missing, positions, subtotals, totals):
    lines = [
        "# Modeled macro factor shocks", "",
        f"Portfolio as-of date {portfolio.as_of}, starting NAV {_dollars(portfolio.nav).lstrip('+')}, "
        f"unchanged cash {_dollars(portfolio.cash).lstrip('+')}.", "",
        "Return factors use simple decimal price returns and unitless betas. "
        "Treasury and credit shocks use basis points and nonnegative durations in years. "
        "Positive basis points mean rising Treasury yields or widening credit spreads. "
        "These are modeled linear sensitivities, separate from observed historical returns.", "",
        "Each factor cell shows ETF return contribution / signed dollar P&L. "
        "Dollar and percent values are rounded for display to two decimals.", "",
    ]
    for name, shocks in scenarios.items():
        factors = list(shocks)
        lines.extend([
            f"## {_literal(name)}", "",
            "| Factor | Reference | Shock | Rationale |",
            "| --- | --- | ---: | --- |",
        ])
        for factor, shock in shocks.items():
            units = "decimal return" if factor in RETURN_FACTORS else "bp"
            lines.append(_table_row([factor, _literal(shock.reference), f"{shock.amount} {units}", _literal(shock.rationale)]))
        lines.extend([
            "",
            _table_row(["Position", *factors, "Modeled ETF return", "Position P&L"]),
            _table_row(["---", *(["---:"] * (len(factors) + 2))]),
        ])
        for instrument in portfolio.instruments:
            if instrument in missing[name]:
                absent = ", ".join(missing[name][instrument])
                cells = ["Unavailable"] * (len(factors) + 1) + [f"Unavailable (missing {absent})"]
            else:
                move, pnl, factor_pnl = positions[name][instrument]
                cells = [
                    f"{_percent(modeled[name][instrument][factor])} / {_dollars(factor_pnl[factor])}"
                    for factor in factors
                ]
                cells.extend([_percent(move), _dollars(pnl)])
            lines.append(_table_row([_literal(instrument), *cells]))
        factor_totals = [
            _dollars(subtotals[name][factor]) if name in subtotals else "Unavailable"
            for factor in factors
        ]
        covered = _dollars(totals[name]) if name in totals else "Unavailable"
        complete = name in totals and not missing[name]
        full = covered if complete else "Unavailable"
        nav_move = _percent(totals[name] / portfolio.nav) if complete else "Unavailable"
        lines.extend([
            _table_row(["**Covered factor P&L**", *factor_totals, "—", "—"]), "",
            f"- Covered holdings: {len(modeled[name])}/{len(portfolio.instruments)}",
            f"- Covered subtotal: {covered}",
            f"- Portfolio P&L: {full}",
            f"- Portfolio P&L / NAV: {nav_move}", "",
        ])
    lines.extend([
        "## Sensitivity provenance", "",
        "| Instrument | Factor | Reference | Sensitivity | Provenance |",
        "| --- | --- | --- | ---: | --- |",
    ])
    for instrument in portfolio.instruments:
        for factor, exposure in exposures.get(instrument, {}).items():
            units = "beta" if factor in RETURN_FACTORS else "years"
            lines.append(_table_row([
                _literal(instrument), factor, _literal(exposure.reference),
                f"{exposure.sensitivity} {units}", _literal(exposure.provenance),
            ]))
    if not exposures:
        lines.append(_table_row(["Unavailable", "—", "—", "—", "No supplied sensitivities"]))
    lines.extend([
        "", "## Reproducibility", "",
        f"- Portfolio SHA-256: {portfolio.portfolio_hash}",
        f"- Holdings SHA-256: {portfolio.holdings_hash}",
        f"- Exposures CSV SHA-256: {exposed_hash}",
        f"- Factor scenarios CSV SHA-256: {scenario_hash}",
        f"- RiskKernel executable {portfolio.build[0]}: {_literal(portfolio.build[1])}",
    ])
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--riskkernel", type=Path, required=True, help="path to the stress-enabled binary")
    parser.add_argument("--case", type=Path, required=True, help="directory with portfolio.json and holdings.csv")
    parser.add_argument("--exposures", type=Path, required=True, help="CSV of supplied instrument exposures")
    parser.add_argument("--scenarios", type=Path, required=True, help="CSV of independent macro factor shocks")
    args = parser.parse_args()
    try:
        shock_bytes = args.scenarios.read_bytes()
        exposure_bytes = args.exposures.read_bytes()
        scenarios, references = read_scenarios(args.scenarios, shock_bytes)
        portfolio = read_portfolio(args.riskkernel, args.case)
        exposures = read_exposures(args.exposures, exposure_bytes, portfolio.instruments, references)
        with localcontext() as context:
            context.prec = REPORT_PRECISION
            requests, modeled, missing = map_shocks(scenarios, exposures, portfolio.instruments)
            documents = run_scenarios(args.riskkernel, args.case, requests)
            positions, subtotals, totals = attribute(portfolio, modeled, documents, scenarios)
            report = render_report(
                scenarios, exposures, portfolio, sha256(exposure_bytes).hexdigest(),
                sha256(shock_bytes).hexdigest(), modeled, missing, positions, subtotals, totals,
            )
    except (OSError, KeyError, TypeError, DecimalException, ValueError) as error:
        print(f"macro factor stress: {error}", file=sys.stderr)
        return 2
    sys.stdout.write(report)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
