"""Assert release CLI contracts through actual subprocesses."""

import csv
import json
import math
from pathlib import Path
import subprocess
import tempfile

from jsonschema import Draft202012Validator, FormatChecker
import numpy as np
from scipy.special import ndtri

from reference.python.oracle.exact import decimal_accounting, fraction_empirical_tail, fraction_moments


def schema(name):
    return Draft202012Validator(
        json.loads(Path(f"docs/schemas/{name}-v1.json").read_text()),
        format_checker=FormatChecker(),
    )


def cli(command, *args, code=0):
    result = subprocess.run(
        ["target/release/riskkernel", command, "--case", "datasets/demo", "--no-diagnostics", *args],
        capture_output=True,
        check=False,
    )
    assert result.returncode == code, (command, args, result.returncode, result.stderr)
    if code:
        assert not result.stdout and result.stderr, result
        if code != 2:
            detail = json.loads(result.stderr.splitlines()[-1])
            schema("error").validate(detail)
            assert detail["error"]["exit_code"] == code
    return result.stdout


def run():
    for name, file in (("portfolio", "portfolio"), ("market-manifest", "market_manifest")):
        schema(name).validate(json.loads(Path(f"datasets/demo/{file}.json").read_text()))

    validator = schema("output")
    for command in ("validate", "exposure", "risk", "what-if", "replay", "reconcile", "simulate"):
        output = cli(command)
        assert output == cli(command)
        validator.validate(json.loads(output))

    exp = json.loads(cli("exposure"))["results"]
    assert exp["dollars"] == {"long": 100, "short": 50, "gross": 150, "net": 50}
    assert exp["nav_fractions"] == {"long": 0.1, "short": 0.05, "gross": 0.15, "net": 0.05}
    exact = decimal_accounting("1000", {"A": "10", "B": "10"}, {"A": "10", "B": "-5"}, cash="950")[0]
    assert exp["cash"] == float(exact.cash)
    assert exp["dollars"] == {k: float(getattr(exact, k)) for k in ("long", "short", "gross", "net")}
    assert [x["dollars"] for x in exp["positions"]] == [100, -50]

    with Path("datasets/demo/returns.csv").open() as file:
        rows = list(csv.DictReader(file))
    r = np.array([float(row["return"]) for row in rows]).reshape(-1, 2)
    x = np.array([100, -50])
    loss = -(r @ x)
    _, covariance = fraction_moments([tuple(row["return"] for row in rows[i:i + 2]) for i in range(0, len(rows), 2)])
    variance = float(sum(int(x[i]) * covariance[i][j] * int(x[j]) for i in range(2) for j in range(2)))
    assert math.isclose(variance, loss.var(ddof=1), rel_tol=1e-14)
    for representation in ("dense", "data"):
        details = json.loads(cli("risk", "--representation", representation))["results"]
        assert math.isclose(details["variance"], variance, rel_tol=1e-10)
        assert math.isclose(details["tail"][0]["var"], loss.mean() + math.sqrt(variance) * ndtri(0.99), rel_tol=1e-10)
        assert math.isclose(sum(item["dollars"] for item in details["contributions"].values()), math.sqrt(variance), rel_tol=1e-10)
    history = json.loads(cli("risk", "--method", "historical"))["results"]["tail"][0]
    assert history["var"] == history["es"]
    assert math.isclose(history["var"], max(loss), rel_tol=1e-12)
    assert history["thin_tail"]

    analysis = json.loads(cli("what-if"))["results"]
    exact_after = decimal_accounting(
        "1000", {"A": "10", "B": "10"}, {"A": "10", "B": "-5"},
        [("trade", "A", "1", "9", "0.25"), ("trade", "B", "-1", "10", "0")], cash="950",
    )[-1]
    assert analysis["after_nav"] == float(exact_after.nav)
    assert analysis["after"]["exposure"]["cash"] == float(exact_after.cash)
    assert analysis["before"]["exposure"] == exp

    replay = json.loads(cli("reconcile", "--model-update", "rolling", "--verify-every", "1", "--rebuild-every", "2"))
    assert replay["results"]["status"] == "complete"
    assert replay["results"]["accepted"] == replay["results"]["checkpoint_count"] == 5
    assert replay["metadata"]["model_revision"] == 3
    assert replay["metadata"]["history_end"] == "2026-07-01"
    assert replay["metadata"]["nav"] == 1000.75
    stream = [json.loads(line) for line in cli("replay", "--output-mode", "jsonl").splitlines()]
    assert [row["sequence"] for row in stream[:-1]] == [1, 2, 3, 4, 5]
    assert stream[-1]["status"] == "complete"
    validator.validate(stream[-1]["summary"])
    for row in stream:
        schema("replay-jsonl").validate(row)

    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory)
        invalid = path / "invalid.csv"
        for contents in (
            "instrument_id,quantity,mark_price\nA,NaN,1\n",
            "instrument_id,quantity,mark_price,mark_price\nA,1,1,1\n",
            "instrument_id,quantity,mark_price\nA,1,0\n",
            'instrument_id,quantity,mark_price,ticker\nA,0,10,"bad"x\n',
            'instrument_id,quantity,mark_price,ticker\nA,0,10,"unterminated',

        ):
            invalid.write_text(contents)
            cli("exposure", "--holdings", str(invalid), code=3)
        invalid.write_text('instrument_id,quantity,mark_price,ticker\nA,0,10,"line 1\nline ""2"""\n')
        cash_account = path / "cash-account.json"
        cash_account.write_text('{"schema_version":"1","base_currency":"USD","as_of":"2026-06-30","nav":1000,"cash":1000}')
        populated = json.loads(cli("exposure", "--holdings", str(invalid), "--portfolio", str(cash_account)))
        assert populated["results"]["positions"][0]["ticker"] == 'line 1\nline "2"'
        cash_only = json.loads(cli("risk", "--holdings", str(invalid), "--portfolio", str(cash_account)))
        assert cash_only["results"]["nav_volatility"] is None
        assert cash_only["null_reasons"]["results.nav_volatility"] == "cash_only"
        cancellation = path / "cancellation.csv"
        cancellation.write_text("instrument_id,quantity,mark_price\nA,10000000000000000,1\nB,-10000000000000000,1\nC,1,1\n")
        tiny_nav = path / "tiny-nav.json"
        tiny_nav.write_text('{"schema_version":"1","base_currency":"USD","as_of":"2026-06-30","nav":1,"cash":0}')
        exp_cancelled = json.loads(cli("exposure", "--holdings", str(cancellation), "--portfolio", str(tiny_nav)))
        assert exp_cancelled["metadata"]["nav"] == exp_cancelled["results"]["dollars"]["net"] == 1
        cli("risk", "--confidence", "0.99991", code=3)
        cli("exposure", "--holdings", str(path / "missing.csv"), code=5)
        output = path / "output.json"
        assert cli("exposure", "--output", str(output)) == b""
        validator.validate(json.loads(output.read_text()))
        cli("exposure", "--output", str(output), code=5)
        cli("exposure", "--output", str(output), "--force")
        result = path / "sim.json"
        raw = path / "losses.f64"
        cli("simulate", "--memory-budget-mib", "0", "--output", str(result), "--export-losses", str(raw), code=7)
        assert not result.exists() and not raw.exists()
        cli("simulate", "--model", "student-t", "--df", "2", code=3)
        cli("simulate", "--scenarios", "0", code=3)
        choices = ("--scenarios", "4096", "--seed", "25", "--model", "student-t", "--engine", "asset", "--backend", "portable")
        simulated = json.loads(cli("simulate", *choices, "--export-losses", str(raw)))
        validator.validate(simulated)
        sorted_losses = np.sort(np.fromfile(raw, dtype="<f8"))
        exact_var, exact_es = fraction_empirical_tail(sorted_losses.tolist(), "0.99")
        tail = simulated["results"]["tail"][0]
        assert tail["var"] == float(exact_var)
        assert math.isclose(tail["es"], float(exact_es), rel_tol=1e-12)
        raw_other = path / "other.f64"
        cli("simulate", *choices, "--threads", "2", "--batch-size", "79", "--export-losses", str(raw_other))
        assert raw.read_bytes() == raw_other.read_bytes()
        bad_events = path / "events.csv"
        content = Path("datasets/demo/events.csv").read_text().replace("2,2026-06-30,mark,B,,,,11,,", "2,2026-06-30,mark,B,,10,,11,,")
        bad_events.write_text(content)
        cli("replay", "--events", str(bad_events), code=3)
        partial = path / "partial.jsonl"
        cli("replay", "--events", str(bad_events), "--output-mode", "jsonl", "--output", str(partial), code=3)
        assert [json.loads(line)["status"] for line in partial.read_text().splitlines()] == ["committed"]
        skipped = json.loads(cli("replay", "--events", str(bad_events), "--on-invalid-event", "skip"))
        assert skipped["results"]["accepted"] == 4
        assert skipped["results"]["rejected"] == 1
        far_future = path / "future.json"
        far_future.write_text(Path("datasets/demo/portfolio.json").read_text().replace("2026-06-30", "2026-06-29"))
        cli("risk", "--portfolio", str(far_future), code=3)


if __name__ == "__main__":
    run()
    print("CLI smoke contracts passed")
