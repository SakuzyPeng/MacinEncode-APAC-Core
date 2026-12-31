#!/usr/bin/env python3
"""Export aggregate qualification results without copying private report fields."""
import argparse
import io
import json
from pathlib import Path
import tarfile
import rate_policy

from corpus import FAMILIES, RATES, check, digest, run_cli


def quality_totals(report):
    rows = report["results"]
    check(isinstance(rows, list) and rows and all(isinstance(r["failures"], list) for r in rows),
          "incomplete quality report")
    failures = sum(bool(r["failures"]) for r in rows)
    check(report["cases"] == len(rows) and report["failures"] == failures
          and report["passed"] is (failures == 0), "inconsistent quality totals")
    return dict(cases=len(rows), passes=len(rows) - failures,
                programmes=sum(r["kind"] == "program" for r in rows))


def rate_totals(report, policy_path=rate_policy.DEFAULT):
    policy = rate_policy.load(policy_path)
    check(report.get('profile', 'discrete-target-v1') == policy['profile'], "rate profile mismatch")
    candidates = policy["bps"]
    recommendations = []
    cases = failed = 0
    for group in report["recommendations"]:
        rate, channels = group["rate"], group["channels"]
        check(type(rate) is int and rate in RATES and type(channels) is int and channels in FAMILIES,
              "unknown rate or layout")
        points = group["points"]
        check([p["bps"] for p in points] == candidates[str(channels)], "unexpected target points")
        for point in points:
            check(type(point["cases"]) is int and point["cases"] > 0 and isinstance(point["failed"], list)
                  and 0 <= len(point["failed"]) <= point["cases"], "invalid point totals")
            cases += point["cases"]
            failed += len(point["failed"])
        common = next((p["bps"] for p in points if not p["failed"]), None)
        check(common == group["lowest_common_bps"], "inconsistent recommendation")
        recommendations.append(dict(rate=rate, channels=channels, lowest_common_bps=common))
    check(cases > 0 and cases == report["cases"] and cases - failed == report["passes"],
          "inconsistent rate totals")
    return dict(cases=cases, passes=cases - failed, recommendations=recommendations)


def publish(directory, dest, policy_path=rate_policy.DEFAULT, require_rates=False):
    # Only fixed names and derived numeric fields enter the archive. Never
    # copy a report, its digest, or the input file's tar metadata.
    result = {"schema": 1}
    for key in ("dev", "holdout", "edges"):
        result[key] = quality_totals(json.loads((directory / (key + ".json")).read_bytes()))
    rates = directory / "rate-summary.json"
    check(not require_rates or rates.is_file(), "missing target qualification")
    if rates.is_file():
        result["target"] = rate_totals(json.loads(rates.read_bytes()), policy_path)
    data = (json.dumps(result, indent=2, allow_nan=False) + "\n").encode()
    checksum = f"{digest(data)}  summary.json\n".encode()
    with tarfile.open(dest, "x:xz") as archive:
        for name, body in [("summary.json", data), ("SHA256SUMS", checksum)]:
            member = tarfile.TarInfo(name)
            member.size = len(body)
            archive.addfile(member, io.BytesIO(body))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reports", type=Path, required=True, help="local report directory")
    parser.add_argument("--out", type=Path, required=True, help="new public .tar.xz archive")
    rate_policy.add_policy(parser)
    parser.add_argument('--require-rates', action='store_true')
    args = parser.parse_args()
    publish(args.reports, args.out, args.policy, args.require_rates)


if __name__ == "__main__":
    run_cli(main)
