from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from decimal import Decimal
from fractions import Fraction
from itertools import chain
import math

import numpy as np
from numpy.typing import ArrayLike, NDArray
from scipy import stats

from .accounting import _finite, instrument_order, neumaier_sum


Confidence = float | str | Decimal | Fraction


@dataclass(frozen=True)
class FittedModel:
    instruments: tuple[str, ...] | None
    returns: NDArray[np.float64]
    mean: NDArray[np.float64]
    centered: NDArray[np.float64]
    covariance: NDArray[np.float64]


@dataclass(frozen=True)
class Tail:
    var: float
    es: float
    sample_size: int | None = None
    effective_tail_size: float | None = None
    tail_count: int | None = None
    thin_tail: bool | None = None


@dataclass(frozen=True)
class Contributions:
    marginal: NDArray[np.float64]
    dollars: NDArray[np.float64]
    nav_fractions: NDArray[np.float64] | None
    risk_shares: NDArray[np.float64]


@dataclass(frozen=True)
class PortfolioRisk:
    fitted_loss_mean: float
    loss_mean: float
    variance: float
    volatility: float
    nav_volatility: float | None
    annualized_nav_volatility: float | None
    gradient: NDArray[np.float64]
    historical_losses: NDArray[np.float64]
    contributions: Contributions | None
    gaussian: Tail
    historical: Tail


def fit_model(returns: ArrayLike, instruments: Sequence[str] | None = None) -> FittedModel:
    """Fit the centered sample Gram matrix to a complete chronological matrix."""
    observations = np.array(returns, dtype=np.float64, copy=True)
    if observations.ndim != 2 or observations.shape[0] < 2:
        raise ValueError("returns must have at least two aligned rows")
    if not np.isfinite(observations).all():
        raise ValueError("returns must be finite")

    ordered = None
    if instruments is not None:
        column_by_instrument = {instrument: column for column, instrument in enumerate(instruments)}
        if len(column_by_instrument) != len(instruments) or len(instruments) != observations.shape[1]:
            raise ValueError("each returns column must have a distinct instrument")
        ordered = instrument_order(column_by_instrument)
        observations = observations[:, [column_by_instrument[instrument] for instrument in ordered]]

    mean = observations.mean(axis=0)
    centered = observations - mean
    gram = centered.T @ centered / (observations.shape[0] - 1)
    covariance = np.triu(gram) + np.triu(gram, k=1).T
    return FittedModel(ordered, observations, mean, centered, covariance)


def _confidence_ratio(confidence: Confidence) -> Fraction:
    try:
        ratio = Fraction(confidence)
    except (TypeError, ValueError, OverflowError) as error:
        raise ValueError("confidence must be strictly between zero and one") from error
    if not 0 < ratio < 1:
        raise ValueError("confidence must be strictly between zero and one")
    return ratio


def _location_scale(mean: float, volatility: float) -> tuple[float, float]:
    mean = _finite(mean, "mean")
    volatility = _finite(volatility, "volatility")
    if volatility < 0:
        raise ValueError("volatility must be nonnegative")
    return mean, volatility


def gaussian_tail(mean: float, volatility: float, confidence: Confidence) -> Tail:
    mean, volatility = _location_scale(mean, volatility)
    alpha = _confidence_ratio(confidence)
    if volatility == 0:
        return Tail(mean, mean)

    survival = float(1 - alpha)
    z = stats.norm.ppf(float(alpha)) if alpha <= 0.5 else stats.norm.isf(survival)
    return Tail(float(mean + volatility * z), float(mean + volatility * stats.norm.pdf(z) / survival))


