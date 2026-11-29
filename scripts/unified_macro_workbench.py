"""Compare explicit, historical and factor scenarios on one saved USD portfolio."""

import argparse
from decimal import Decimal, DecimalException, localcontext
from hashlib import sha256
import json
from pathlib import Path
import sys

import historical_stress_replay as historical
import macro_factor_stress as factor
import stress_workbench as stress


TYPES = {
    "explicit": "Assumed ETF returns",
    "historical": "Observed adjusted-close history",
    "factor": "Modeled factor estimates",
}


def read_bundle(path):
    spec, digest = historical._json(path)
    try:
        check_bundle_fields(spec, "bundle", ("schema_version",), tuple(TYPES))
        paths = {}
        if spec["schema_version"] != "1" or len(spec) == 1:
            raise ValueError("expected schema_version 1 and at least one scenario section")
        for kind, fields in (("historical", ("episodes", "data")),
                             ("factor", ("scenarios", "exposures"))):
            if kind in spec:
                check_bundle_fields(spec[kind], kind, fields)
                paths[kind] = {key: bundle_path(path, spec[kind][key], f"{kind}.{key}") for key in fields}
        if "explicit" in spec:
            paths["explicit"] = bundle_path(path, spec["explicit"], "explicit")
        return paths, digest
    except ValueError as error:
        raise ValueError(f"{path}: {error}") from error


def check_bundle_fields(obj, label, required, optional=()):
    if not isinstance(obj, dict):
        raise ValueError(f"{label} must be a JSON object")
    extra = sorted(obj.keys() - set(required) - set(optional))
    if extra:
        raise ValueError(f"{label} has unexpected fields: {', '.join(map(repr, extra))}")
    missing = sorted(set(required) - obj.keys())
    if missing:
        raise ValueError(f"{label} is missing required fields: {', '.join(map(repr, missing))}")


def bundle_path(bundle, value, label):
    return bundle.absolute().parent / historical._nonblank(value, label)


def scenario_rows(portfolio, kind, name, document, missing):
    if document is None:
        if len(missing) != len(portfolio.instruments):
            raise ValueError(f"{kind} scenario {name!r}: missing stress response for covered holdings")
        result = None
        returned = {}
    else:
        snapshot = (*stress._snapshot(document), stress._build_identity(document))
        if snapshot != (portfolio.as_of.isoformat(), *portfolio[1:]):
            raise ValueError(f"{kind} scenario {name!r}: portfolio or executable differs from exposure")
        result = document["results"]
        returned = {row["instrument_id"]: row for row in result["positions"]}

    rows = []
    for instrument in portfolio.instruments:
        if instrument in missing:
            if instrument in returned and returned[instrument]["status"] != "unshocked":
                raise ValueError(f"{kind} scenario {name!r}: stress response shocks an unavailable holding")
            rows.append({
                "instrument_id": instrument, "status": "unavailable", "price_return": None,
                "pnl_usd": None, "reason": missing[instrument],
            })
            continue
        raw = returned[instrument]
        price_return = raw["price_return"]
        rows.append({
            "instrument_id": instrument, "status": raw["status"],
            "price_return": stress._number(price_return) if price_return is not None else None,
            "pnl_usd": stress._number(raw["pnl_usd"]), "reason": None,
        })

    subtotal = stress._number(result["portfolio_pnl_usd"]) if result is not None else None
    full = subtotal if not missing else None
    losses = [row for row in rows if row["pnl_usd"] is not None and row["pnl_usd"] < 0]
    worst = min((row["pnl_usd"] for row in losses), default=None)
    return {
        "type": kind, "type_label": TYPES[kind], "name": name,
        "coverage": {"covered": len(rows) - len(missing), "total": len(rows)},
        "covered_subtotal_usd": subtotal, "portfolio_pnl_usd": full,
        "portfolio_pnl_nav_fraction": full / portfolio.nav if full is not None else None,
        "positions": rows,
        "loss_drivers": pnl_items(row for row in losses if row["pnl_usd"] == worst),
        "offsets": pnl_items(row for row in rows if losses and row["pnl_usd"] is not None
                             and row["pnl_usd"] > 0),
    }


