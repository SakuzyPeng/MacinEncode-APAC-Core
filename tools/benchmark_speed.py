"""Alternate two CLI builds on the same complete, unmodified 48 kHz inputs."""

import argparse
import hashlib
import json
from pathlib import Path
import re
from statistics import median
import tempfile
import time

from corpus import _invoke, add_executables, check, digest, private_report, records, run_cli
from qualify_rate import source

# Same points for both builds. Never time decoding, file hashing or scoring.
POINTS = {2: 256000, 6: 768000, 12: 1536000, 24: 4096000}


def timed(encoder, src, dest, bps, pre, expected):
    args = [encoder, src, "-o", dest, "--bitrate", str(bps)]
    if pre:
        args.append("--preroll")
    start = time.monotonic_ns()
    p = _invoke(args, timed=True)
    elapsed = (time.monotonic_ns() - start) / 1.0e9
    row = json.loads(p.stdout)["output"]
    check(
        row["valid_frames"] == expected
        and row["bitrate"]["passes"] == 2
        and row["bitrate"]["met_target"]
        and row["preroll"]["enabled"] is pre
        and not row.get("fast_start", False),
        "invalid speed sample",
    )
    rss = re.search(rb"(\d+)\s+maximum resident set size", p.stderr)
    check(rss is not None, "missing macOS memory counters")
    with dest.open("rb") as f:
        file_hash = hashlib.file_digest(f, "sha256").hexdigest()
    dest.unlink()
    return dict(seconds=elapsed, rss=int(rss[1]), payload=row["payload_bytes"], file=file_hash)


def compare(args, row, root):
    frames, ref = source(args, row, root / "in.caf")
    for pre in (False, True):
        bps = POINTS[row["channels"]]
        samples = [[], []]
        for turn in range(args.rounds):
            for idx in (turn % 2, 1 - turn % 2):
                encoder = (args.baseline, args.encoder)[idx]
                samples[idx].append(timed(encoder, ref[0], root / "out.m4a", bps, pre, frames))
        check(all(len({s["file"] for s in runs}) == 1 for runs in samples), "nonrepeatable output")
        old, new = [median(r["seconds"] for r in runs) for runs in samples]
        yield dict(
            id=row["id"],
            channels=row["channels"],
            bps=bps,
            preroll=pre,
            frames=frames,
            old=old,
            new=new,
            speedup=old / new,
            samples=samples,
        )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    p.add_argument("--baseline", type=Path, required=True)
    p.add_argument("--sources", type=Path, required=True)
    p.add_argument("--ids", nargs=4, required=True)
    p.add_argument("--rounds", type=int, default=4)
    p.add_argument("--scratch", type=Path)
    p.add_argument("--out", type=Path, required=True)
    args = p.parse_args()
    args.baseline = args.baseline.resolve(strict=True)
    check(args.rounds >= 4, "need at least four repetitions per build")
    rows = [r for r in records(args.sources, "holdout") if r["id"] in args.ids]
    check(
        len(rows) == 4
        and {r["channels"] for r in rows} == POINTS.keys()
        and all(r["rate"] == 48000 for r in rows),
        "need one matching input per layout",
    )
    files = [args.baseline, args.encoder, args.mapac]
    builds = [digest(f.read_bytes()) for f in files]
    with private_report(args.out) as out:
        print(json.dumps(dict(builds=builds, rounds=args.rounds)), file=out, flush=True)
        gains = []
        for r in rows:
            with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
                for result in compare(args, r, Path(tmp)):
                    print(json.dumps(result), file=out, flush=True)
                    gains.append(result["speedup"])
                    print(result["channels"], result["preroll"], round(gains[-1], 3), flush=True)
        check(builds == [digest(f.read_bytes()) for f in files], "changed binaries")
        passed = median(gains) >= 1.5
        print(
            json.dumps(
                dict(complete=True, median=median(gains), minimum=min(gains), passed=passed)
            ),
            file=out,
        )
    return int(not passed)


if __name__ == "__main__":
    run_cli(main)
