"""Independent exact and high-precision calculations for reference fixtures."""

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from decimal import Decimal, Inexact, localcontext
from fractions import Fraction
from typing import Literal

import mpmath as mp


LedgerEvent = (
    tuple[Literal["trade"], str, str, str, str]
    | tuple[Literal["mark"], str, str]
    | tuple[Literal["cash_flow"], str]
)


@dataclass(frozen=True)
class DecimalExposure:
    instruments: tuple[str, ...]
    dollars: tuple[Decimal, ...]
    cash: Decimal
    long: Decimal
    short: Decimal
    gross: Decimal
    net: Decimal
    nav: Decimal


def decimal_accounting(
    supplied_nav: str,
    marks: Mapping[str, str],
    quantities: Mapping[str, str],
    events: Sequence[LedgerEvent] = (),
    cash: str | None = None,
) -> tuple[DecimalExposure, ...]:
    """Return the exact imported valuation and the valuation after each event."""
    if quantities.keys() - marks.keys():
        raise ValueError("quantities contain instruments absent from the market")
    instruments = tuple(sorted(marks, key=str.encode))
    marks_by_instrument = {instrument: Decimal(marks[instrument]) for instrument in instruments}
    positions = {instrument: Decimal(quantities.get(instrument, "0")) for instrument in instruments}
    import_nav = Decimal(supplied_nav)
    import_cash = None if cash is None else Decimal(cash)
    inputs = [import_nav, *marks_by_instrument.values(), *positions.values()]
    if import_cash is not None:
        inputs.append(import_cash)
    for event in events:
        inputs.extend(map(Decimal, event[1:] if event[0] == "cash_flow" else event[2:]))
    if not all(value.is_finite() for value in inputs):
        raise ValueError("decimal inputs must be finite")
    if any(mark <= 0 for mark in marks_by_instrument.values()):
        raise ValueError("mark must be positive")

    # Products double the span of input digits. Quantity and cash sums can grow with event count.
    lowest_place = min(0, *(value.as_tuple().exponent for value in inputs))
    highest_place = max(0, *(value.adjusted() for value in inputs))
    precision = 2 * (highest_place - lowest_place + 1) + 2 * len(str(len(inputs))) + 14

    def snapshot(balance: Decimal) -> DecimalExposure:
        dollars = tuple(positions[instrument] * marks_by_instrument[instrument] for instrument in instruments)
        long = sum((value for value in dollars if value > 0), Decimal(0))
        short = -sum((value for value in dollars if value < 0), Decimal(0))
        return DecimalExposure(instruments, dollars, balance, long, short, long + short, long - short, balance + long - short)

    with localcontext(prec=max(28, precision)) as context:
        context.traps[Inexact] = True
        if import_nav <= 0:
            raise ValueError("import NAV must be positive")
        baseline = snapshot(Decimal(0) if import_cash is None else import_cash)
        if import_cash is None:
            balance = import_nav - baseline.net
        else:
            tolerance = max(Decimal("0.005"), Decimal("1e-10") * (abs(import_cash) + baseline.gross))
            if abs(import_nav - baseline.nav) > tolerance:
                raise ValueError("supplied NAV differs from cash plus net exposure")
            balance = import_cash

        valuations = [snapshot(balance)]
        for event in events:
            match event:
                case ("trade", instrument, delta, execution_price, fee):
                    quantity_delta, execution, trade_fee = map(Decimal, (delta, execution_price, fee))
                    if quantity_delta == 0:
                        raise ValueError("quantity delta must be nonzero")
                    if execution <= 0:
                        raise ValueError("execution price must be positive")
                    if trade_fee < 0:
                        raise ValueError("fee must be nonnegative")
                    positions[instrument] += quantity_delta
                    balance -= quantity_delta * execution + trade_fee
                case ("mark", instrument, price):
                    if instrument not in marks_by_instrument:
                        raise KeyError(instrument)
                    mark = Decimal(price)
                    if mark <= 0:
                        raise ValueError("mark must be positive")
                    marks_by_instrument[instrument] = mark
                case ("cash_flow", amount):
                    movement = Decimal(amount)
                    if movement == 0:
                        raise ValueError("cash flow must be nonzero")
                    balance += movement
                case _:
                    raise ValueError(f"unknown ledger event {event!r}")
            valuations.append(snapshot(balance))
    return tuple(valuations)