def pnl_items(rows):
    return [{"instrument_id": row["instrument_id"], "pnl_usd": row["pnl_usd"]} for row in rows]


def explicit_results(binary, case, path, portfolio):
    raw = path.read_bytes()
    requests = stress.read_scenarios(path, data=raw)
    documents = stress.run_scenarios(binary, case, requests)
    scenarios = []
    for name, shocks in requests.items():
        item = scenario_rows(portfolio, "explicit", name, documents[name], {})
        item["assumptions"] = [
            {"instrument_id": instrument, "price_return": shock.price_return, "rationale": shock.rationale}
            for instrument, shock in shocks.items()
        ]
        scenarios.append(item)
    return {"scenarios_csv_sha256": sha256(raw).hexdigest()}, scenarios


def historical_results(binary, case, paths, portfolio):
    history = historical.read_history(paths["data"])
    episodes, digest = historical.read_episodes(paths["episodes"], history.sessions)
    requests, missing = historical.derive_shocks(episodes, portfolio, history)
    documents = stress.run_scenarios(binary, case, {name: rows for name, rows in requests.items() if rows})
    scenarios = []
    for episode in episodes:
        name = episode.name
        item = scenario_rows(portfolio, "historical", name, documents.get(name), missing[name])
        item["start"], item["end"] = episode.start.isoformat(), episode.end.isoformat()
        item["observations"] = [
            {"instrument_id": instrument, "adjusted_start": history.prices[instrument][episode.start],
             "adjusted_end": history.prices[instrument][episode.end]}
            for instrument in requests[name]
        ]
        scenarios.append(item)
    inputs = {
        "episodes_sha256": digest, "prices_sha256": history.prices_hash,
        "manifest_sha256": history.manifest_hash, "adjustment_method": history.method,
        "sources": history.series,
    }
    return inputs, scenarios


def factor_results(binary, case, paths, portfolio):
    scenario_bytes = paths["scenarios"].read_bytes()
    exposure_bytes = paths["exposures"].read_bytes()
    shocks, references = factor.read_scenarios(paths["scenarios"], scenario_bytes)
    exposures = factor.read_exposures(paths["exposures"], exposure_bytes, portfolio.instruments, references)
    requests, modeled, missing = factor.map_shocks(shocks, exposures, portfolio.instruments)
    documents = stress.run_scenarios(binary, case, requests)
    attribution, subtotals, _ = factor.attribute(portfolio, modeled, documents, shocks)
    scenarios = []
    for name, factors in shocks.items():
        reasons = {instrument: "missing sensitivities for " + ", ".join(unavailable)
                   for instrument, unavailable in missing[name].items()}
        item = scenario_rows(portfolio, "factor", name, documents.get(name), reasons)
        item["factor_shocks"] = [
            {"factor": key, "shock": value.amount, "units": factor_units(key),
             "reference": value.reference, "rationale": value.rationale}
            for key, value in factors.items()
        ]
        item["factor_subtotals_usd"] = subtotals.get(name)
        for row in item["positions"]:
            instrument = row["instrument_id"]
            if instrument in attribution.get(name, {}):
                _, _, contributions = attribution[name][instrument]
                row["factor_contributions"] = [
                    {"factor": key, "price_return": modeled[name][instrument][key], "pnl_usd": pnl}
                    for key, pnl in contributions.items()
                ]
        scenarios.append(item)
    inputs = {
        "scenarios_csv_sha256": sha256(scenario_bytes).hexdigest(),
        "exposures_csv_sha256": sha256(exposure_bytes).hexdigest(),
        "sensitivities": [
            {"instrument_id": instrument, "factor": key,
             "units": "years" if key in factor.DURATION_FACTORS else "beta", **value._asdict()}
            for instrument, factors in exposures.items() for key, value in factors.items()
        ],
    }
    return inputs, scenarios


