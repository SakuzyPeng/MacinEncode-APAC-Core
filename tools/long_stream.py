#!/usr/bin/env python3
"""Exercise real RF64 offsets and bounded-memory encoding on macOS/APFS.

Only a few PCM frames are nonzero. This is a file/timeline test, not a
throughput measurement for real music. Both files are removed on completion.
"""
import argparse
import json
from pathlib import Path
import struct
import re
import sys
import tempfile

import numpy as np

from corpus import _invoke, add_executables, check, digest, run, run_cli, tag


def create(path, frames):
    rate, channels, stride = 48000, 12, 48
    positions = [0, frames//2 + 17, frames-1]
    size = frames*stride
    with path.open("xb") as f:
        f.truncate(16 << 20)
        check(path.stat().st_blocks*512 < 1 << 20, "sparse file support required")
        f.truncate(0)
        f.write(b"RF64" + b"\xff"*4 + b"WAVEds64")
        f.write(struct.pack("<IQQQI", 28, size+96, size, frames, 0))
        f.write(struct.pack("<4sIHHIIHHHHI", b"fmt ", 40, 65534, channels, rate,
                            stride*rate, stride, 32, 22, 32, 0x2d63f))
        f.write(bytes.fromhex("0300000000001000800000aa00389b71"))
        f.write(b"data" + b"\xff"*4)
        check(f.tell() == 104, "probe header")
        f.truncate(104+size)
        for pos, ch in zip(positions, (0, 4, 11)):
            f.seek(104+pos*stride+ch*4)
            f.write(struct.pack("<f", 0.625))
    return positions


def exercise(encoder, mapac, seconds, *, target=False, front=False):
    frames = seconds*48000+73
    with tempfile.TemporaryDirectory(prefix="apac-rf64-") as tmp:
        root = Path(tmp)
        source, dest_file = root/"large.wav", root/"encoded.m4a"
        positions = create(source, frames)
        cmd = [encoder, source, '-o', dest_file]
        if target:
            cmd += ['--bitrate', '2048k', '--preroll']
        if front:
            cmd.append('--fast-start')
        result = _invoke(cmd, timed=True)
        rss = int(re.search(rb"(\d+)\s+maximum resident set size", result.stderr)[1])
        meta = json.loads(result.stdout)
        out = meta["output"]
        check(meta["input"]["container"] == "rf64" and out["valid_frames"] == frames,
              "RF64 frame count")
        check(out["packets"]*1024 == frames+out["priming_frames"]+out["remainder_frames"], "trim")
        for mode in ("decode-sq", "decode"):
            for pos, channel in zip(positions, (0, 6, 11)):
                # WAVE rear left (#4) becomes APAC rear left (#6).
                dest = root/f"{mode}-{pos}"
                start = max(0, pos-511)
                cmd = [mapac, mode, dest_file, "--out", dest, "--start-frame", str(start),
                       "--frames", "1024"]
                if mode == "decode-sq":
                    cmd += ["--access", "fast"]
                run(cmd)
                info = json.loads((dest/"pcm.json").read_text())
                pcm = np.fromfile(dest/"pcm.f32le", dtype="<f4").reshape(-1, 12)
                check(info["frames"] == len(pcm) == min(1024, frames-start), "cropping")
                check(info["layout"]["value"]["tag"] == tag(12), "channel layout")
                check(np.unravel_index(np.abs(pcm).argmax(), pcm.shape) == (pos-start, channel),
                      f"{mode} impulse moved at {pos}")
                check(abs(pcm[pos-start, channel]-0.625) < 0.005, "impulse level")
        return dict(input_bytes=source.stat().st_size, allocated=source.stat().st_blocks*512,
                    frames=frames, peak_rss_bytes=rss, output_bytes=dest_file.stat().st_size,
                    fast_start=front, two_pass=target,
                    packets=out["packets"], checked_positions=positions)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    args = p.parse_args()
    check(sys.platform == "darwin", "requires macOS /usr/bin/time and AudioToolbox")
    rows = []
    for target in [False, True]:
        for front in [False, True]:
            pair = [exercise(args.encoder, args.mapac, s, target=target, front=front)
                    for s in (60, 3600)]
            check(pair[1]["peak_rss_bytes"] < pair[0]["peak_rss_bytes"]+8*1024*1024, "excess RSS growth")
            rows.extend(pair)
    print(json.dumps(dict(encoder=digest(args.encoder.read_bytes()),
                          mapac=digest(args.mapac.read_bytes()), cases=rows), indent=2))


if __name__ == "__main__":
    run_cli(main)