def fraction_moments(
    returns: Sequence[Sequence[str | int | Fraction]],
) -> tuple[tuple[Fraction, ...], tuple[tuple[Fraction, ...], ...]]:
    """Compute mean and sample covariance from exact raw-product sums."""
    size = len(returns)
    if size < 2:
        raise ValueError("at least two rows are required")
    columns = tuple(tuple(Fraction(value) for value in column) for column in zip(*returns, strict=True))
    totals = tuple(sum(column, Fraction(0)) for column in columns)
    means = tuple(total / size for total in totals)
    covariance = tuple(
        tuple(
            (sum((a * b for a, b in zip(left, right)), Fraction(0)) - totals[i] * totals[j] / size)
            / (size - 1)
            for j, right in enumerate(columns)
        )
        for i, left in enumerate(columns)
    )
    return means, covariance


def fraction_empirical_tail(
    losses: Sequence[str | int | float | Fraction], confidence: str | float | Fraction
) -> tuple[Fraction, Fraction]:
    """Integrate the exact step quantile over its upper probability interval."""
    ordered = sorted(map(Fraction, losses))
    alpha = Fraction(confidence)
    if not ordered or not 0 < alpha < 1:
        raise ValueError("losses and confidence must define a nonempty tail")
    size = len(ordered)
    risk = next(loss for rank, loss in enumerate(ordered, 1) if Fraction(rank, size) >= alpha)
    integral = sum(
        (
            loss * max(Fraction(0), Fraction(rank, size) - max(alpha, Fraction(rank - 1, size)))
            for rank, loss in enumerate(ordered, 1)
        ),
        Fraction(0),
    )
    return risk, integral / (1 - alpha)


def _mp(value: str | int | float | Fraction) -> mp.mpf:
    ratio = Fraction(value)
    return mp.mpf(ratio.numerator) / ratio.denominator


def mpmath_gaussian_tail(mean, volatility, confidence, digits: int = 80) -> tuple[mp.mpf, mp.mpf]:
    with mp.workdps(digits):
        location, scale, alpha = _mp(mean), _mp(volatility), _mp(confidence)
        if not 0 < alpha < 1 or scale < 0:
            raise ValueError("invalid confidence or volatility")
        quantile = mp.sqrt(2) * mp.erfinv(2 * alpha - 1)
        first_moment = mp.exp(-(quantile**2) / 2) / mp.sqrt(2 * mp.pi)
        return location + scale * quantile, location + scale * first_moment / (1 - alpha)


def mpmath_student_t_tail(
    mean, volatility, confidence, degrees_of_freedom=5, digits: int = 80
) -> tuple[mp.mpf, mp.mpf]:
    """Invert the Student-t tail via the incomplete beta function and bisection."""
    exact_alpha = Fraction(confidence)
    with mp.workdps(digits):
        location, vol, nu = _mp(mean), _mp(volatility), _mp(degrees_of_freedom)
        if not 0 < exact_alpha < 1 or vol < 0 or nu <= 2:
            raise ValueError("invalid confidence, volatility, or degrees of freedom")

        def survival(value):
            return mp.betainc(nu / 2, mp.mpf("0.5"), 0, nu / (nu + value**2), regularized=True) / 2

        quantile = mp.mpf(0)
        if exact_alpha != Fraction(1, 2):
            probability = _mp(min(exact_alpha, 1 - exact_alpha))
            lower, upper = mp.mpf(0), mp.mpf(1)
            while survival(upper) > probability:
                upper *= 2
            for _ in range(4 * digits):
                midpoint = (lower + upper) / 2
                if survival(midpoint) > probability:
                    lower = midpoint
                else:
                    upper = midpoint
            quantile = (lower + upper) / 2
            if exact_alpha < Fraction(1, 2):
                quantile = -quantile

        scale = vol * mp.sqrt(1 - 2 / nu)
        density_constant = 1 / (mp.sqrt(nu) * mp.beta(nu / 2, mp.mpf("0.5")))
        first_moment = density_constant * nu / (nu - 1) * (1 + quantile**2 / nu) ** ((1 - nu) / 2)
        return location + scale * quantile, location + scale * first_moment / _mp(1 - exact_alpha)
