"""Replay qualified historical ETF adjusted-close moves on a current USD portfolio."""

import argparse
import csv
from datetime import date
from decimal import Decimal, DecimalException, localcontext
from hashlib import sha256
from io import StringIO
import json
import math
from pathlib import Path
import re
import subprocess
import sys
from typing import NamedTuple
from urllib.parse import urlsplit

from stress_workbench import (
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


class Episode(NamedTuple):
    name: str
    start: date
    end: date


class History(NamedTuple):
    method: str
    prices_hash: str
    manifest_hash: str
    series: dict[str, dict]
    prices: dict[str, dict[date, Decimal]]
    sessions: set[date]


class Portfolio(NamedTuple):
    as_of: date
    nav: Decimal
    cash: Decimal
    portfolio_hash: str
    holdings_hash: str
    instruments: tuple[str, ...]
    build: tuple[str, str]


def _unique_object(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError(f"duplicate JSON field {key!r}")
        obj[key] = value
    return obj


def _json(path: Path):
    raw = path.read_bytes()
    try:
        return json.loads(raw, object_pairs_hook=_unique_object), sha256(raw).hexdigest()
    except ValueError as error:
        raise ValueError(f"{path}: {error}") from error


def _fields(obj, required, optional=()):
    if not isinstance(obj, dict) or not set(required) <= obj.keys() <= set(required) | set(optional):
        raise ValueError(f"expected fields {', '.join(required)}")


def _nonblank(value, label):
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{label} must be nonblank text")
    return value


def _date(value, label):
    try:
        result = date.fromisoformat(value)
    except (TypeError, ValueError) as error:
        raise ValueError(f"{label} must be an ISO date YYYY-MM-DD") from error
    if result.isoformat() != value:
        raise ValueError(f"{label} must be an ISO date YYYY-MM-DD")
    return result


def _digest(value, label):
    if not isinstance(value, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", value):
        raise ValueError(f"{label} must be a SHA-256 fingerprint")
    return value.lower()


def _url(value, label):
    text = _nonblank(value, label)
    parts = urlsplit(text)
    if (parts.scheme not in ("http", "https") or not parts.hostname
            or parts.username is not None or re.search(r'[\s<>|`]', text)):
        raise ValueError(f"{label} must be an HTTP(S) source URL")
    return text


def read_history(data: Path) -> History:
    manifest_path = data / "manifest.json"
    manifest, manifest_hash = _json(manifest_path)
    series = {}
    try:
        _fields(manifest, ("schema_version", "currency", "adjustment_method", "prices_sha256", "series"))
        if manifest["schema_version"] != "1" or manifest["currency"] != "USD":
            raise ValueError("expected schema version 1 and USD")
        method = _nonblank(manifest["adjustment_method"], "adjustment_method")
        prices_hash = _digest(manifest["prices_sha256"], "prices_sha256")
        if not isinstance(manifest["series"], list) or not manifest["series"]:
            raise ValueError("series must be a nonempty list")
        for entry in manifest["series"]:
            _fields(
                entry,
                ("instrument_id", "source_url", "retrieved_on", "raw_sha256", "raw_file"),
                ("inception_date", "inception_source_url", "distribution_source_url"),
            )
            instrument = _nonblank(entry["instrument_id"], "instrument_id")
            if instrument in series:
                raise ValueError(f"duplicate series for {instrument!r}")
            _url(entry["source_url"], "source_url")
            _date(entry["retrieved_on"], "retrieved_on")
            _digest(entry["raw_sha256"], "raw_sha256")
            raw_file = _nonblank(entry["raw_file"], "raw_file")
            if raw_file in (".", "..") or "/" in raw_file or "\\" in raw_file:
                raise ValueError("raw_file must be a file name")
            if ("inception_date" in entry) != ("inception_source_url" in entry):
                raise ValueError("inception_date and inception_source_url must be paired")
            if "inception_date" in entry:
                _date(entry["inception_date"], "inception_date")
                _url(entry["inception_source_url"], "inception_source_url")
            if "distribution_source_url" in entry:
                _url(entry["distribution_source_url"], "distribution_source_url")
            series[instrument] = entry
    except ValueError as error:
        raise ValueError(f"{manifest_path}: {error}") from error

    path = data / "prices.csv"
    raw = path.read_bytes()
    if sha256(raw).hexdigest() != prices_hash:
        raise ValueError(f"{path}: SHA-256 does not match manifest")
    prices = {instrument: {} for instrument in series}
    sessions = set()
    reader = csv.reader(StringIO(raw.decode("utf-8"), newline=""), strict=True)
    try:
        if next(reader, None) != ["instrument_id", "date", "adjusted_close"]:
            raise ValueError("expected columns instrument_id,date,adjusted_close")
        for row in reader:
            if len(row) != 3 or row[0] not in series:
                raise ValueError("expected three fields and a qualified instrument_id")
            instrument, day, token = row
            session = _date(day, "price date")
            if session.weekday() > 4:
                raise ValueError(f"{day} is not a trading session")
            if session in prices[instrument]:
                raise ValueError(f"duplicate adjusted close for {instrument!r} on {day}")
            inception = series[instrument].get("inception_date")
            if inception is not None and day < inception:
                raise ValueError(f"price for {instrument!r} precedes its documented inception")
            if not DECIMAL_TOKEN.fullmatch(token):
                raise ValueError("adjusted_close must be a finite positive number")
            price = Decimal(token)
            numeric = float(price)
            if not math.isfinite(numeric) or numeric <= 0:
                raise ValueError("adjusted_close must be a finite positive number")
            prices[instrument][session] = price
            sessions.add(session)
    except (csv.Error, DecimalException, ValueError) as error:
        raise ValueError(f"{path}:{reader.line_num}: {error}") from error
    if not sessions:
        raise ValueError(f"{path}: no adjusted closes")
    return History(method, prices_hash, manifest_hash, series, prices, sessions)


def read_episodes(path: Path, sessions: set[date]) -> tuple[list[Episode], str]:
    config, digest = _json(path)
    episodes = []
    names = set()
    try:
        _fields(config, ("schema_version", "episodes"))
        if config["schema_version"] != "1":
            raise ValueError("expected schema version 1")
        if not isinstance(config["episodes"], list) or not config["episodes"]:
            raise ValueError("episodes must be a nonempty list")
        for row in config["episodes"]:
            _fields(row, ("name", "start", "end"))
            name = _nonblank(row["name"], "episode name")
            if name in names:
                raise ValueError(f"duplicate episode name {name!r}")
            start = _date(row["start"], f"{name!r} start")
            end = _date(row["end"], f"{name!r} end")
            if start >= end:
                raise ValueError(f"episode {name!r} start must precede end")
            for endpoint in (start, end):
                if endpoint not in sessions:
                    raise ValueError(f"episode {name!r}: {endpoint} is not a recorded trading session")
            names.add(name)
            episodes.append(Episode(name, start, end))
    except ValueError as error:
        raise ValueError(f"{path}: {error}") from error
    return episodes, digest


def read_portfolio(riskkernel: Path, case: Path) -> Portfolio:
    command = [str(riskkernel.resolve()), "exposure", "--case", str(case.resolve()),
               "--no-diagnostics", "--hash-inputs"]
    run = subprocess.run(command, capture_output=True, text=True, encoding="utf-8")
    if run.returncode:
        lines = run.stderr.strip().splitlines()
        detail = lines[0] if lines else "no error detail"
        raise ValueError(f"exposure exited {run.returncode}: {detail}")
    try:
        body = json.loads(run.stdout, parse_float=Decimal, parse_int=Decimal)
        metadata, result = body["metadata"], body["results"]
        if body["schema_version"] != "1" or body["command"] != "exposure" or metadata["currency"] != "USD":
            raise ValueError("expected a USD exposure response")
        nav = _number(metadata["nav"])
        if nav <= 0:
            raise ValueError("expected positive NAV")
        portfolio_file, holdings_file = metadata["inputs"]
        instruments = tuple(_nonblank(row["instrument_id"], "instrument_id") for row in result["positions"])
        if len(set(instruments)) != len(instruments):
            raise ValueError("repeated instrument in exposure response")
        return Portfolio(
            _date(metadata["portfolio_as_of"], "portfolio as-of date"), nav, _number(result["cash"]),
            _digest(portfolio_file["sha256"], "portfolio SHA-256"),
            _digest(holdings_file["sha256"], "holdings SHA-256"),
            instruments, _build_identity(body),
        )
    except (KeyError, TypeError, ValueError) as error:
        raise ValueError(f"exposure response: {error}") from error


def derive_shocks(episodes, portfolio, history):
    available, unavailable = {}, {}
    with localcontext() as context:
        context.prec = REPORT_PRECISION
        for episode in episodes:
            covered, missing = {}, {}
            available[episode.name], unavailable[episode.name] = covered, missing
            for instrument in portfolio.instruments:
                if instrument not in history.series:
                    missing[instrument] = "no qualified price series"
                    continue
                inception = history.series[instrument].get("inception_date")
                if inception is not None and episode.start.isoformat() < inception:
                    missing[instrument] = f"window starts before documented inception {inception}"
                    continue
                closes = history.prices[instrument]
                absent = [str(day) for day in (episode.start, episode.end) if day not in closes]
                if absent:
                    missing[instrument] = "missing adjusted close on " + " and ".join(absent)
                    continue
                opening, closing = closes[episode.start], closes[episode.end]
                change = closing / opening - 1
                if not math.isfinite(float(change)):
                    raise ValueError(f"episode {episode.name!r}, {instrument!r}: return exceeds binary64 range")
                covered[instrument] = Shock(change, f"Adjusted closes {opening} to {closing}")
    return available, unavailable


def render_replay(episodes, portfolio, history, episodes_hash, documents, missing):
    names = [episode.name for episode in episodes]
    positions, totals = {}, {}
    for name, document in documents.items():
        as_of, nav, cash, portfolio_hash, holdings_hash, instruments = _snapshot(document)
        snapshot = (as_of, nav, cash, portfolio_hash, holdings_hash, instruments, _build_identity(document))
        expected = (portfolio.as_of.isoformat(), *portfolio[1:])
        if snapshot != expected:
            raise ValueError(f"episode {name!r}: portfolio or executable differs from exposure")
        results = document["results"]
        positions[name] = {row["instrument_id"]: row for row in results["positions"]}
        totals[name] = _number(results["portfolio_pnl_usd"])

    with localcontext() as context:
        context.prec = REPORT_PRECISION
        lines = [
            "# RiskKernel historical macro stress replay", "",
            f"Portfolio as-of date {portfolio.as_of}, starting NAV {_dollars(portfolio.nav).lstrip('+')}, "
            f"unchanged cash {_dollars(portfolio.cash).lstrip('+')}.", "",
            "Parentheses show the return from the supplied adjusted closes applied to the current position. "
            "The example uses reconstructed adjusted closes. Published total-return indices follow "
            "their own reinvestment rules. Portfolio cash stays at its current balance.", "",
            "## Episode windows", "",
            "| Start close | End close | Episode |", "| --- | --- | --- |",
            *(_table_row([str(episode.start), str(episode.end), _literal(episode.name)]) for episode in episodes),
            "", "## Position and portfolio P&L", "",
            _table_row(["Position", *map(_literal, names)]),
            _table_row(["---"] + ["---:"] * len(names)),
        ]
        for instrument in portfolio.instruments:
            cells = [_literal(instrument)]
            for name in names:
                if instrument in missing[name]:
                    cells.append(f"Unavailable ({_literal(missing[name][instrument])})")
                else:
                    row = positions[name][instrument]
                    cells.append(f"{_dollars(_number(row['pnl_usd']))} ({_percent(_number(row['price_return']))})")
            lines.append(_table_row(cells))

        full_count = len(portfolio.instruments)
        lines.extend([
            _table_row(["**Covered holdings**", *(f"{full_count - len(missing[name])}/{full_count}" for name in names)]),
            _table_row(["**Covered subtotal**", *(_dollars(totals[name]) if name in totals else "Unavailable" for name in names)]),
            _table_row(["**Portfolio P&L**", *(
                _dollars(totals[name]) if name in totals and not missing[name] else "Unavailable" for name in names
            )]),
            _table_row(["**Portfolio P&L / NAV**", *(
                _percent(totals[name] / portfolio.nav) if name in totals and not missing[name] else "Unavailable"
                for name in names
            )]),
            "",
            "A covered subtotal uses positions with both recorded endpoints. "
            "Full-portfolio estimates require complete coverage. Values are rounded for display only.",
            "", "## Data and reproducibility", "",
            f"- Adjustment method: {_literal(history.method)}",
            f"- Prices CSV SHA-256: {history.prices_hash}",
            f"- Data manifest SHA-256: {history.manifest_hash}",
            f"- Episodes JSON SHA-256: {episodes_hash}",
            f"- Portfolio SHA-256: {portfolio.portfolio_hash}",
            f"- Holdings SHA-256: {portfolio.holdings_hash}",
            f"- RiskKernel executable {portfolio.build[0]}: {_literal(portfolio.build[1])}", "",
            "| Instrument | Source | Retrieved | Raw evidence file | Raw SHA-256 |",
            "| --- | --- | --- | --- | --- |",
        ])
        for instrument in sorted(history.series):
            source = history.series[instrument]
            lines.append(_table_row([
                _literal(instrument), f"<{source['source_url']}>", source["retrieved_on"],
                _literal(source["raw_file"]), source["raw_sha256"],
            ]))
        for instrument in sorted(history.series):
            source = history.series[instrument]
            if "distribution_source_url" in source:
                lines.extend([
                    "",
                    f"- {_literal(instrument)} distribution source "
                    f"<{source['distribution_source_url']}>",
                ])
            if "inception_date" in source:
                lines.extend([
                    "",
                    f"- {_literal(instrument)} inception {source['inception_date']} "
                    f"<{source['inception_source_url']}>",
                ])
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--riskkernel", type=Path, required=True, help="path to the stress-enabled binary")
    parser.add_argument("--case", type=Path, required=True, help="current USD portfolio and holdings directory")
    parser.add_argument("--episodes", type=Path, required=True, help="named episode windows JSON")
    parser.add_argument("--data", type=Path, required=True, help="local prices.csv and manifest.json directory")
    args = parser.parse_args()
    try:
        history = read_history(args.data)
        episodes, episodes_hash = read_episodes(args.episodes, history.sessions)
        portfolio = read_portfolio(args.riskkernel, args.case)
        shocks, missing = derive_shocks(episodes, portfolio, history)
        documents = run_scenarios(args.riskkernel, args.case, {name: rows for name, rows in shocks.items() if rows})
        report = render_replay(episodes, portfolio, history, episodes_hash, documents, missing)
    except (OSError, KeyError, TypeError, DecimalException, ValueError) as error:
        print(f"historical stress replay: {error}", file=sys.stderr)
        return 2
    sys.stdout.write(report)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
