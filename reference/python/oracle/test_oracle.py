from decimal import Decimal
from fractions import Fraction
import math

import mpmath as mp
import numpy as np
import pytest

from . import Account, exposure, fit_model, gaussian_tail, historical_tail, portfolio_risk, student_t_tail
from .exact import (
    decimal_accounting,
    fraction_empirical_tail,
    fraction_moments,
    mpmath_gaussian_tail,
    mpmath_student_t_tail,
)


def test_accounting_replay_away_from_mark_and_through_zero_nav():
    marks = {"é": "25.0", "B": "15", "A": "100.50"}
    quantities = {"A": "1.25", "é": "-2"}
    events = (
        ("trade", "A", "-0.25", "102.25", "0.05"),
        ("trade", "é", "-1", "24.8", "0.1"),
        ("mark", "A", "101.25"),
        ("cash_flow", "-215.8875"),
        ("cash_flow", "-1.125"),
        ("cash_flow", "2"),
    )
    exact = decimal_accounting("215", marks, quantities, events)
    assert [snapshot.nav for snapshot in exact] == list(map(Decimal, (
        "215", "215.3875", "215.0875", "215.8375", "-0.05", "-1.175", "0.825",
    )))
    assert exact[0].cash == Decimal("139.375")
    assert exact[0].dollars == (Decimal("125.625"), Decimal(0), Decimal(-50))
    assert exact[0].gross == Decimal("175.625")
    assert exact[1].dollars == (Decimal("100.50"), Decimal(0), Decimal(-50))

    account = Account.from_import(215, marks, quantities)
    observed = [account.exposures]
    for operation, *arguments in events:
        getattr(account, operation)(*arguments)
        observed.append(account.exposures)

    for actual, expected in zip(observed, exact, strict=True):
        assert actual.instruments == expected.instruments == ("A", "B", "é")
        assert actual.dollars == pytest.approx(tuple(map(float, expected.dollars)))
        for field in ("cash", "long", "short", "gross", "net", "nav"):
            assert getattr(actual, field) == pytest.approx(float(getattr(expected, field)), abs=2e-13)
        if expected.nav > 0:
            assert actual.fractions == pytest.approx(tuple(float(value / expected.nav) for value in expected.dollars))
            assert actual.gross_fraction == pytest.approx(float(expected.gross / expected.nav))
        else:
            assert actual.fractions is None
            assert actual.long_fraction is None
            assert actual.short_fraction is None
            assert actual.gross_fraction is None
            assert actual.net_fraction is None


def test_import_tolerance_and_compensated_cash_replay():
    assert Account.from_import(100.004, {"A": 25}, {"A": -2}, cash=150).exposures.nav == 100
    with pytest.raises(ValueError, match="differs"):
        Account.from_import(100.006, {"A": 25}, {"A": -2}, cash=150)
    with pytest.raises(ValueError, match="positive"):
        Account.from_import(0, {}, {})
    with pytest.raises(ValueError, match="absent"):
        Account.from_import(100, {"A": 25}, {"B": 2})
    assert Account.from_import(1, {"A": 1e10}, {"A": -1}, cash=1e10 + 2).exposures.nav == 2

    account = Account.from_import(1, {}, {})
    movements = (("cash_flow", "1e16"), ("cash_flow", "0.375"), ("cash_flow", "-1e16"))
    for _, amount in movements:
        account.cash_flow(amount)
    exact = decimal_accounting("1", {}, {}, movements)
    assert exact[-1].cash == Decimal("1.375")
    assert account.exposures.cash == 1.375
    account.cash_flow(-1.375)
    assert account.exposures.nav == 0
    assert account.exposures.gross_fraction is None


_NONFINITE = (float("inf"), float("-inf"), float("nan"))


