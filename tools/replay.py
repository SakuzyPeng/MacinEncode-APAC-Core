#!/usr/bin/env python3
"""Verify byte-for-byte output of another build against qualification JSON files."""
import argparse
import json
from pathlib import Path
import tempfile

from corpus import add_executables, check, digest, read_program, records, run, run_cli, write_caf
from qualify import fingerprint, synthetic
from tail_validation import varying_sweeps


def replay(args, path):
    reference = json.loads(path.read_text())
    check(reference["passed"] and fingerprint() == reference["method"], "wrong or failed reference")
    split = reference.get("split")
    if reference.get("programs"):
        check(args.sources is not None, "programs require a local source manifest")
        recording = {item["id"]: item for item in records(args.sources, split)}
    matches = 0
    for number, row in enumerate(reference["results"], 1):
        n, rate = row["channels"], row["rate"]
        if "tail" in row:
            x = varying_sweeps(rate, n, row["tail"])
        elif row["kind"] == "program":
            x = read_program(recording[row["id"]], args.mapac)
        else:
            x, _ = synthetic(rate, n, row["kind"], split)
        check(digest(x.astype("<f4", copy=False).tobytes()) == row["input_sha256"],
              f"different input in case {number}")
        with tempfile.TemporaryDirectory(prefix="apac-compare-") as tmp:
            source = Path(tmp)/"source.caf"
            output = Path(tmp)/"result.caf"
            write_caf(source, x, rate)
            run([args.encoder, source, "-o", output])
            check(digest(output.read_bytes()) == row["output_sha256"],
                  f"different output in case {number}")
            matches += 1
    check(matches == reference["cases"] and matches > 0, "missing rows")
    return dict(reference_encoder=reference["encoder"], cases=matches, sha256=digest(path.read_bytes()))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    p.add_argument("--sources", type=Path)
    p.add_argument("reports", type=Path, nargs="+")
    args = p.parse_args()
    encoder = digest(args.encoder.read_bytes())
    result = [replay(args, path) for path in args.reports]
    check(encoder == digest(args.encoder.read_bytes()), "binary changed")
    print(json.dumps(dict(encoder=encoder, matches=sum(r["cases"] for r in result), reports=result), indent=2))


if __name__ == "__main__":
    run_cli(main)
