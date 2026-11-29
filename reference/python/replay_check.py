"""Independently replay the documented long fixture and compare saved Rust checkpoints."""

import argparse
from fractions import Fraction
import json
from pathlib import Path

import numpy as np


def checkpoints(sequences):
    positions = [Fraction(-3 if asset % 3 == 0 else 1) for asset in range(1000)]
    prices = [Fraction(10 + asset % 30) for asset in range(1000)]
    cash = 1_000_000 - sum(q * p for q, p in zip(positions, prices, strict=True))

    for sequence in range(1, max(sequences) + 1):
        if sequence % 11 == 0:
            cash -= Fraction("1.05")
        else:
            asset = (sequence * 937 % 1000 + sequence // 101) % 1000
            if sequence % 7 == 0:
                prices[asset] = 14 + Fraction(sequence % 41, 3)
            else:
                position_change = Fraction("0.03125" if sequence % 2 == 0 else "-0.05")
                positions[asset] += position_change
                cash -= 17 * position_change + Fraction("0.001")
        if sequence in sequences:
            signed_values = [q * p for q, p in zip(positions, prices, strict=True)]
            long = sum(max(0, value) for value in signed_values)
            short = sum(-min(0, value) for value in signed_values)
            yield sequence, float(cash), np.array(signed_values, dtype=np.float64), {
                "long": float(long), "short": float(short), "gross": float(long + short), "net": float(long - short),
                "nav": float(cash + long - short),
            }


def compare(evidence):
    dates = np.arange(96)[:, None]
    instruments = np.arange(1000)
    returns = (((823 * instruments + 353 * dates + 13 * instruments * dates) % 1009) - 505) / 50000.0
    mean = np.mean(returns, axis=0)
    centered = returns - mean
    rust = {row["after_sequence"]: row for row in [*evidence["checkpoint_state"], evidence["final_state"]]}
    maximum = {}
    for sequence, cash, values, account in checkpoints(rust):
        reference_losses = -np.sum(returns * values, axis=1)
        reference_variance = np.var(reference_losses, ddof=1)
        loss_scale = np.sum(np.abs(returns * values), axis=1)
        variance_scale = np.sum(np.square(np.sum(np.abs(centered * values), axis=1))) / (len(returns) - 1)
        expected = {
            "cash": (cash, abs(cash)),
            "nav": (account["nav"], abs(cash) + account["gross"]),
            "losses": (reference_losses, loss_scale),
            "mean": (np.mean(reference_losses), np.sum(np.abs(mean * values))),
            "variance": (reference_variance, variance_scale),
        }
        observed = rust[sequence]
        abs_dollar = 1e-9 * (abs(cash) + account["gross"])
        for quantity in ("long", "short", "gross", "net"):
            expected[quantity] = (account[quantity], account["gross"])
        for quantity, (reference, scale) in expected.items():
            actual = observed["exposure"].get(quantity) if quantity in observed["exposure"] else observed[quantity]
            errors = np.abs(actual - reference)
            ratio = np.max(errors / (abs_dollar + 1e-10 * scale))
            if ratio > 1 or not np.isfinite(ratio):
                raise AssertionError((sequence, quantity, float(ratio)))
            worst = maximum.setdefault(quantity, {"maximum_absolute": 0.0, "maximum_tolerance_ratio": 0.0})
            worst["maximum_absolute"] = max(worst["maximum_absolute"], float(np.max(errors)))
            worst["maximum_tolerance_ratio"] = max(worst["maximum_tolerance_ratio"], float(ratio))
    return {"passed": True, "assets": 1000, "events": max(rust), "checkpoints": sorted(rust),
            "accounting": "Python Fraction computed on documented inputs", "batch_risk": "NumPy return projection and sample variance",
            "quantities": maximum}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rust_evidence", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    result = compare(json.loads(args.rust_evidence.read_text()))
    args.output.write_text(json.dumps(result, indent=2) + "\n")