@pytest.mark.parametrize("price", [0.0, -1.0, *_NONFINITE])
def test_accounting_rejects_invalid_initial_marks(price):
    # Membership validation includes instruments with zero exposure.
    with pytest.raises(ValueError, match="mark"):
        exposure({"A": price}, {}, 100)
    with pytest.raises(ValueError, match="mark"):
        Account({"A": price}, {}, 100)
    with pytest.raises(ValueError, match="mark"):
        Account.from_import(100, {"A": price}, {})

    with pytest.raises(ValueError, match="positive|finite"):
        decimal_accounting("100", {"A": str(price)}, {})


@pytest.mark.parametrize(("operation", "arguments", "label"), [
    *[("mark", ("A", price), "mark") for price in (0.0, -1.0, *_NONFINITE)],
    *[("trade", ("A", 2.0, price, 1.0), "execution price") for price in (0.0, -1.0, *_NONFINITE)],
    *[("trade", ("A", delta, 10.0, 1.0), "quantity delta") for delta in (0.0, -0.0, *_NONFINITE)],
    *[("trade", ("A", 2.0, 10.0, fee), "fee") for fee in (-1.0, *_NONFINITE)],
    *[("cash_flow", (amount,), "cash flow") for amount in (0.0, -0.0, *_NONFINITE)],
])
def test_rejected_ledger_events_preserve_accounting_state(operation, arguments, label):
    account = Account({"A": 10.0}, {"A": 5.0}, 50.0)
    before = account.exposures
    cash_ledger_before = tuple(account._cash_ledger)
    with pytest.raises(ValueError, match=label):
        getattr(account, operation)(*arguments)
    assert account.exposures == before
    assert tuple(account._cash_ledger) == cash_ledger_before

    event = (operation, *map(str, arguments))
    with pytest.raises(ValueError, match=f"{label}|finite"):
        decimal_accounting("100", {"A": "10"}, {"A": "5"}, [event])


def test_accounting_accepts_signed_positions_and_cash_flows_and_zero_fee():
    account = Account({"A": 10.0}, {"A": -5.0}, 150.0)
    account.trade("A", -2.0, 11.0, 0.0)
    account.cash_flow(-3.0)
    account.cash_flow(2.0)
    account.mark("A", 12.0)
    expected = decimal_accounting("100", {"A": "10"}, {"A": "-5"}, [
        ("trade", "A", "-2", "11", "0"),
        ("cash_flow", "-3"),
        ("cash_flow", "2"),
        ("mark", "A", "12"),
    ])[-1]
    assert account.exposures.dollars == expected.dollars == (-84,)
    assert account.exposures.cash == expected.cash == 171
    assert account.exposures.nav == expected.nav == 87


def test_exact_sample_moments_losses_and_variance_identity():
    returns = (("0.01", "0.02"), ("0.03", "-0.01"), ("-0.02", "0.04"))
    mean, covariance = fraction_moments(returns)
    assert mean == (Fraction(1, 150), Fraction(1, 60))
    model = fit_model(returns)
    np.testing.assert_allclose(model.mean, np.asarray(mean, dtype=float), rtol=1e-14)
    np.testing.assert_allclose(model.covariance, np.asarray(covariance, dtype=float), rtol=1e-14)

    x = np.array([100, -50])
    risk = portfolio_risk(model, x, nav=250, annualization=250, confidence="0.5")
    exact_losses = (0, Fraction(-7, 2), 4)
    assert fraction_moments(tuple((value,) for value in exact_losses)) == (
        (Fraction(1, 6),), ((Fraction(169, 12),),),
    )
    np.testing.assert_allclose(risk.historical_losses, np.asarray(exact_losses, dtype=float), atol=1e-15)
    assert risk.fitted_loss_mean == pytest.approx(1 / 6)
    assert risk.variance == pytest.approx(169 / 12)
    assert risk.variance == pytest.approx(x @ model.covariance @ x)
    assert risk.variance == pytest.approx(np.var(risk.historical_losses, ddof=1))
    assert risk.volatility == pytest.approx(math.sqrt(169 / 12))
    assert risk.nav_volatility == pytest.approx(risk.volatility / 250)
    assert risk.annualized_nav_volatility == pytest.approx(risk.volatility / math.sqrt(250))
    assert risk.gaussian.var == pytest.approx(1 / 6)
    assert risk.historical.var == pytest.approx(0, abs=1e-15)
    assert risk.historical.es == pytest.approx(8 / 3)

    zero_mean = portfolio_risk(model, x, nav=250, zero_mean=True, annualization=1, confidence="0.5")
    assert zero_mean.gaussian.var == 0
    assert zero_mean.gaussian.es == pytest.approx(risk.gaussian.es - 1 / 6)
    assert zero_mean.historical == risk.historical


