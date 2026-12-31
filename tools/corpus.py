"""Local verification inputs. Media and source paths never go in public reports."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile

import numpy as np


FAMILIES = {1: 100, 2: 101, 6: 121, 8: 128, 12: 192, 16: 193, 24: 204}
RATES = (44100, 48000)


def add_executables(parser):
    """Run and hash the same file, even when './name' also exists on PATH."""
    def executable(value):
        try:
            path = Path(value).resolve(strict=True)
        except (OSError, RuntimeError) as e:
            raise argparse.ArgumentTypeError("cannot resolve executable path") from e
        if not path.is_file():
            raise argparse.ArgumentTypeError("expected an executable file path")
        return path

    for flag in ("--encoder", "--mapac"):
        parser.add_argument(flag, type=executable, required=True, metavar="PATH")


def tag(n):
    return FAMILIES[n] << 16 | n


def digest(data):
    return hashlib.sha256(data).hexdigest()


class VerificationError(RuntimeError):
    """Diagnostic suitable for the verification log."""


def run_cli(main):
    """Keep local filenames and traceback paths out of routine failure logs."""
    try:
        status = main()
    except VerificationError as error:
        raise SystemExit(str(error)) from None
    except OSError as error:
        raise SystemExit(f"file operation failed ({type(error).__name__}, errno {error.errno})") from None
    except json.JSONDecodeError as error:
        raise SystemExit(f"invalid JSON at line {error.lineno}, column {error.colno}") from None
    except (ValueError, KeyError, IndexError, TypeError, OverflowError, RuntimeError) as error:
        # Exceptions from malformed input or a decoder response can include
        # arbitrary keys, paths and the local checkout in their traceback.
        raise SystemExit(f"invalid verification data ({type(error).__name__})") from None
    raise SystemExit(status)


def private_report(path):
    """Create a new local report without exposing it to other users on POSIX."""
    return open(path, "x", encoding="utf-8", opener=lambda p, flags: os.open(p, flags, 0o600))


def check(condition, message):
    if not condition:
        raise VerificationError(message)


def _invoke(arguments, *, timed=False):
    # Both stderr and CalledProcessError can contain full source paths.
    # Only /usr/bin/time needs stderr, and only its counters are reported.
    name = Path(arguments[0]).name
    command = ["/usr/bin/time", "-l", *arguments] if timed else arguments
    try:
        p = subprocess.run(command, stdout=subprocess.PIPE,
                           stderr=subprocess.PIPE if timed else subprocess.DEVNULL, check=False)
    except OSError as error:
        raise VerificationError(f"could not start {name} (errno {error.errno})") from None
    if p.returncode:
        raise VerificationError(f"{name} exited {p.returncode}")
    return p


def run(arguments):
    return _invoke(arguments).stdout


def timed_encode(encoder, source, target):
    result = _invoke([encoder, source, "-o", target], timed=True)
    rss = re.search(rb"(\d+)\s+maximum resident set size", result.stderr)
    elapsed = re.search(rb"([\d.]+) real", result.stderr)
    check(rss and elapsed, "missing encoder timing counters")
    return json.loads(result.stdout), int(rss[1]), float(elapsed[1])


def write_caf(path, x, rate):
    """Minimal independent Float32 test writer with explicit channel identity."""
    frames, n = x.shape
    check(rate in RATES and frames > 0, "input format")
    with path.open("xb") as f:
        f.write(b"caff\0\1\0\0")
        f.write(struct.pack(">4sqd4s5I", b"desc", 32, rate, b"lpcm", 3, 4*n, 1, n, 32))
        f.write(struct.pack(">4sq3I", b"chan", 12, tag(n), 0, 0))
        f.write(struct.pack(">4sqI", b"data", 4+4*x.size, 0))
        np.ascontiguousarray(x, dtype="<f4").tofile(f)


def decode(mapac, path, dest, rate, n, frames, *, native=False, start=0, trim_check=False):
    cmd = [mapac, "decode" if native else "decode-sq", path, "--out", dest,
           "--start-frame", str(start), "--frames", str(frames + (1024 if trim_check else 0))]
    run(cmd)
    meta = json.loads((dest / "pcm.json").read_text())
    check(meta["complete"] and meta["frames"] == frames and meta["channels"] == n
          and meta["sample_rate"] == rate and meta["start_frame"] == start
          and meta["layout"]["value"]["tag"] == tag(n), "decoder timeline/format/layout mismatch")
    blob = (dest / "pcm.f32le").read_bytes()
    check(len(blob) == 4*n*frames and digest(blob) == meta["sha256"], "invalid decoded data")
    x = np.frombuffer(blob, dtype="<f4").reshape(frames, n)
    check(np.isfinite(x).all(), "non-finite decoded PCM")
    return x


def records(manifest, split):
    rows = json.loads(manifest.read_text(encoding="utf-8"))
    check(isinstance(rows, list), "expected a source list")
    ids = set()
    sources = {}
    for number, r in enumerate(rows, 1):
        invalid = f"invalid source entry {number}"
        check(isinstance(r, dict) and
              {"id", "rate", "channels", "start", "frames", "kind", "split", "files", "recording"}
              <= r.keys(), invalid)
        uid = r["id"]
        check(isinstance(uid, str) and uid not in ids and re.fullmatch(r"[a-zA-Z0-9_-]+", uid),
              "unsafe/duplicate case ID")
        ids.add(uid)
        check(all(type(r[key]) is int for key in ("rate", "channels", "frames", "start"))
              and r["rate"] in RATES and r["channels"] in FAMILIES and r["frames"] > 0
              and r["start"] >= 0 and r["kind"] in ("pcm", "apac")
              and r["split"] in ("dev", "holdout")
              and isinstance(r["recording"], (str, int))
              and isinstance(r["files"], list) and len(r["files"]) in (1, r["channels"])
              and all(isinstance(p, str) and p and "\0" not in p for p in r["files"]), invalid)
        if "indices" in r:
            indices = r["indices"]
            check(isinstance(indices, list) and all(type(i) is int for i in indices)
                  and sorted(indices) == list(range(r["channels"])), invalid)
        paths = [(manifest.parent / p).resolve() for p in r["files"]]
        check(len(set(paths)) == len(paths), "invalid track list")
        for key in [r["recording"], *paths]:
            check(sources.setdefault(key, r["split"]) == r["split"], "recording shared between splits")
        r["files"] = paths
    return [r for r in rows if r["split"] == split]


def pcm_file(path, rate, channels, start, frames):
    check(path.is_file() and path.suffix.lower() in {".wav", ".rf64", ".caf", ".flac"},
          "expected local PCM or lossless source")
    args = ["-v", "error", "-protocol_whitelist", "file,pipe"]
    probe = json.loads(run(["ffprobe", *args, "-select_streams", "a:0", "-show_entries",
                            "stream=codec_name,sample_rate,channels", "-of", "json", path]))
    s = probe["streams"][0]
    check(int(s["sample_rate"]) == rate and s["channels"] == channels and
          (s["codec_name"] == "flac" or s["codec_name"].startswith("pcm_")), "source is not matching lossless audio")
    # Sample-accurate trimming. No rematrixing, resampling or gain adjustment.
    data = run(["ffmpeg", "-nostdin", *args, "-i", path, "-map", "0:a:0",
                "-af", f"atrim=start_sample={start}:end_sample={start+frames}",
                "-c:a", "pcm_f32le", "-f", "f32le", "pipe:1"])
    check(len(data) == frames*channels*4, "short source segment")
    return np.frombuffer(data, dtype="<f4").reshape(frames, channels)


def read_program(row, mapac):
    n, rate, start, frames = (row[k] for k in ("channels", "rate", "start", "frames"))
    paths = row["files"]
    if row["kind"] == "apac":
        check(len(paths) == 1 and paths[0].is_file(), "expected local APAC file")
        with tempfile.TemporaryDirectory() as temp:
            x = decode(mapac, paths[0], Path(temp)/"pcm", rate, n, frames, start=start)
    else:
        columns = [pcm_file(p, rate, n if len(paths) == 1 else 1, start, frames) for p in paths]
        x = np.concatenate(columns, axis=1)
        if "indices" in row:
            check(sorted(row["indices"]) == list(range(n)), "invalid source permutation")
            x = np.ascontiguousarray(x[:, row["indices"]])
    check(np.isfinite(x).all() and np.any(x), "invalid or entirely silent real program segment")
    return x