def factor_units(key):
    return "bp" if key in factor.DURATION_FACTORS else "decimal return"


def hedge_reversals(instruments, scenarios):
    offsets = {instrument: [] for instrument in instruments}
    losses = {instrument: [] for instrument in instruments}
    for scenario in scenarios:
        entry = {key: scenario[key] for key in ("type", "name")}
        for row in scenario["offsets"]:
            offsets[row["instrument_id"]].append(entry)
        for row in scenario["positions"]:
            if row["pnl_usd"] is not None and row["pnl_usd"] < 0:
                losses[row["instrument_id"]].append(entry)
    return [
        {"instrument_id": instrument, "offsets_in": offsets[instrument], "loses_in": losses[instrument]}
        for instrument in instruments if offsets[instrument] and losses[instrument]
    ]


def run_bundle(binary, case, bundle):
    paths, digest = read_bundle(bundle)
    portfolio = historical.read_portfolio(binary, case)
    build_kind, build_value = portfolio.build
    inputs, scenarios = {}, []
    for kind, collect in (("explicit", explicit_results), ("historical", historical_results),
                          ("factor", factor_results)):
        if kind in paths:
            inputs[kind], results = collect(binary, case, paths[kind], portfolio)
            scenarios.extend(results)
    return {
        "schema_version": "1", "bundle_sha256": digest,
        "portfolio": {
            "as_of": portfolio.as_of.isoformat(), "nav_usd": portfolio.nav, "cash_usd": portfolio.cash,
            "portfolio_sha256": portfolio.portfolio_hash, "holdings_sha256": portfolio.holdings_hash,
            "executable": {"kind": build_kind, "value": build_value},
        },
        "inputs": inputs, "scenarios": scenarios,
        "hedge_reversals": hedge_reversals(portfolio.instruments, scenarios),
    }


def decimal_string(value):
    if isinstance(value, Decimal):
        return str(value)
    raise TypeError(f"cannot encode {type(value).__name__}")


def usd(amount):
    return stress._dollars(amount) if amount is not None else "Unavailable"


def pct(value):
    return stress._percent(value) if value is not None else "—"


def scenario_label(item):
    return f"{stress._literal(item['name'])} [{item['type']}]"


def pnl_list(items):
    return ", ".join(f"{stress._literal(row['instrument_id'])} ({usd(row['pnl_usd'])})" for row in items) or "—"


def render_summary(report):
    portfolio = report["portfolio"]
    scenarios = report["scenarios"]
    lines = [
        "# RiskKernel unified macro workbench", "",
        "## Executive summary", "",
        f"Portfolio as of {portfolio['as_of']}, starting NAV {usd(portfolio['nav_usd']).lstrip('+')}, "
        f"unchanged cash {usd(portfolio['cash_usd']).lstrip('+')}.", "",
        "All scenarios use the same saved positions. "
        "Returns come from assumed ETF price shocks, observed adjusted-close history, or modeled factor estimates.", "",
    ]
    incomplete = [item for item in scenarios if item["coverage"]["covered"] < item["coverage"]["total"]]
    if incomplete:
        lines.extend(["**Missing coverage.** Full portfolio P&L and NAV impact are unavailable for:", ""])
        for item in incomplete:
            unavailable = ", ".join(stress._literal(row["instrument_id"]) for row in item["positions"]
                                    if row["status"] == "unavailable")
            lines.append(f"- {scenario_label(item)} · {coverage_label(item)}. Missing positions: {unavailable}.")
        lines.append("")

    losses = sorted(
        (item for item in scenarios if item["portfolio_pnl_usd"] is not None and item["portfolio_pnl_usd"] < 0),
        key=lambda item: item["portfolio_pnl_usd"],
    )[:3]
    if losses:
        lines.extend([
            "### Largest full-portfolio losses", "",
            "| Scenario | Return basis | Portfolio P&L | P&L / NAV | Largest position loss |",
            "| --- | --- | ---: | ---: | --- |",
        ])
        for item in losses:
            lines.append(stress._table_row([
                stress._literal(item["name"]), item["type_label"], usd(item["portfolio_pnl_usd"]),
                pct(item["portfolio_pnl_nav_fraction"]), pnl_list(item["loss_drivers"]),
            ]))
    elif any(item["portfolio_pnl_usd"] is not None for item in scenarios):
        lines.append("No fully covered scenario has a portfolio loss.")
    else:
        lines.append("Full-portfolio losses cannot be ranked because every scenario has missing coverage.")
    return lines