def test_covariance_anchor_and_euler_contributions():
    perpendicular = math.sqrt((0.09 - 0.05**2) / 3)
    # The two centered basis vectors are orthogonal and have sample variances one and three.
    column_a = 0.2 * np.array([1, -1, 0])
    column_b = 0.05 * np.array([1, -1, 0]) + perpendicular * np.array([1, 1, -2])
    model = fit_model(np.column_stack((column_b, column_a)), instruments=["é", "A"])
    assert model.instruments == ("A", "é")
    np.testing.assert_allclose(model.covariance, [[0.04, 0.01], [0.01, 0.09]], atol=1e-16)

    position = {"é": -50, "A": 100}
    risk = portfolio_risk(model, position, nav=200)
    assert risk.variance == pytest.approx(525)
    np.testing.assert_allclose(risk.gradient, [3.5, -3.5])
    np.testing.assert_allclose(risk.contributions.marginal, np.array([3.5, -3.5]) / math.sqrt(525))
    np.testing.assert_allclose(risk.contributions.dollars, np.array([350, 175]) / math.sqrt(525))
    np.testing.assert_allclose(risk.contributions.risk_shares, [2 / 3, 1 / 3])
    assert sum(risk.contributions.dollars) == pytest.approx(risk.volatility)
    assert sum(risk.contributions.nav_fractions) == pytest.approx(risk.nav_volatility)

    insolvent = portfolio_risk(model, position, nav=-1)
    assert insolvent.gaussian == risk.gaussian
    assert insolvent.historical == risk.historical
    assert insolvent.nav_volatility is None
    assert insolvent.annualized_nav_volatility is None
    assert insolvent.contributions.nav_fractions is None
    np.testing.assert_array_equal(insolvent.contributions.dollars, risk.contributions.dollars)


def test_rank_deficiency_short_losses_and_negative_risk_contribution():
    returns = np.array([[-0.125, -0.125, 0.25], [0.125, 0.125, 0.25]])
    model = fit_model(returns)
    assert np.linalg.matrix_rank(model.covariance) == 1
    short = portfolio_risk(model, [0, -80, 0], nav=250)
    np.testing.assert_array_equal(short.historical_losses, [-10, 10])

    partially_hedged = portfolio_risk(model, [100, -50, 0], nav=250)
    np.testing.assert_allclose(partially_hedged.contributions.risk_shares, [2, -1, 0])
    hedged = portfolio_risk(model, [100, -100, 8], nav=250)
    assert hedged.volatility == hedged.nav_volatility == 0
    assert hedged.contributions is None
    assert hedged.gaussian.var == hedged.gaussian.es == -2
    assert hedged.historical.var == hedged.historical.es == -2


@pytest.mark.parametrize("returns, holdings", [([[], []], []), ([[0.1], [-0.2]], [0])])
def test_cash_only_risk_has_undefined_ratios(returns, holdings):
    risk = portfolio_risk(fit_model(returns), holdings, nav=100)
    assert risk.gaussian.var == risk.gaussian.es == risk.historical.var == risk.historical.es == 0
    assert risk.variance == risk.volatility == 0
    assert risk.nav_volatility is None
    assert risk.annualized_nav_volatility is None
    assert risk.contributions is None


