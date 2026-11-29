"""B2 one-thread simulation with batched binary64 shocks and bounded exact tails."""

from fractions import Fraction
from itertools import chain
import math

import numpy as np
from scipy.linalg.blas import dgemv


class RetainedTail:
    def __init__(self, scenarios, confidences, batch_size):
        self.scenarios = scenarios
        self.cuts = [Fraction(value) * scenarios for value in confidences]
        self.capacity = scenarios - min(math.ceil(cut) for cut in self.cuts) + 1
        self.data = np.empty(self.capacity + max(self.capacity, batch_size), dtype=np.float64)
        self.used = 0

    def push(self, values):
        end = self.used + len(values)
        if end > len(self.data):
            discard = self.used - self.capacity
            self.data[:self.used].partition(discard)
            self.data[:self.capacity] = self.data[discard:self.used]
            self.used = self.capacity
            end = self.used + len(values)
        self.data[self.used:end] = values
        self.used = end

    def finish(self):
        ordered = np.sort(self.data[:self.used])
        discarded = self.scenarios - self.used
        scores = []
        for cut in self.cuts:
            rank = math.floor(cut)
            es_index = rank - discarded
            fraction = float(1 - (cut - rank))
            var = float(ordered[math.ceil(cut) - 1 - discarded])
            weighted = math.fsum(chain((float(ordered[es_index]) * fraction,), ordered[es_index + 1:]))
            scores.append((var, weighted / float(self.scenarios - cut)))
        return scores


def simulate(model, exposures, scenarios, *, seed=42, df=None, asset=False,
             batch_size=1024, confidences=("0.99",), materialized=False):
    rng = np.random.default_rng(seed)
    batch_size = min(batch_size, scenarios)
    location = -float(np.dot(model.mean, exposures))
    t, n = model.centered.shape
    divisor = math.sqrt(t - 1)
    if asset:
        normals = np.empty((batch_size, t))
        shocks = np.empty((scenarios if materialized else batch_size, n))
    else:
        weights = dgemv(1, model.centered.T, exposures, trans=1)
        volatility = math.sqrt(float(np.dot(weights, weights))) / divisor

    losses = np.empty(batch_size)
    tail = None if materialized else RetainedTail(scenarios, confidences, batch_size)
    all_losses = np.empty(scenarios) if materialized else None
    count = 0
    mean = m2 = 0.0
    minimum, maximum = math.inf, -math.inf
    for start in range(0, scenarios, batch_size):
        size = min(batch_size, scenarios - start)
        values = losses[:size]
        if asset:
            batch_shocks = shocks[start:start + size] if materialized else shocks[:size]
            rng.standard_normal(out=normals[:size])
            np.dot(normals[:size], model.centered, out=batch_shocks)
            if df is None:
                batch_shocks /= divisor
            else:
                scale = np.sqrt((df - 2) / rng.chisquare(df, size)) / divisor
                batch_shocks *= scale[:, None]
            batch_shocks += model.mean
            np.dot(batch_shocks, exposures, out=values)
            np.negative(values, out=values)
        elif volatility == 0:
            values.fill(location)
        else:
            rng.standard_normal(out=values)
            if df is not None:
                values *= np.sqrt((df - 2) / rng.chisquare(df, size))
            values *= volatility
            values += location

        batch_mean = float(values.mean())
        deviation = values - batch_mean
        delta = batch_mean - mean
        ratio = size / (count + size)
        m2 += float(np.dot(deviation, deviation)) + delta * delta * count * ratio
        mean += delta * ratio
        count += size
        minimum = min(minimum, float(values.min()))
        maximum = max(maximum, float(values.max()))
        if tail is None:
            all_losses[start:start + size] = values
        else:
            tail.push(values)

    if tail is None:
        from .static import empirical_sorted

        ordered = np.sort(all_losses)
        tails = [empirical_sorted(ordered, confidence) for confidence in confidences]
    else:
        tails = tail.finish()
    return {
        "mean": mean, "variance": m2 / count, "minimum": minimum, "maximum": maximum,
        "tails": tails,
    }