def coverage_label(item):
    covered, total = (item["coverage"][key] for key in ("covered", "total"))
    count = f"{covered}/{total} positions covered"
    subtotal = item["covered_subtotal_usd"]
    if covered == total:
        return count
    if subtotal is None:
        return f"{count}, no covered subtotal"
    return f"{count}, covered subtotal {usd(subtotal)}"


def render_comparison(lines, report):
    lines.extend([
        "",
        "## Scenario comparison", "",
        "| Scenario | Return basis | Portfolio P&L | P&L / NAV | Coverage |",
        "| --- | --- | ---: | ---: | --- |",
    ])
    for item in report["scenarios"]:
        nav_impact = ("Unavailable" if item["portfolio_pnl_nav_fraction"] is None
                      else pct(item["portfolio_pnl_nav_fraction"]))
        lines.append(stress._table_row([
            stress._literal(item["name"]), item["type_label"],
            usd(item["portfolio_pnl_usd"]), nav_impact, coverage_label(item),
        ]))


def render_hedge_behavior(lines, report):
    lines.extend([
        "", "## Hedge behavior", "",
        "An offset is a positive position contribution alongside a covered position loss. "
        "The same holding can add to losses in another scenario.", "",
    ])
    if not report["hedge_reversals"]:
        lines.append("No holding both offset a loss and lost value across the displayed scenarios.")
        return
    lines.extend([
        "| Position | Offsets losses in | Adds to losses in |",
        "| --- | --- | --- |",
    ])
    for item in report["hedge_reversals"]:
        gains = ", ".join(map(scenario_label, item["offsets_in"]))
        losses = ", ".join(map(scenario_label, item["loses_in"]))
        lines.append(stress._table_row([stress._literal(item["instrument_id"]), gains, losses]))


def render_positions(lines, item):
    lines.extend(["", f"### {scenario_label(item)}", ""])
    if item["type"] == "historical":
        lines.extend([f"Observed window {item['start']} to {item['end']}.", ""])
    if item["loss_drivers"]:
        lines.append(f"- Largest covered position loss: {pnl_list(item['loss_drivers'])}")
    if item["offsets"]:
        lines.append(f"- Covered loss offsets: {pnl_list(item['offsets'])}")
    if item["loss_drivers"] or item["offsets"]:
        lines.append("")
    lines.extend([
        "| Position | Applied return | P&L | Coverage |",
        "| --- | ---: | ---: | --- |",
    ])
    for row in item["positions"]:
        status = "Unavailable: " + stress._literal(row["reason"]) if row["reason"] else row["status"].capitalize()
        lines.append(stress._table_row([
            stress._literal(row["instrument_id"]), pct(row["price_return"]), usd(row["pnl_usd"]), status,
        ]))
    if assumptions := item.get("assumptions"):
        lines.append("")
        for member in assumptions:
            lines.append(f"- {stress._literal(member['instrument_id'])} input {member['price_return']}: "
                         f"{stress._literal(member['rationale'])}")
    if observations := item.get("observations"):
        lines.append("")
        for member in observations:
            lines.append(f"- {stress._literal(member['instrument_id'])} adjusted closes: "
                         f"{member['adjusted_start']} to {member['adjusted_end']}.")
    if shocks := item.get("factor_shocks"):
        lines.append("")
        for shock in shocks:
            lines.append(f"- {shock['factor']} ({stress._literal(shock['reference'])}): "
                         f"{shock['shock']} {shock['units']}. {stress._literal(shock['rationale'])}")
        contributions = [(r["instrument_id"], c) for r in item["positions"] for c in r.get("factor_contributions", [])]
        if contributions:
            lines.extend(["", "| Position | Factor | Return contribution | P&L contribution |",
                          "| --- | --- | ---: | ---: |"])
            for instrument, contribution in contributions:
                lines.append(stress._table_row([
                    stress._literal(instrument), contribution["factor"],
                    pct(contribution["price_return"]), usd(contribution["pnl_usd"]),
                ]))


