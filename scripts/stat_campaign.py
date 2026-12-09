"""Tier B tests of Rust-generated samples against independent analytical distributions."""

import json
from pathlib import Path
import sys

import numpy as np
import scipy
from scipy import stats

from reference.python.oracle import gaussian_tail, student_t_tail

SEEDS = 32
FIRST_SEED = 100_000
SCENARIOS = 32_768
ALPHA = 0.99
FAMILY_ALPHA = 0.01
AD_REPLICATES = 8191
AD_SEED = 20261125
MEANS = np.full(2, 1 / 256)
COVARIANCE = np.diag([4 / (3 * 32**2), 4 / (3 * 64**2)])
EXPOSURES = np.array([180, -70])
LOSS_MEAN = -(MEANS @ EXPOSURES)
LOSS_SD = float(np.sqrt(EXPOSURES @ COVARIANCE @ EXPOSURES))


def load(path, shape):
    values = np.fromfile(path, dtype="<f8").reshape(shape)
    if not np.isfinite(values).all():
        raise ValueError(f"Nonfinite observation in {path}")
    return values


def ad_uniform(uniform):
    """Anderson-Darling empirical CDF distance for a simple uniform null."""
    n = uniform.shape[-1]
    ordered = np.sort(uniform, axis=-1)
    log_sum = np.log(ordered) + np.log1p(-ordered[..., ::-1])
    return -n - (log_sum * np.arange(1, 2 * n, 2)).sum(axis=-1) / n


def ad_null(sample_count):
    # Calibrate in bounded batches against the exact continuous uniform null,
    # with the same finite sample size and statistic as the observed data.
    rng = np.random.default_rng(AD_SEED)
    batches = (
        rng.uniform(size=(min(64, AD_REPLICATES - offset), sample_count))
        for offset in range(0, AD_REPLICATES, 64)
    )
    return np.concatenate([ad_uniform(batch) for batch in batches])


def check_record(name, statistic, p, observed=None, reference=None, **details):
    data = {"name": name, "statistic": float(statistic), "p_value": float(p), **details}
    if observed is not None:
        data["observed"] = float(observed)
    if reference is not None:
        data["reference"] = float(reference)
    if not np.isfinite([data["statistic"], data["p_value"]]).all():
        raise ValueError(f"Nonfinite statistic for {name}")
    return data


def between_seed(name, observed, reference):
    test = stats.ttest_1samp(observed, reference)
    interval = test.confidence_interval(confidence_level=0.99)
    return check_record(
        name,
        test.statistic,
        test.pvalue,
        observed.mean(),
        reference,
        interval_99=[float(interval.low), float(interval.high)],
    )


def normal_test(name, observed, reference, standard_error):
    z = (observed - reference) / standard_error
    return check_record(name, z, 2 * stats.norm.sf(abs(z)), observed, reference)


def score_losses(directory, family, pathway, ad_reference):
    prefix = f"{family}-{pathway}"
    losses = load(directory / f"{prefix}-losses.f64", (SEEDS, SCENARIOS))
    estimated_es = load(directory / f"{prefix}-es.f64", (SEEDS,))
    if family == "gaussian":
        cdf = stats.norm(loc=LOSS_MEAN, scale=LOSS_SD).cdf
        expected = gaussian_tail(float(LOSS_MEAN), LOSS_SD, "0.99")
    else:
        df = 5.0
        cdf = stats.t(df, loc=LOSS_MEAN, scale=LOSS_SD * np.sqrt((df - 2) / df)).cdf
        expected = student_t_tail(float(LOSS_MEAN), LOSS_SD, "0.99", df)

    count = np.count_nonzero(losses <= expected.var)
    binomial = stats.binomtest(count, losses.size, ALPHA)
    yield check_record(f"{prefix} VaR binomial", binomial.statistic, binomial.pvalue, count, losses.size * ALPHA)
    yield between_seed(f"{prefix} ES between seeds", estimated_es, expected.es)

    if pathway == "scalar":
        subset = losses[:, ::256].ravel()
        ks = stats.kstest(subset, cdf, method="exact")
        yield check_record(f"{prefix} Kolmogorov-Smirnov", ks.statistic, ks.pvalue, sample_count=subset.size)
        ad = ad_uniform(cdf(subset))
        p = (1 + np.count_nonzero(ad_reference >= ad)) / (1 + AD_REPLICATES)
        yield check_record(f"{prefix} Anderson-Darling", ad, p, sample_count=subset.size, null_replicates=AD_REPLICATES)