@pytest.mark.parametrize("losses, alpha, var, es, count", [
    (range(1, 101), "0.99", 99, 100, 1),
    (range(1, 101), "0.995", 100, 100, 1),
    (range(1, 101), "0.975", 98, Fraction(496, 5), 3),
    (range(1, 101), "0.57", 57, 79, 43),
    (range(1, 2151), "0.94", 2021, 2086, 129),
    (range(1, 11), "0.1", 1, 6, 9),
    (range(1, 11), 0.1, 2, 6, 9),
    ([2, -3, -1, -1], "0.625", -1, 1, 2),
    ([-3, -1, -2], "0.5", -2, Fraction(-4, 3), 2),
    ([-8], "0.9999", -8, -8, 1),
])
def test_empirical_tail_with_exact_ranks_and_integrated_quantiles(losses, alpha, var, es, count):
    expected = fraction_empirical_tail(losses, alpha)
    assert expected[0] == var
    assert float(expected[1]) == pytest.approx(float(es))
    tail = historical_tail(losses, alpha)
    assert tail.var == var
    assert tail.es == pytest.approx(float(expected[1]))
    assert tail.sample_size == len(losses)
    assert tail.effective_tail_size == float(len(losses) * (1 - Fraction(alpha)))
    assert tail.tail_count == count


def test_empirical_tail_compensation_and_exact_warning_boundary():
    tail = historical_tail([-1e16, 1e16, 1.0], Fraction(1, 10**30))
    assert tail.es == pytest.approx(1 / 3)
    assert not historical_tail(range(100), "0.8").thin_tail
    assert historical_tail(range(100), 0.8).thin_tail
    assert not historical_tail(range(100), "0.99", thin_tail_threshold=1).thin_tail


@pytest.mark.parametrize("alpha", ["0.1", "0.5", "0.975", "0.9999"])
def test_gaussian_signed_tails_against_high_precision(alpha):
    tail = gaussian_tail(-4, 2.5, alpha)
    expected = mpmath_gaussian_tail("-4", "2.5", alpha)
    assert (tail.var, tail.es) == pytest.approx(tuple(map(float, expected)), rel=3e-14, abs=2e-15)
    if alpha == "0.1":
        assert tail.var < 0 and tail.es < 0
    assert gaussian_tail(-4, 0, alpha).var == gaussian_tail(-4, 0, alpha).es == -4


@pytest.mark.parametrize("alpha, df", [("0.1", "3"), ("0.5", "5"), ("0.975", "5"), ("0.9999", "9.5")])
def test_variance_matched_student_t_tails_against_high_precision(alpha, df):
    tail = student_t_tail(-4, 2.5, alpha, float(df))
    expected = mpmath_student_t_tail("-4", "2.5", alpha, df)
    assert (tail.var, tail.es) == pytest.approx(tuple(map(float, expected)), rel=2e-11, abs=2e-13)
    assert student_t_tail(-4, 0, alpha).var == student_t_tail(-4, 0, alpha).es == -4
    if alpha == "0.5":
        assert student_t_tail(0, 2.5, alpha).var == 0


def test_high_precision_student_t_anchor_from_closed_form_and_direct_integration():
    with mp.workdps(60):
        # For three degrees of freedom the CDF at sqrt(3) is 3/4 + 1/(2*pi).
        alpha = str(mp.mpf("0.75") + 1 / (2 * mp.pi))
        var, es = mpmath_student_t_tail(0, 1, alpha, 3)
        assert mp.almosteq(var, 1, abs_eps=mp.mpf("1e-58"))
        integrated = mp.quad(lambda loss: 2 * loss / (mp.pi * (1 + loss**2)**2), [1, mp.inf])
        assert mp.almosteq(es, integrated / (1 - mp.mpf(alpha)), abs_eps=mp.mpf("1e-58"))


@pytest.mark.parametrize("alpha", [0, 1, -0.1, float("inf"), float("nan")])
def test_invalid_confidence(alpha):
    with pytest.raises(ValueError, match="confidence"):
        gaussian_tail(0, 1, alpha)
    with pytest.raises(ValueError, match="confidence"):
        student_t_tail(0, 1, alpha)
    with pytest.raises(ValueError, match="confidence"):
        historical_tail([0], alpha)
