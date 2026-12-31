"""Create private blind trials from matched, previously qualified file encodes."""

import argparse
import base64
from collections import defaultdict
import hashlib
import json
import os
from pathlib import Path
import secrets
import tempfile
import zipfile

import numpy as np

from corpus import (
    add_executables,
    check,
    decode,
    digest,
    private_report,
    records,
    run,
    run_cli,
    write_caf,
)
from qualify_rate import ROOT, source
from verify_container import inspect

# APAC labels, in speaker order. Positive SOFA azimuth is to the left.
DIRECTIONS = {
    6: [(30, 0), (-30, 0), (0, 0), (0, 0), (110, 0), (-110, 0)],
    12: [
        (30, 0),
        (-30, 0),
        (0, 0),
        (0, 0),
        (90, 0),
        (-90, 0),
        (135, 0),
        (-135, 0),
        (45, 45),
        (-45, 45),
        (135, 45),
        (-135, 45),
    ],
}


def cartesian(angles):
    az, el = np.deg2rad(np.asarray(angles)).T
    return np.column_stack([np.cos(el) * np.cos(az), np.cos(el) * np.sin(az), np.sin(el)])


def filters(path, n):
    import h5py

    with h5py.File(path, "r") as h:
        pos = h["SourcePosition"]
        check(
            h.attrs["SOFAConventions"] == b"SimpleFreeFieldHRIR"
            and pos.attrs["Type"] == b"spherical"
            and pos.attrs["Units"].startswith(b"degree")
            and np.all(h["Data.SamplingRate"][:] == 48000)
            and not np.any(h["Data.Delay"][:])
            and h["Data.IR"].shape[1] == 2
            and h["ReceiverPosition"][0, 1, 0] > 0 > h["ReceiverPosition"][1, 1, 0]
            and np.allclose(h["ListenerView"][:], [1, 0, 0])
            and np.allclose(h["ListenerUp"][:], [0, 0, 1]),
            "unsupported HRIR convention",
        )
        sim = cartesian(DIRECTIONS[n]) @ cartesian(pos[:, :2]).T
        indices = sim.argmax(axis=1)
        check(np.all(sim.max(axis=1) > 0.99), "missing HRIR directions")
        ir = np.stack([h["Data.IR"][int(i)] for i in indices])
        check(np.isfinite(ir).all(), "invalid HRIR")
        return ir, pos[:][indices].tolist()


def render(x, ir):
    if ir is None:
        return x.astype(float)
    from scipy.signal import oaconvolve

    y = np.zeros((len(x), 2))
    for channel, ears in enumerate(ir):
        for ear, h in enumerate(ears):
            y[:, ear] += oaconvolve(x[:, channel].astype(float), h)[: len(x)]
    return y


def match_reports(directory, encoder, mapac, selected):
    result = {}
    enc_id, dec_id = (digest(p.read_bytes()) for p in (encoder, mapac))
    for path in sorted(directory.glob("*.jsonl")):
        lines = [json.loads(line) for line in path.read_bytes().splitlines()]
        check(lines, "empty report")
        h = lines[0]
        if not selected.intersection(h["ids"]):
            continue
        check(
            h["builds"]["encoder"] == enc_id and h["builds"]["mapac"] == dec_id,
            "report belongs to another build",
        )
        check(
            lines[-1].get("complete") and lines[-1]["cases"] == len(lines) - 2,
            "incomplete qualification",
        )
        for r in lines[1:-1]:
            if r["mode"] == "file" and not r["preroll"]:
                key = r["id"], r["target_bps"]
                check(key not in result, "duplicate trial")
                result[key] = r
    return result


def equal_level(signals):
    # Only listening copies receive a fixed gain per clip. No peak clipping,
    # compressor, temporal alignment or change to the measurement inputs.
    rms = np.array([np.sqrt(np.mean(x * x)) for x in signals])
    check(np.all(rms > 0) and np.isfinite(rms).all(), "silent listening sample")
    gains = rms[0] / rms
    peak = max(np.max(np.abs(s)) * g for s, g in zip(signals, gains))
    gains *= min(1.0, 0.9 / peak)
    return [np.asarray(x * g, dtype="<f4") for x, g in zip(signals, gains)], gains.tolist()


