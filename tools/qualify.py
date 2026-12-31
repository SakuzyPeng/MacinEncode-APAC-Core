#!/usr/bin/env python3
"""Evaluate the *built* CLI through independent decoders, offline.

A development run calibrates the limits. Only holdout runs with both decoders
and a separate real-media list count as full qualification.
"""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import tempfile

import numpy as np

from corpus import (FAMILIES, RATES, add_executables, check, decode, digest,
                    private_report, read_program, records, run, run_cli, write_caf)
from metrics import negative_controls, score

ROOT = Path(__file__).resolve().parent


def synthetic(rate, channels, kind, split):
    """Distinct, deterministic validation inputs, with no phase/time matching."""
    hold = split == "holdout"
    seed = (81731 if hold else 4187) + channels + rate
    rng = np.random.default_rng(seed)
    count = (18419 if hold else 14853) + channels
    t = np.arange(count)/rate
    x = np.zeros((count, channels), dtype="<f4")
    pulses = [] if kind == "pulse" else None
    for ch in range(channels):
        f = (301 if hold else 517) + (183 if hold else 119)*ch
        if (channels in [6, 8, 12, 16] and ch == 3) or (channels == 24 and ch in [3, 9]):
            f = (33 if hold else 24) + ch*7
        if kind == "pulse":
            pulse = (7168 if hold else 5120) + [0, -1, 1, 127, 447, 512, 575, 900][ch%8]
            x[pulse, ch] = (-1)**ch * (0.84 if hold else 0.72)
            pulses.append(pulse)
        elif kind == "sweep":
            start, stop = (155, 19921) if hold else (45, 18153)
            if ch % 2:
                start, stop = stop, start
            x[:, ch] = 0.22*np.sin(2*np.pi*t*(start+(stop-start)*t/(2*t[-1])))
        elif kind == "noise":
            x[:, ch] = rng.uniform(-0.28, 0.28, count)
        elif kind in ("weak", "over", "tone"):
            amp = {"tone": 0.31, "over": 1.25, "weak": 0.00008}[kind]
            x[:, ch] = amp*np.sin(2*np.pi*f*t)
        elif kind == "transient":
            # Four broadband attacks interrupt a low-level, continuous tone.
            x[:, ch] = 0.00025*np.sin(2*np.pi*f*t)
            for n in [1, 4, 8, 12]:
                pos = n*1024 + int(rng.integers(-22, 23))
                x[pos:pos+420, ch] += rng.uniform(-0.7, 0.7, 420)*np.exp(-np.arange(420)/80.)
        else:
            check(kind == "silence", "unknown signal")
    return x, pulses


def cases(split, sources, mapac):
    for rate in RATES:
        for n in FAMILIES:
            for kind in ["tone", "pulse", "silence", "weak", "over", "sweep", "transient", "noise"]:
                x, pulses = synthetic(rate, n, kind, split)
                yield dict(id=f"{kind}-{rate}-{n}", rate=rate, kind=kind, origin="generated"), x, pulses
    for r in sources:
        x = read_program(r, mapac)
        yield dict(id=r["id"], rate=r["rate"], kind="program", origin=r["kind"], start=r["start"]), x, None


