"""Paired, payload-matched Apple APAC measurements. macOS only, local inputs only."""

import argparse
from collections import Counter
import json
import mmap
from pathlib import Path
import platform
import struct
import tempfile

import numpy as np

from corpus import (
    VerificationError,
    add_executables,
    check,
    digest,
    private_report,
    records,
    run,
    run_cli,
    tag,
    write_caf,
)
from qualify_rate import ROOT, decode_file, source
from rate_metrics import stats
from rate_policy import load
from verify_modes import method, program

GRID = {(rate, 2): [128, 192, 256, 320, 512] for rate in (44100, 48000)}
GRID.update(
    {
        (48000, 6): [384, 512, 768, 1024],
        (48000, 12): [768, 1024, 1536, 2048],
        (48000, 16): [1536, 2048, 2816],
        (48000, 24): [2048, 3072, 4096],
    }
)


def packet_table(path, rate, channels, frames):
    """Read Apple's packet table, including its own priming and ancillary chunks."""
    with path.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        check(data[:8] == b"caff\x00\x01\x00\x00", "invalid CAF")
        chunks, at = {}, 8
        while at < len(data):
            check(len(data) - at >= 12, "short chunk header")
            key, size = struct.unpack_from(">4sq", data, at)
            at += 12
            check(0 <= size <= len(data) - at, "invalid chunk size")
            if key in (b"data", b"chan", b"desc", b"pakt"):
                check(key not in chunks, "duplicate required chunk")
                chunks[key] = at, size
            at += size
        check(len(chunks) == 4, "incomplete Apple CAF")
        at, size = chunks[b"desc"]
        check(
            size == 32
            and struct.unpack_from(">d4s5I", data, at) == (rate, b"apac", 0, 0, 1024, channels, 0),
            "changed output format",
        )
        at, size = chunks[b"chan"]
        check(size >= 12 and struct.unpack_from(">I", data, at)[0] == tag(channels), "layout")
        at, size = chunks[b"pakt"]
        check(size >= 24, "short packet table")
        count, valid, pre, tail = struct.unpack_from(">qqii", data, at)
        check(
            valid == frames and min(pre, tail) >= 0 and pre + valid + tail == count * 1024,
            "bad valid interval",
        )
        first, length = chunks[b"data"]
        pos, end = first + 4, first + length
        sizes, refreshes, value = [], 0, 0
        for byte in data[at + 24 : at + size]:
            value = value * 128 + (byte & 127)
            check(value <= 16 << 20, "oversized packet")
            if byte < 128:
                check(0 < value <= end - pos and len(sizes) < count, "bad packet")
                refreshes += int(data[pos] >> 6 == 2)
                sizes.append(value)
                pos += value
                value = 0
        check(
            len(sizes) == count and pos == end and count and data[at + size - 1] < 128,
            "packet table and data disagree",
        )
        return dict(
            packets=count,
            valid_frames=valid,
            priming_frames=pre,
            remainder_frames=tail,
            payload_bytes=length - 4,
            refreshes=refreshes,
            actual_bps=8 * (length - 4) * rate / frames,
            max_packet_bytes=max(sizes),
            p50_bytes=float(np.percentile(sizes, 50)),
            p95_bytes=float(np.percentile(sizes, 95)),
        )


def usage(mapac, path, packets, root):
    """Bound diagnostic JSON size by discarding each short packet bundle after parsing."""
    blocks, groups, totals = Counter(), Counter(), Counter()
    for start in range(0, packets, 8):
        count = min(8, packets - start)
        with tempfile.TemporaryDirectory(dir=root) as folder:
            bundle, report = Path(folder) / "dump", Path(folder) / "parse.jsonl"
            run(
                [
                    mapac,
                    "dump",
                    path,
                    "--start-packet",
                    str(start),
                    "--packets",
                    str(count),
                    "--with-preroll",
                    "--out",
                    bundle,
                ]
            )
            run(
                [
                    mapac,
                    "parse-packets",
                    bundle,
                    "--depth",
                    "channels",
                    "--start-packet",
                    str(start),
                    "--packets",
                    str(count),
                    "--output",
                    report,
                ]
            )
            with report.open() as f:
                for line in f:
                    row = json.loads(line)
                    check(
                        row["status"] == "complete" and row["packet_index"] == totals["parsed"],
                        "incomplete channel parse",
                    )
                    totals["parsed"] += 1
                    for element in row["report"]["elements"]:
                        if not element["present"]:
                            continue
                        if len(element["channels"]) == 2:
                            totals["pairs"] += 1
                            cac = element.get("cac") or {}
                            totals["cac_pairs"] += int(
                                any(any(g) for g in cac.get("gain_indices", []))
                            )
                        for ch in element["channels"]:
                            ics = ch["ics"]
                            blocks[ics["block_type"]] += 1
                            if ics["block_type"] == 2:
                                groups[len(ics["window_groups"])] += 1
                        for ch in element.get("tns") or []:
                            totals["tns_channels"] += int(ch["present"])
    check(totals["parsed"] == packets, "missing parsed packets")
    return dict(totals, blocks=dict(blocks), short_groups=dict(groups))