def trial(args, programme, bps, rows, ref, directory, number, archive):
    a, b = rows
    check(
        a["input_sha256"] == b["input_sha256"]
        and a["valid_frames"] == b["valid_frames"]
        and all(r["met"] and not r["decoder_mismatches"] for r in rows)
        and abs(b["payload_bytes"] / a["payload_bytes"] - 1.0) <= 0.001,
        "unmatched trial",
    )
    start, frames = programme["start"], programme["frames"]
    n = programme["channels"]
    check(
        programme["rate"] == 48000
        and n in (2, 6, 12)
        and start + frames <= a["valid_frames"]
        and frames <= 30 * 48000,
        "expected a short 48 kHz listening interval",
    )
    with ref[0].open("rb") as f:
        f.seek(ref[1] + 4 * n * start)
        x = np.fromfile(f, dtype="<f4", count=n * frames).reshape(frames, n)
    samples = [x]
    for enc, r in zip([args.baseline, args.encoder], rows):
        with tempfile.TemporaryDirectory(dir=directory) as tmp:
            coded = Path(tmp) / "coded.m4a"
            run([enc, ref[0], "-o", coded, "--bitrate", str(bps)])
            info = inspect(coded, 48000, n, r["valid_frames"], False)
            check(
                info["packets_sha256"] == r["packets_sha256"], "cannot reproduce measured packets"
            )
            samples.append(
                decode(args.mapac, coded, Path(tmp) / "pcm", 48000, n, frames, start=start)
            )
    order = [0, 1, 2] if secrets.randbelow(2) else [0, 2, 1]
    names = ["R", "A", "B"]
    meta = dict(trial=number, channels=n, bps=bps, frames=frames, token=secrets.token_hex(8))
    if archive:
        for name, i in zip(names, order):
            dst = directory / f"{number}-{name}.caf"
            write_caf(dst, samples[i], 48000)
            archive.write(dst, dst.name)
            dst.unlink()
    ir, directions = (None, None) if n == 2 else filters(args.sofa, n)
    stereo, gains = equal_level([render(x, ir) for x in samples])
    key = dict(
        meta,
        candidate=names[order.index(2)],
        id=programme["id"],
        start=start,
        gains=gains,
        selected_positions=directions,
    )
    meta["audio"] = [base64.b64encode(stereo[i].tobytes()).decode("ascii") for i in order]
    return meta, key


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    for name in [
        "baseline",
        "sources",
        "baseline-reports",
        "candidate-reports",
        "sofa",
        "out",
        "key",
    ]:
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument("--scratch", type=Path)
    p.add_argument("--pair", action="append", required=True, metavar="ID@BPS")
    p.add_argument(
        "--discrete", action="store_true", help="also keep original discrete clips in a private ZIP"
    )
    args = p.parse_args()
    args.baseline = args.baseline.resolve(strict=True)
    for path in [args.out, args.key]:
        check(
            not path.resolve().is_relative_to(ROOT.parent) and not os.path.lexists(path),
            "choose new private destinations outside the repository",
        )
    check(
        not args.key.resolve().is_relative_to(args.out.resolve()),
        "keep key outside the audition folder",
    )
    sources = {r["id"]: r for r in records(args.sources, "holdout")}
    selected = {spec.rsplit("@", 1)[0] for spec in args.pair}
    reports = [
        match_reports(d, e, args.mapac, selected)
        for d, e in [(args.baseline_reports, args.baseline), (args.candidate_reports, args.encoder)]
    ]
    pairs = defaultdict(list)
    for spec in args.pair:
        uid, raw = spec.rsplit("@", 1)
        bps = int(raw)
        check(
            uid in sources and bps not in pairs[uid] and all((uid, bps) in r for r in reports),
            "unknown or repeated trial",
        )
        pairs[uid].append(bps)
    check({sources[uid]["channels"] for uid in pairs} == {2, 6, 12}, "need all three layouts")
    args.out.mkdir(mode=0o700)
    trials, keys = [], []
    with tempfile.TemporaryDirectory(dir=args.out) as stage:
        root = Path(stage)
        archive = (
            zipfile.ZipFile(root / "discrete.zip", "x", zipfile.ZIP_DEFLATED)
            if args.discrete
            else None
        )
        try:
            for uid, points in pairs.items():
                with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
                    entry = sources[uid]
                    directory = Path(tmp)
                    frames, ref = source(args, entry, directory / "source.caf")
                    with ref[0].open("rb") as f:
                        f.seek(ref[1])
                        fingerprint = hashlib.file_digest(f, "sha256").hexdigest()
                    for bps in points:
                        rows = [r[uid, bps] for r in reports]
                        check(
                            frames == rows[0]["valid_frames"]
                            and fingerprint == rows[0]["input_sha256"],
                            "source changed since qualification",
                        )
                        meta, key = trial(
                            args, entry, bps, rows, ref, directory, len(keys) + 1, archive
                        )
                        trials.append(meta)
                        keys.append(key)
        finally:
            if archive:
                archive.close()
        with private_report(args.key) as out:
            json.dump(dict(hrir_sha256=digest(args.sofa.read_bytes()), keys=keys), out, indent=2)
        html = (ROOT / "listening.html").read_text(encoding="utf-8")
        with private_report(root / "listen.html") as out:
            out.write(html.replace("__TRIALS__", json.dumps(trials, separators=(",", ":"))))
        for child in root.iterdir():
            child.rename(args.out / child.name)
    print(len(keys), "private trials prepared")


if __name__ == "__main__":
    run_cli(main)