def score_shocks(directory, family):
    samples = load(directory / f"{family}-asset-shocks.f64", (SEEDS, SCENARIOS, 2))
    residuals = samples - MEANS
    seed_means = samples.mean(axis=1)
    centered = samples - seed_means[:, None, :]
    covariances = (centered.transpose(0, 2, 1) @ centered) / (SCENARIOS - 1)

    for i in range(2):
        title = f"{family}-asset mean {i}"
        if family == "gaussian":
            mean_se = np.sqrt(COVARIANCE[i, i] / (SEEDS * SCENARIOS))
            yield normal_test(title, seed_means[:, i].mean(), MEANS[i], mean_se)
        else:
            yield between_seed(title, seed_means[:, i], MEANS[i])
        for j in range(i, 2):
            title = f"{family}-asset covariance {i},{j}"
            if family == "gaussian":
                cov_se = np.sqrt((COVARIANCE[i, j] ** 2 + COVARIANCE[i, i] * COVARIANCE[j, j]) / (SEEDS * (SCENARIOS - 1)))
                yield normal_test(title, covariances[:, i, j].mean(), COVARIANCE[i, j], cov_se)
            else:
                yield between_seed(title, covariances[:, i, j], COVARIANCE[i, j])

    # At diagonal covariance, compare absolute centered shocks. For Student-t
    # a shared scale induces positive concordance; independent univariate t
    # innovations would fail this required signal.
    ranks = np.abs(residuals[:, ::32]).reshape(-1, 2)
    kwargs = {"alternative": "two-sided" if family == "gaussian" else "greater"}
    tau = stats.kendalltau(ranks[:, 0], ranks[:, 1], method="asymptotic", **kwargs)
    yield check_record(f"{family}-asset Kendall shared scale", tau.statistic, tau.pvalue, sample_count=len(ranks), **kwargs)


def holm(records):
    running = 0.0
    for i, entry in enumerate(sorted(records, key=lambda test: test["p_value"])):
        running = max(running, (len(records) - i) * entry["p_value"])
        entry["holm_p_value"] = min(1.0, running)
        entry["reject_null"] = entry["holm_p_value"] < FAMILY_ALPHA


def main(samples, output):
    ad_reference = ad_null(SEEDS * (SCENARIOS // 256))
    ordinary = [
        entry
        for family in ("gaussian", "student_t")
        for pathway in ("scalar", "asset")
        for entry in score_losses(samples, family, pathway, ad_reference)
    ]
    shared_scale = []
    for family in ("gaussian", "student_t"):
        for entry in score_shocks(samples, family):
            if entry.get("alternative") == "greater":
                shared_scale.append(entry)
                continue
            ordinary.append(entry)
    # The Student-t shared-scale check reverses the acceptance direction: its
    # null is independence. Include it in Holm, then require rejection.
    records = ordinary + shared_scale
    holm(records)
    for entry in ordinary:
        entry["passed"] = not entry["reject_null"]
    for entry in shared_scale:
        entry["passed"] = entry["reject_null"] and entry["statistic"] > 0
    passed = all(entry["passed"] for entry in records)
    report = {
        "passed": passed,
        "family_alpha": FAMILY_ALPHA,
        "first_seed": FIRST_SEED,
        "seed_count": SEEDS,
        "scenarios_per_seed": SCENARIOS,
        "anderson_darling_null_seed": AD_SEED,
        "scipy_version": scipy.__version__,
        "checks": records,
    }
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    print(f"Tier B {'PASS' if passed else 'FAIL'} | {len(records)} Holm-adjusted tests | {output}")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]), Path(sys.argv[2])))
