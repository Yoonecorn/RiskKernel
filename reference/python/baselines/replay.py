"""Compiled fixed-model replay and BLAS rolling replacement for B2."""

from dataclasses import dataclass
import math

import numpy as np
from numba import njit
from scipy.linalg.blas import dgemv, dsyr

from .static import fit


def _mirror(covariance):
    for column in range(1, len(covariance)):
        covariance[:column, column] = covariance[column, :column]
    return covariance


@njit
def _compensate(total, correction, value):
    updated = total + value
    if abs(total) >= abs(value):
        correction += (total - updated) + value
    else:
        correction += (value - updated) + total
    return updated, correction


@njit
def _dot(left, right):
    total = correction = 0.0
    for w, v in zip(left, right):
        total, correction = _compensate(total, correction, w * v)
    return total + correction


@njit
def _variance(projected, total, correction, scale, dense):
    direct = _dot(projected, projected) / (len(projected) - 1)
    recurrence = total + correction
    if not dense or abs(recurrence) <= 16 * np.finfo(np.float64).eps * scale:
        return direct
    return recurrence


@njit
def _trade(assets, quantities, marks, x, covariance, gradient, mean, raw, centered,
           losses, projected, state, cash, gross_sides, basket):
    size = len(losses)
    dense = len(gradient) > 0
    total, correction, scale = state[2], 0.0, abs(state[2])
    for asset, shares in zip(assets, quantities):
        old = x[asset]
        delta = shares * marks[asset]
        x[asset] = old + delta
        cash[0], cash[1] = _compensate(cash[0], cash[1], -delta)
        long_change = max(x[asset], 0.0) - max(old, 0.0)
        short_change = max(-x[asset], 0.0) - max(-old, 0.0)
        for side, value in enumerate((long_change, short_change)):
            gross_sides[side, 0], gross_sides[side, 1] = _compensate(
                gross_sides[side, 0], gross_sides[side, 1], value,
            )
        for t in range(size):
            losses[t] -= delta * raw[asset, t]
            projected[t] += delta * centered[asset, t]
        state[0], state[1] = _compensate(state[0], state[1], -delta * mean[asset])
        if dense:
            linear = 2 * delta * gradient[asset]
            quadratic = delta * covariance[asset, asset] * delta
            total, correction = _compensate(total, correction, linear)
            total, correction = _compensate(total, correction, quadratic)
            scale += abs(linear) + abs(quadratic)
            for i in range(len(gradient)):
                gradient[i] += delta * covariance[i, asset]
        if not basket:
            state[2] = _variance(projected, total, correction, scale, dense)
            total, correction, scale = state[2], 0.0, abs(state[2])
    if basket:
        state[2] = _variance(projected, total, correction, scale, dense)


@dataclass
class Replay:
    x: np.ndarray
    marks: np.ndarray
    raw: np.ndarray
    centered: np.ndarray
    mean: np.ndarray
    covariance: np.ndarray
    gradient: np.ndarray
    losses: np.ndarray
    projected: np.ndarray
    state: np.ndarray
    cash: np.ndarray
    gross_sides: np.ndarray
    first: int = 0

    @classmethod
    def make(cls, rows, exposures, marks, dense):
        fitted = fit(rows, dense=dense)
        x = exposures.copy()
        mean, covariance = fitted.mean, fitted.covariance
        raw, centered = [np.ascontiguousarray(matrix.T) for matrix in (fitted.raw, fitted.centered)]
        return cls(
            x, marks, raw, centered, mean, np.empty((0, 0)) if covariance is None else _mirror(covariance),
            np.empty(0), np.empty(raw.shape[1]), np.empty(raw.shape[1]), np.zeros(3),
            np.array([1_000_000 - math.fsum(x), 0.0]),
            np.array([[math.fsum(np.maximum(x, 0)), 0.0], [math.fsum(np.maximum(-x, 0)), 0.0]]),
        )

    def initialize_cache(self):
        from scipy.linalg.blas import dsymv

        self.losses = dgemv(-1, self.raw.T, self.x)
        self.projected = dgemv(1, self.centered.T, self.x)
        variance = float(np.dot(self.projected, self.projected)) / (len(self.projected) - 1)
        if len(self.covariance):
            self.gradient = dsymv(1, self.covariance, self.x, lower=1)
        self.state[:] = [-float(np.dot(self.x, self.mean)), 0.0, variance]

    def trade(self, assets, shares, basket=False):
        _trade(assets, shares, self.marks, self.x, self.covariance, self.gradient, self.mean,
               self.raw, self.centered, self.losses, self.projected, self.state, self.cash, self.gross_sides, basket)

    def roll(self, values):
        size = self.raw.shape[1]
        removed = self.raw[:, self.first] - self.mean
        reduced = self.mean - removed / (size - 1)
        added = values - reduced
        self.raw[:, self.first] = values
        self.first = (self.first + 1) % size
        if len(self.covariance):
            covariance = dsyr(-size / (size - 1) ** 2, removed, a=self.covariance, lower=1)
            if np.any(covariance.diagonal() < 0):
                self.refit()
                return
            self.covariance = dsyr(1 / size, added, a=covariance, lower=1, overwrite_a=1)
            if np.any(self.covariance.diagonal() < 0):
                self.refit()
                return
            _mirror(self.covariance)
        self.mean = reduced + added / size
        self.centered = self.raw - self.mean[:, None]
        self.initialize_cache()

    def refit(self):
        centered = fit(np.ascontiguousarray(self.raw.T), dense=bool(len(self.covariance)))
        self.mean = centered.mean
        self.centered = np.ascontiguousarray(centered.centered.T)
        if centered.covariance is not None:
            self.covariance = _mirror(centered.covariance)
        self.initialize_cache()

    def reconcile(self):
        original = self.state.copy()
        losses = self.losses.copy()
        projection = self.projected.copy()
        gradient = self.gradient.copy()
        self.refit()
        reports = {
            "mean": abs(float(self.state[0] - (original[0] + original[1]))),
            "variance": abs(float(self.state[2] - original[2])),
            "losses": float(np.max(np.abs(self.losses - losses))),
            "projected": float(np.max(np.abs(self.projected - projection))),
            "gradient": float(np.max(np.abs(self.gradient - gradient), initial=0)),
        }
        magnitude = np.abs(self.x)
        history_scale = dgemv(1, np.abs(self.raw).T, magnitude)
        center_scale = dgemv(1, np.abs(self.centered).T, magnitude)
        scales = {
            "mean": float(np.dot(np.abs(self.mean), magnitude)),
            "variance": float(np.dot(center_scale, center_scale) / (len(center_scale) - 1)),
            "losses": float(np.max(history_scale)),
            "projected": float(np.max(center_scale)),
            "gradient": float(np.max(dgemv(1, np.abs(self.centered).T, center_scale, trans=1)) / (len(center_scale) - 1)),
        }
        for field, error in reports.items():
            if error > 1e-9 + 1e-10 * scales[field]:
                raise ArithmeticError(f"replay drift in {field}: {error}")
        return reports