def evaluate(args, case, x, pulses, limits, directory):
    rate = case["rate"]
    n = x.shape[1]
    src = directory / "source.caf"
    dst = directory / "encoded.caf"
    write_caf(src, x, rate)
    rep = json.loads(run([args.encoder, src, "-o", dst]))
    out = rep["output"]
    check(rep["complete"] and rep["channels"] == n and rep["sample_rate"] == rate, "bad encoder format")
    check(out["valid_frames"] == len(x) and out["file_bytes"] == dst.stat().st_size, "encoder size mismatch")
    check(out["priming_frames"] + out["remainder_frames"] + len(x) == 1024*out["packets"], "bad trim")
    check(out["source_channel_indices"] == list(range(n)), "CAF order changed")
    check(np.float32(rep["input"]["peak"]) == np.max(np.abs(x)), "input gain changed")
    counts = out["window_counts"]
    check(sum(counts.values()) == n*out["packets"], "inconsistent channel window counters")
    check(abs(out["average_payload_bps"]-out["payload_bytes"]*8*rate/len(x)) < 1e-5, "bitrate mismatch")
    data = dict(**case, channels=n, frames=len(x), input_sha256=digest(x.astype("<f4", copy=False).tobytes()),
                output_sha256=digest(dst.read_bytes()), payload_bytes=out["payload_bytes"],
                max_packet=out["max_packet_bytes"], bps=out["average_payload_bps"],
                packets=out["packets"], windows=counts, failures=[],
                priming=out["priming_frames"], remainder=out["remainder_frames"], file_bytes=out["file_bytes"])
    rust = decode(args.mapac, dst, directory/"rust", rate, n, len(x), trim_check=True)
    data["rust"] = score(x, rust, rate, case["kind"], limits, pulses)
    data["failures"].extend("rust "+msg for msg in data["rust"]["failures"])
    if not args.rust_only:
        native = decode(args.mapac, dst, directory/"apple", rate, n, len(x), native=True, trim_check=True)
        data["apple"] = score(x, native, rate, case["kind"], limits, pulses)
        data["failures"].extend("apple "+msg for msg in data["apple"]["failures"])
        d = np.abs(native.astype(np.float64)-rust)
        bad = d > limits["decoder_absolute"] + limits["decoder_relative"] * np.abs(native.astype(np.float64))
        data["decoder_max_abs"] = float(np.max(d))
        data["decoder_mismatches"] = int(np.count_nonzero(bad))
        if data["decoder_mismatches"]:
            data["failures"].append("decoder difference")
            data["first_decoder_mismatch"] = list(map(int, np.unravel_index(np.argmax(bad), bad.shape)))
    return data


def fingerprint():
    h = hashlib.sha256()
    for file in ("corpus.py", "metrics.py", "qualify.py", "thresholds.json"):
        h.update((ROOT / file).read_bytes())
    return h.hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    p.add_argument("--split", required=True, choices=["dev", "holdout"])
    p.add_argument("--sources", type=Path, help="private local JSON, never uploaded")
    p.add_argument("--out", type=Path, required=True, help="new report JSON")
    p.add_argument("--rust-only", action="store_true", help="diagnostic only, skips Apple decode")
    args = p.parse_args()
    check(not args.out.exists(), "report path already exists")
    sources = records(args.sources, args.split) if args.sources else []
    if args.split == "holdout":
        check(sources and not args.rust_only, "formal runs require both decoders and program material")
    limits = json.loads((ROOT / "thresholds.json").read_text())
    report = dict(schema=1, profile=limits["profile"], split=args.split, machine=platform.machine(),
                  python=platform.python_version(), numpy=np.__version__,
                  mapac_version=run([args.mapac, "--version"]).decode().strip(),
                  encoder_version=run([args.encoder, "--version"]).decode().strip(),
                  operating_system=platform.system(), macos=platform.mac_ver()[0],
                  encoder=digest(args.encoder.read_bytes()), mapac=digest(args.mapac.read_bytes()),
                  method=fingerprint(), negative_controls=negative_controls(limits), results=[])
    with private_report(args.out) as sink:
        for case, x, pulses in cases(args.split, sources, args.mapac):
            with tempfile.TemporaryDirectory(prefix="apac-test-") as section:
                data = evaluate(args, case, x, pulses, limits, Path(section))
            report["results"].append(data)
            if data["failures"] or data["kind"] == "program":
                label = f"case {len(report['results'])}" if data["kind"] == "program" else data["id"]
                print(label, data["rust"]["snr_db"], round(data["bps"]), data["failures"][:5], flush=True)
        check(fingerprint() == report["method"] and digest(args.encoder.read_bytes()) == report["encoder"]
              and digest(args.mapac.read_bytes()) == report["mapac"], "inputs changed during the run")
        errors = sum(bool(r["failures"]) for r in report["results"])
        report.update(passed=errors == 0, failures=errors, cases=len(report["results"]),
                      synthetic=len(report["results"])-len(sources), programs=len(sources),
                      native=not args.rust_only)
        json.dump(report, sink, separators=(",", ":"), allow_nan=False)
        sink.write("\n")
        print("cases", report["cases"], "failed", errors)
        return int(errors != 0)


if __name__ == "__main__":
    run_cli(main)