def render_provenance(lines, report):
    p = report["portfolio"]
    lines.extend([
        "", "## Data and reproducibility", "",
        f"- Bundle JSON SHA-256: {report['bundle_sha256']}",
        f"- Portfolio SHA-256: {p['portfolio_sha256']}",
        f"- Holdings SHA-256: {p['holdings_sha256']}",
        f"- RiskKernel executable {p['executable']['kind']}: {stress._literal(p['executable']['value'])}",
    ])
    if data := report["inputs"].get("explicit"):
        lines.append(f"- Explicit scenarios CSV SHA-256: {data['scenarios_csv_sha256']}")
    if data := report["inputs"].get("historical"):
        lines.extend([
            f"- Episodes JSON SHA-256: {data['episodes_sha256']}",
            f"- Historical prices CSV SHA-256: {data['prices_sha256']}",
            f"- Historical manifest SHA-256: {data['manifest_sha256']}",
            f"- Historical adjustment method: {stress._literal(data['adjustment_method'])}",
            "", "| Price series | Source and evidence | Retrieved on |", "| --- | --- | --- |",
        ])
        for instrument, source in data["sources"].items():
            details = [source["source_url"], source["raw_file"], source["raw_sha256"]]
            if "distribution_source_url" in source:
                details.append(source["distribution_source_url"])
            if "inception_date" in source:
                details.extend([f"inception {source['inception_date']}", source["inception_source_url"]])
            lines.append(stress._table_row([
                stress._literal(instrument), " · ".join(map(stress._literal, details)), source["retrieved_on"],
            ]))
    if data := report["inputs"].get("factor"):
        lines.extend([
            "", f"- Factor scenarios CSV SHA-256: {data['scenarios_csv_sha256']}",
            f"- Factor exposures CSV SHA-256: {data['exposures_csv_sha256']}",
            "", "| Position | Factor | Reference | Sensitivity | Provenance |",
            "| --- | --- | --- | ---: | --- |",
        ])
        for row in data["sensitivities"]:
            lines.append(stress._table_row([
                stress._literal(row["instrument_id"]), row["factor"], stress._literal(row["reference"]),
                f"{row['sensitivity']} {row['units']}", stress._literal(row["provenance"]),
            ]))


def render_markdown(report):
    lines = render_summary(report)
    render_comparison(lines, report)
    render_hedge_behavior(lines, report)
    lines.extend([
        "", "## Detailed analysis", "",
        "Dollar amounts and percentages are rounded for display to two decimal places, ties to even. "
        "Historical and modeled returns are applied to the current positions. Scenario horizons can differ.",
    ])
    for scenario in report["scenarios"]:
        render_positions(lines, scenario)
    render_provenance(lines, report)
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--riskkernel", type=Path, required=True, help="path to the stress-enabled binary")
    parser.add_argument("--case", type=Path, required=True, help="saved USD portfolio and holdings directory")
    parser.add_argument("--bundle", type=Path, required=True, help="scenario bundle JSON")
    parser.add_argument("--format", choices=("markdown", "json"), default="markdown")
    args = parser.parse_args()
    try:
        with localcontext() as context:
            context.prec = stress.REPORT_PRECISION
            report = run_bundle(args.riskkernel, args.case, args.bundle)
            output = (render_markdown(report) if args.format == "markdown"
                      else json.dumps(report, default=decimal_string, indent=2, ensure_ascii=False) + "\n")
    except (OSError, ValueError, KeyError, TypeError, DecimalException) as error:
        print(f"unified macro workbench: {error}", file=sys.stderr)
        return 2
    sys.stdout.write(output)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