def student_t_tail(
    mean: float, volatility: float, confidence: Confidence, degrees_of_freedom: float = 5
) -> Tail:
    """Use the variance-matched Student-t distribution for scalar losses."""
    mean, volatility = _location_scale(mean, volatility)
    alpha = _confidence_ratio(confidence)
    degrees_of_freedom = _finite(degrees_of_freedom, "degrees of freedom")
    if degrees_of_freedom <= 2:
        raise ValueError("degrees of freedom must exceed two")
    if volatility == 0:
        return Tail(mean, mean)

    survival = float(1 - alpha)
    distribution = stats.t(degrees_of_freedom)
    a = 0.0
    if alpha != 0.5:
        tail_probability = float(min(alpha, 1 - alpha))
        a = float(distribution.isf(tail_probability))
        density = distribution.pdf(a)
        if density > 0:
            # Refine the inverse against the smaller tail to avoid cancellation near either endpoint.
            a += (distribution.sf(a) - tail_probability) / density
        if alpha < 0.5:
            a = -a
    scale = volatility * math.sqrt((degrees_of_freedom - 2) / degrees_of_freedom)
    tail_mean = (degrees_of_freedom + a**2) / (degrees_of_freedom - 1) * distribution.pdf(a) / survival
    return Tail(float(mean + scale * a), float(mean + scale * tail_mean))


def historical_tail(
    losses: ArrayLike, confidence: Confidence, thin_tail_threshold: float = 20
) -> Tail:
    alpha = _confidence_ratio(confidence)
    observations = np.asarray(losses, dtype=np.float64)
    if observations.ndim != 1 or observations.size == 0 or not np.isfinite(observations).all():
        raise ValueError("historical losses must be a nonempty, finite vector")

    ordered = np.sort(observations)
    size = ordered.size
    q = alpha * size
    k = math.floor(q)
    f = q - k
    var = float(ordered[math.ceil(q) - 1])
    effective_tail_size = size - q
    tail_count = size - k
    if tail_count == 1:
        es = float(ordered[-1])
    else:
        smallest_weighted_loss = float(1 - f) * float(ordered[k])
        weighted = neumaier_sum(chain((smallest_weighted_loss,), ordered[k + 1 :]))
        es = float(weighted / float(effective_tail_size))

    return Tail(
        var,
        es,
        size,
        float(effective_tail_size),
        tail_count,
        effective_tail_size < thin_tail_threshold,
    )


def portfolio_risk(
    model: FittedModel,
    dollar_exposures: ArrayLike | Mapping[str, float],
    nav: float,
    zero_mean: bool = False,
    annualization: float = 252,
    confidence: Confidence = "0.99",
) -> PortfolioRisk:
    """Recompute dollar and NAV-relative risk from the fitted data and current exposures."""
    if isinstance(dollar_exposures, Mapping):
        if model.instruments is None:
            raise ValueError("named exposures require a model with named instruments")
        if dollar_exposures.keys() - set(model.instruments):
            raise ValueError("exposures contain instruments absent from the model")
        dollar_exposures = [dollar_exposures.get(instrument, 0.0) for instrument in model.instruments]
    exposures = np.asarray(dollar_exposures, dtype=np.float64)
    if exposures.shape != model.mean.shape or not np.isfinite(exposures).all():
        raise ValueError("exposures must be finite with one value per modeled instrument")
    nav = _finite(nav, "NAV")
    annualization = _finite(annualization, "annualization factor")
    if annualization < 0:
        raise ValueError("annualization factor must be nonnegative")

    fitted_loss_mean = float(-(model.mean @ exposures))
    loss_mean = 0.0 if zero_mean else fitted_loss_mean
    historical_losses = -(model.returns @ exposures)
    centered_projection = model.centered @ exposures
    variance = float((centered_projection @ centered_projection) / (model.returns.shape[0] - 1))
    volatility = math.sqrt(variance)
    gradient = model.covariance @ exposures
    nav_volatility = volatility / nav if nav > 0 and np.any(exposures) else None
    annualized_nav_volatility = (
        None if nav_volatility is None else nav_volatility * math.sqrt(annualization)
    )
    contributions = None
    if volatility > 0:
        marginal = gradient / volatility
        dollars = exposures * marginal
        contributions = Contributions(marginal, dollars, dollars / nav if nav > 0 else None, dollars / volatility)

    return PortfolioRisk(
        fitted_loss_mean=fitted_loss_mean,
        loss_mean=loss_mean,
        variance=variance,
        volatility=volatility,
        nav_volatility=nav_volatility,
        annualized_nav_volatility=annualized_nav_volatility,
        gradient=gradient,
        historical_losses=historical_losses,
        contributions=contributions,
        gaussian=gaussian_tail(loss_mean, volatility, confidence),
        historical=historical_tail(historical_losses, confidence),
    )
