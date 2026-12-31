#!/usr/bin/env python3
"""Optional whole-program re-encode of an existing local discrete APAC file.

The input, report and work directory are explicit. Needs temporary space for
three uncompressed PCM streams plus the new CAF. No media is kept.
"""
import argparse
import hashlib
import json
from pathlib import Path
import tempfile

import numpy as np

from corpus import add_executables, check, digest, private_report, run, run_cli, tag, timed_encode


def exercise(encoder, mapac, original, directory):
    source = directory/"reference.caf"
    coded = directory/"result.caf"
    ref = json.loads(run([mapac, "decode-sq", original, "-o", source]))["output"]
    n, frames, rate = ref["channels"], ref["frames"], ref["sample_rate"]
    check(ref["encoding"] == "f32le" and ref["source_layout"]["tag"] == tag(n)
          and ref["pcm_bytes"] == n*frames*4, "expected a discrete source")
    result, rss, elapsed = timed_encode(encoder, source, coded)
    out = result["output"]
    check(out["valid_frames"] == frames and out["layout_tag"] == tag(n), "timeline or layout")
    for backend, name in (("decode-sq", "rust"), ("decode", "native")):
        d = directory/name
        run([mapac, backend, coded, "--out", d, "--frames", str(frames+1024),
             "--max-output-mib", str((ref["pcm_bytes"] >> 20)+32)])
        info = json.loads((d/"pcm.json").read_text())
        check(info["frames"] == frames and info["layout"]["value"]["tag"] == tag(n)
              and info["sample_rate"] == rate and info["complete"], "decode metadata")
    comparison = json.loads(run([mapac, "compare", directory/"native/pcm.json", directory/"rust/pcm.json"]))
    check(comparison["passed"] and comparison["layout_verified"], "decoder mismatch")
    # mapac writes data last in its LPCM CAF. Check the extracted range by digest.
    signal = np.zeros(n)
    error = np.zeros(n)
    h = hashlib.sha256()
    with source.open("rb") as a, (directory/"rust/pcm.f32le").open("rb") as b:
        a.seek(ref["file_bytes"]-ref["pcm_bytes"])
        while raw := a.read(n*16384*4):
            h.update(raw)
            x = np.frombuffer(raw, dtype="<f4").reshape(-1, n).astype(float)
            y = np.frombuffer(b.read(len(raw)), dtype="<f4").reshape(-1, n)
            signal += np.sum(x*x, axis=0)
            error += np.sum((x-y)**2, axis=0)
        check(h.hexdigest() == ref["pcm_sha256"] and not b.read(1), "reference size/hash")
    return dict(encoder=digest(encoder.read_bytes()), mapac=digest(mapac.read_bytes()),
                reference="apac_decode", input_pcm=ref["pcm_sha256"], rate=rate,
                frames=frames, channels=n, output=out, encode_s=elapsed, peak_rss_bytes=rss,
                decoded_compare=comparison,
                snr_db=float(10*np.log10(signal.sum()/error.sum())) if error.sum() and signal.sum() else None,
                snr_per_channel=[float(10*np.log10(s/e)) if s and e else None for s, e in zip(signal, error)])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    for name in ("source", "scratch", "out"):
        p.add_argument("--"+name, type=Path, required=True)
    args = p.parse_args()
    check(args.source.is_file() and args.scratch.is_dir() and not args.out.exists(), "check input paths")
    with tempfile.TemporaryDirectory(prefix="mapac-whole-", dir=args.scratch) as tmp:
        report = exercise(args.encoder, args.mapac, args.source, Path(tmp))
    with private_report(args.out) as f:
        json.dump(report, f, indent=2, allow_nan=False)
        f.write("\n")
    print(report["snr_db"], "dB,", report["encode_s"], "seconds")


if __name__ == "__main__":
    run_cli(main)
