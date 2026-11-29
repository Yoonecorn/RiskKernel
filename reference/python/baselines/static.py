"""Conventional NumPy/SciPy batch risk for aligned market data."""

from dataclasses import dataclass
from fractions import Fraction
from itertools import chain
import math

import numpy as np
from scipy.linalg.blas import dgemv, dsymv, dsyrk
from scipy.special import ndtri


@dataclass
class Model:
    raw: np.ndarray
    centered: np.ndarray
    mean: np.ndarray
    covariance: np.ndarray | None


def fit(rows, dense=True):
    rows = np.asarray(rows, dtype=np.float64)
    if rows.ndim != 2 or rows.shape[0] < 2 or rows.shape[1] < 1:
        raise ValueError("fit requires at least two observations and one asset")
    if not np.isfinite(rows).all() or rows.min() < -1:
        raise ValueError("returns must be finite and at least -1")
    mean = rows.mean(axis=0)
    centered = rows - mean
    covariance = None
    if dense:
        # SYRK and SYMV share the lower triangle without copying its mirror.
        covariance = dsyrk(1 / (rows.shape[0] - 1), centered.T, lower=1)
    return Model(rows, centered, mean, covariance)


def normal_constants(confidence):
    alpha = Fraction(confidence)
    p = float(min(alpha, 1 - alpha))
    z = float(ndtri(p))
    if alpha > Fraction(1, 2):
        z = -z
    es_factor = math.exp(-0.5 * z * z) / (math.sqrt(2 * math.pi) * float(1 - alpha))
    return z, es_factor


def empirical_rank(count, confidence):
    cut = Fraction(confidence) * count
    rank = math.floor(cut)
    weight = float(1 - (cut - rank))
    return math.ceil(cut) - 1, rank, weight, float(count - cut)


def empirical_fixed_rank(ordered, indices):
    var_rank, rank, weight, mass = indices
    # fsum gives faithful binary64 accumulation without interpreter-side reductions.
    weighted = math.fsum(chain((weight * float(ordered[rank]),), ordered[rank + 1 :]))
    return float(ordered[var_rank]), weighted / mass


def empirical_sorted(ordered, confidence):
    return empirical_fixed_rank(ordered, empirical_rank(len(ordered), confidence))


def moments(model, exposures, nav, constants):
    exposures = np.asarray(exposures, dtype=np.float64)
    if exposures.shape != model.mean.shape or not np.isfinite(exposures).all():
        raise ValueError("exposures must be finite and match the fitted universe")
    projected = dgemv(1, model.centered.T, exposures, trans=1)
    if model.covariance is None:
        gradient = dgemv(1 / (len(projected) - 1), model.centered.T, projected)
        variance = float(np.dot(projected, projected)) / (len(projected) - 1)
    else:
        gradient = dsymv(1, model.covariance, exposures, lower=1)
        variance = float(np.dot(exposures, gradient))
        # The Gram projection remains PSD in a nearly perfectly hedged book.
        if variance <= 64 * np.finfo(np.float64).eps * float(np.dot(np.abs(exposures), np.abs(gradient))):
            variance = float(np.dot(projected, projected)) / (len(projected) - 1)
    volatility = math.sqrt(variance)
    mean = -float(np.dot(model.mean, exposures))
    losses = dgemv(-1, model.raw.T, exposures, trans=1)
    z, es_factor = constants
    gaussian = (mean + volatility * z, mean + volatility * es_factor)
    contributions = None
    if volatility:
        marginal = gradient / volatility
        dollars = exposures * marginal
        fractions = dollars / nav if nav > 0 else np.repeat(np.nan, len(exposures))
        contributions = np.column_stack((marginal, dollars, fractions, dollars / volatility))
    return (mean, variance, volatility, gaussian, contributions), losses
