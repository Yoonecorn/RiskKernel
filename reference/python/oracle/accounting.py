from collections.abc import Iterable, Mapping
from dataclasses import dataclass
import math


def instrument_order(instruments: Iterable[str]) -> tuple[str, ...]:
    return tuple(sorted(instruments, key=lambda instrument: instrument.encode("utf-8")))


def _finite(value: float, label: str) -> float:
    result = float(value)
    if not math.isfinite(result):
        raise ValueError(f"{label} must be finite")
    return result


def _positive(value: float, label: str) -> float:
    result = _finite(value, label)
    if result <= 0:
        raise ValueError(f"{label} must be positive")
    return result


def _nonzero(value: float, label: str) -> float:
    result = _finite(value, label)
    if result == 0:
        raise ValueError(f"{label} must be nonzero")
    return result


def neumaier_sum(values: Iterable[float]) -> float:
    """Sum in the given order with Neumaier compensation."""
    total = 0.0
    correction = 0.0
    for value in values:
        updated = total + value
        if abs(total) >= abs(value):
            correction += (total - updated) + value
        else:
            correction += (value - updated) + total
        total = updated
    return total + correction


@dataclass(frozen=True)
class Exposure:
    instruments: tuple[str, ...]
    dollars: tuple[float, ...]
    cash: float
    long: float
    short: float
    gross: float
    net: float
    nav: float
    fractions: tuple[float, ...] | None
    long_fraction: float | None
    short_fraction: float | None
    gross_fraction: float | None
    net_fraction: float | None


def exposure(
    marks: Mapping[str, float], quantities: Mapping[str, float], cash: float
) -> Exposure:
    """Compute marked exposures using market membership and UTF-8 order."""
    if quantities.keys() - marks.keys():
        raise ValueError("quantities contain instruments absent from the market")

    instruments = instrument_order(marks)
    dollars = tuple(
        _finite(quantities.get(instrument, 0.0), "quantity")
        * _positive(marks[instrument], "mark")
        for instrument in instruments
    )
    long = math.fsum(max(value, 0.0) for value in dollars)
    short = math.fsum(max(-value, 0.0) for value in dollars)
    gross = long + short
    net = long - short
    cash = _finite(cash, "cash")
    nav = cash + net

    return Exposure(
        instruments=instruments,
        dollars=dollars,
        cash=cash,
        long=long,
        short=short,
        gross=gross,
        net=net,
        nav=nav,
        fractions=tuple(value / nav for value in dollars) if nav > 0 else None,
        long_fraction=long / nav if nav > 0 else None,
        short_fraction=short / nav if nav > 0 else None,
        gross_fraction=gross / nav if nav > 0 else None,
        net_fraction=net / nav if nav > 0 else None,
    )


class Account:
    """Replay marked holdings and retain cash movements in event order."""

    def __init__(
        self, marks: Mapping[str, float], quantities: Mapping[str, float], cash: float
    ) -> None:
        exposure(marks, quantities, cash)
        self._marks = {instrument: float(mark) for instrument, mark in marks.items()}
        self._quantities = {
            instrument: float(quantities.get(instrument, 0.0)) for instrument in marks
        }
        self._cash_ledger = [float(cash)]

    @classmethod
    def from_import(
        cls,
        supplied_nav: float,
        marks: Mapping[str, float],
        quantities: Mapping[str, float],
        cash: float | None = None,
    ) -> "Account":
        supplied_nav = _finite(supplied_nav, "NAV")
        if supplied_nav <= 0:
            raise ValueError("import NAV must be positive")
        valuation = exposure(marks, quantities, 0.0 if cash is None else cash)
        if cash is None:
            return cls(marks, quantities, supplied_nav - valuation.net)

        tolerance = max(0.005, 1e-10 * (abs(valuation.cash) + valuation.gross))
        if abs(supplied_nav - valuation.nav) > tolerance:
            raise ValueError("supplied NAV differs from cash plus net exposure")
        return cls(marks, quantities, valuation.cash)

    def trade(self, instrument: str, delta: float, execution_price: float, fee: float) -> None:
        quantity = self._quantities[instrument]
        delta = _nonzero(delta, "quantity delta")
        execution_price = _positive(execution_price, "execution price")
        fee = _finite(fee, "fee")
        if fee < 0:
            raise ValueError("fee must be nonnegative")
        updated_quantity = _finite(quantity + delta, "updated quantity")
        cash_movement = _finite(-delta * execution_price - fee, "trade cash movement")
        self._quantities[instrument] = updated_quantity
        self._cash_ledger.append(cash_movement)

    def mark(self, instrument: str, price: float) -> None:
        if instrument not in self._marks:
            raise KeyError(instrument)
        self._marks[instrument] = _positive(price, "mark")

    def cash_flow(self, amount: float) -> None:
        self._cash_ledger.append(_nonzero(amount, "cash flow"))

    @property
    def exposures(self) -> Exposure:
        return exposure(self._marks, self._quantities, neumaier_sum(self._cash_ledger))