def score(args, path, reference, rate, channels, frames, directory):
    row = packet_table(path, rate, channels, frames)
    with tempfile.TemporaryDirectory(dir=directory) as tmp:
        root = Path(tmp)
        decoders = [
            decode_file(args.mapac, path, root / name, rate, channels, frames, name)
            for name in ("decode-sq", "decode")
        ]
        row.update(
            stats(
                reference,
                *decoders,
                rate,
                frames,
                channels,
                json.loads((ROOT / "thresholds.json").read_bytes()),
                load()["quality"],
            )
        )
        if args.inspect_packets:
            try:
                row["usage"] = usage(
                    args.mapac, path, min(row["packets"], args.inspect_packets), root
                )
            except VerificationError as error:
                row["usage_error"] = str(error)
    return row


def measure(args, entry, out):
    n, rate = entry["channels"], entry["rate"]
    with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
        root = Path(tmp)
        src = root / "source.caf"
        if entry["kind"] == "synthetic":
            x, _ = program(rate, n)
            write_caf(src, x, rate)
            frames, ref = len(x), (src, src.stat().st_size - x.nbytes, None)
        else:
            frames, ref = source(args, entry, src)
        for step in GRID[rate, n]:
            record = dict(
                id=entry["id"], kind=entry["kind"], channels=n, rate=rate, requested_bps=step * 1000
            )
            with tempfile.TemporaryDirectory(dir=tmp) as work:
                apple, test = Path(work) / "apple.caf", Path(work) / "test.caf"
                try:
                    options = [] if args.strategy is None else ["-s", str(args.strategy)]
                    run(
                        [
                            "afconvert",
                            "-f",
                            "caff",
                            "-d",
                            "apac",
                            "-b",
                            str(step * 1000),
                            *options,
                            src,
                            apple,
                        ]
                    )
                    a = record["apple"] = score(args, apple, ref, rate, n, frames, work)
                    run(
                        [
                            args.encoder,
                            src,
                            "-o",
                            test,
                            "--bitrate",
                            str(round(a["actual_bps"])),
                            *(["--preroll"] if args.preroll else []),
                        ]
                    )
                    b = record["test"] = score(args, test, ref, rate, n, frames, work)
                    check(
                        not a["decoder_mismatches"] and not b["decoder_mismatches"],
                        "decoder mismatch",
                    )
                    check(a["input_sha256"] == b["input_sha256"], "different inputs")
                    mismatch = b["payload_bytes"] / a["payload_bytes"] - 1.0
                    record.update(rate_delta=mismatch, matched=abs(mismatch) <= 0.001)
                except VerificationError as error:
                    record["error"] = str(error)
                print(json.dumps(record, allow_nan=False), file=out, flush=True)
                yield record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    add_executables(parser)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--scratch", type=Path)
    parser.add_argument(
        "--sources", type=Path, help="private programme manifest instead of synthetic"
    )
    parser.add_argument(
        "--ids", nargs="+", help="anonymous programme IDs within the selected split"
    )
    parser.add_argument("--split", choices=["dev", "holdout"], default="dev")
    parser.add_argument("--strategy", type=int, choices=range(4))
    parser.add_argument("--preroll", action="store_true")
    parser.add_argument(
        "--inspect-packets", type=int, default=0, help="parse first N packets per output"
    )
    args = parser.parse_args()
    check(args.inspect_packets >= 0, "negative packet count")
    if args.sources:
        entries = [
            r for r in records(args.sources, args.split) if (r["rate"], r["channels"]) in GRID
        ]
    else:
        entries = [dict(id=f"synth-{r}-{n}", rate=r, channels=n, kind="synthetic") for r, n in GRID]
    if args.ids:
        entries = [r for r in entries if r["id"] in args.ids]
        check(len(entries) == len(args.ids), "missing or duplicate programme selection")
    check(entries, "no compatible programme")
    with private_report(args.out) as out:
        builds = dict(
            encoder=digest(args.encoder.read_bytes()), mapac=digest(args.mapac.read_bytes())
        )
        print(
            json.dumps(
                dict(
                    builds=builds,
                    os=platform.mac_ver()[0],
                    system_build=run(["sw_vers", "-buildVersion"]).decode().strip(),
                    method=method(["benchmark_apple.py", "qualify_rate.py", "rate_metrics.py"]),
                    strategy=args.strategy,
                    preroll=args.preroll,
                    grid="roadmap-0.3.0",
                    inspected=args.inspect_packets,
                )
            ),
            file=out,
        )
        cases = failed = unmatched = 0
        for entry in entries:
            for row in measure(args, entry, out):
                cases += 1
                failed += int("error" in row)
                unmatched += int(row.get("matched") is False)
        check(
            builds
            == dict(
                encoder=digest(args.encoder.read_bytes()), mapac=digest(args.mapac.read_bytes())
            ),
            "builds changed during benchmark",
        )
        print(
            json.dumps(dict(complete=True, cases=cases, failed=failed, unmatched=unmatched)),
            file=out,
        )
        print(cases, "points,", failed, "failed,", unmatched, "unmatched")
        return int(failed > 0)


if __name__ == "__main__":
    run_cli(main)
