import math

import numpy as np
import pytest

from . import simulation, static
from .replay import Replay


@pytest.mark.parametrize("dense", [False, True])
def test_static_fit_and_risk(dense):
    rows = np.array([[0.10, 0.00], [0.04, -0.02], [-0.11, 0.08], [0.26, -0.05]])
    x = np.array([140, -180.0])
    model = static.fit(rows, dense=dense)
    output, history = static.moments(model, x, 1000, static.normal_constants("0.99"))
    mean, variance, volatility, normal, contributions = output
    losses = -(rows @ x)
    cov = np.cov(rows, rowvar=False)
    np.testing.assert_allclose(history, losses)
    assert mean == pytest.approx(losses.mean())
    assert variance == pytest.approx(np.var(losses, ddof=1))
    assert volatility == pytest.approx(math.sqrt(variance))
    np.testing.assert_allclose(normal, mean + volatility * np.array([2.326347874040841, 2.665214220345807]))
    np.testing.assert_allclose(contributions[:, 0], (cov @ x) / volatility)
    assert sum(contributions[:, 1]) == pytest.approx(volatility)
    assert sum(contributions[:, 3]) == pytest.approx(1)


@pytest.mark.parametrize("dense", [False, True])
@pytest.mark.parametrize("basket", [False, True])
def test_replay_against_recomputed_window(dense, basket):
    rows = np.array([[0.02, 0.14], [0.08, 0.1], [-0.28, 0.06], [0.12, 0.02]])
    x = np.array([42.0, -75.0])
    marks = np.array([6.0, 15.0])
    replay = Replay.make(rows, x, marks, dense)
    replay.initialize_cache()
    events = [
        (np.array([0, 1]), np.array([4.0, -2.0]), np.array([-0.12, 0.22])),
        (np.array([0, 1]), np.array([-11.0, 9.0]), np.array([-0.07, -0.05])),
        (np.array([0, 1]), np.array([1.0, -2.0]), np.array([0.004, -0.03])),
        (np.array([1]), np.array([-3.0]), np.array([0.24, -0.07])),
        (np.array([1]), np.array([1.0]), np.array([0.00, 0.1])),
    ]
    for instruments, quantities, new in events:
        replay.trade(instruments, quantities, basket=basket)
        x[instruments] += quantities * marks[instruments]
        np.testing.assert_array_equal(replay.x, x)
        assert replay.state[2] == pytest.approx(np.var(-rows @ x, ddof=1))
        replay.roll(new)
        rows = np.vstack((rows[1:], new))
        losses = -(rows @ x)
        assert replay.state[0] == pytest.approx(losses.mean())
        assert replay.state[2] == pytest.approx(np.var(losses, ddof=1))
        np.testing.assert_allclose(np.roll(replay.losses, -replay.first), losses)
        if dense:
            np.testing.assert_allclose(replay.gradient, np.cov(rows, rowvar=False) @ x)
    assert max(replay.reconcile().values()) < 1e-11


@pytest.mark.parametrize("batch", [1, 7, 128])
def test_bounded_retention_preserves_exact_ties_and_binary_boundaries(batch):
    values = np.tile([-50.0, -50.0, -40.0, -10.0, -10.0, 0.0, 0.0, 0.0, 20.0, 30.0], 10)
    np.random.default_rng(42).shuffle(values)
    levels = [0.1, "0.57", "0.95", "0.99", "0.995"]
    tail = simulation.RetainedTail(len(values), levels, batch)
    for start in range(0, len(values), batch):
        tail.push(values[start:start + batch])
    ordered = np.sort(values)
    assert tail.finish() == [static.empirical_sorted(ordered, alpha) for alpha in levels]
    assert tail.finish()[-2:] == [(30, 30), (30, 30)]


@pytest.mark.parametrize("asset, df", [(False, None), (False, 5), (True, None), (True, 5)])
def test_simulation_matches_direct_draws_and_materialized(asset, df):
    rows = np.array([[0.02, 0.14], [0.08, 0.1], [-0.28, 0.06], [0.12, 0.02]])
    model = static.fit(rows, dense=False)
    x = np.array([40.0, -20.0])
    scenarios, seed = 500, 942
    rng = np.random.default_rng(seed)
    if asset:
        normals = rng.standard_normal((scenarios, len(rows)))
        centered = normals @ (rows - rows.mean(axis=0)) / math.sqrt(len(rows) - 1)
        if df is not None:
            centered *= np.sqrt((df - 2) / rng.chisquare(df, scenarios))[:, None]
        losses = -(centered + rows.mean(axis=0)) @ x
    else:
        shocks = rng.standard_normal(scenarios)
        if df is not None:
            shocks *= np.sqrt((df - 2) / rng.chisquare(df, scenarios))
        losses = -rows.mean(axis=0) @ x + np.std(rows @ x, ddof=1) * shocks
    settings = {"seed": seed, "df": df, "asset": asset, "batch_size": scenarios}
    result = simulation.simulate(model, x, scenarios, **settings)
    assert result == simulation.simulate(model, x, scenarios, materialized=True, **settings)
    assert result["mean"] == pytest.approx(losses.mean())
    assert result["variance"] == pytest.approx(losses.var())
    assert result["minimum"] == pytest.approx(losses.min())
    assert result["maximum"] == pytest.approx(losses.max())
    np.testing.assert_allclose(result["tails"], [static.empirical_sorted(np.sort(losses), "0.99")])
