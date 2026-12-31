#!/usr/bin/env python3
"""Independent, phase-varied partial hops under the frozen sweep criteria."""
import argparse
import json
from pathlib import Path
import tempfile

import numpy as np

from corpus import FAMILIES, RATES, add_executables, check, digest, run_cli
from qualify import ROOT, evaluate, fingerprint


def varying_sweeps(rate, channels, tail):
    # Independent of the linear ramps and initial phase used by qualify.py.
    rng = np.random.default_rng(312067+13*rate+2053*channels+tail)
    size = 13*1024+tail
    t = (np.arange(size, dtype=np.float64)-(size-1))/rate
    out = np.empty((size, channels), dtype="<f4")
    for j in range(channels):
        hi = rng.uniform(14000., min(rate*0.46, 20000.))
        lo = rng.uniform(42., 310.)
        phase = rng.uniform(0.041, 0.12) * (-1 if j%2 else 1)
        # Sweep down to a shallow zero crossing at the very end.
        k = (hi-lo)/(-t[0])
        out[:, j] = rng.uniform(0.14, 0.35)*np.sin(2*np.pi*t*(lo-0.5*k*t)+phase)
    return out


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    p.add_argument("--out", type=Path, required=True)
    p.set_defaults(rust_only=False)
    args = p.parse_args()
    limits = json.loads((ROOT/"thresholds.json").read_text())
    report = dict(encoder=digest(args.encoder.read_bytes()), mapac=digest(args.mapac.read_bytes()),
                  method=fingerprint(), generator=digest(Path(__file__).read_bytes()), results=[])
    with args.out.open("x") as output:
        for rate in RATES:
            for n in FAMILIES:
                for tail in (1, 2, 3, 5, 11, 37, 241, 449, 715, 1023):
                    case = dict(id=f"edge-{rate}-{n}-{tail}", rate=rate, kind="sweep",
                                origin="generated", tail=tail)
                    x = varying_sweeps(rate, n, tail)
                    with tempfile.TemporaryDirectory(prefix="apac-tail-") as tmp:
                        data = evaluate(args, case, x, None, limits, Path(tmp))
                    if data["failures"]:
                        print(case["id"], data["failures"], flush=True)
                    report["results"].append(data)
        check(fingerprint() == report["method"] and digest(args.encoder.read_bytes()) == report["encoder"]
              and digest(args.mapac.read_bytes()) == report["mapac"]
              and digest(Path(__file__).read_bytes()) == report["generator"], "input changed during run")
        errors = sum(bool(row["failures"]) for row in report["results"])
        report.update(passed=errors == 0, failures=errors, cases=len(report["results"]))
        json.dump(report, output, separators=(",", ":"), allow_nan=False)
        output.write("\n")
        print("cases", report["cases"], "failed", errors)
        return int(errors != 0)


if __name__ == "__main__":
    run_cli(main)
