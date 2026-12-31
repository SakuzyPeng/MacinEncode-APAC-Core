#!/usr/bin/env python3
"""Test explicit rate points on complete local programmes, one output at a time.

Use only a private manifest with permission to process the full recordings.
Keep identifiers anonymous. The output contains measurements and digests,
not the source manifest, paths or audio.
"""
import argparse
from contextlib import ExitStack
from fractions import Fraction
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile

import numpy as np

from corpus import add_executables, check, private_report, records, run, run_cli, tag
from rate_metrics import stats
import rate_policy
from verify_modes import encode, executables, method

ROOT = Path(__file__).resolve().parent
FILES = ('qualify_rate.py', 'rate_metrics.py', 'rate_policy.py', 'rate_targets.json')


def policy_files(path):
    return (*FILES[:-1], path.resolve())


def pcm_format(path, rate, channels):
    fields = 'codec_name,time_base,duration_ts,sample_rate,channels'
    meta = json.loads(run(['ffprobe', '-v', 'error', '-protocol_whitelist', 'file,pipe',
                           '-select_streams', 'a:0', '-show_entries', 'stream='+fields,
                           '-of', 'json', path]))['streams'][0]
    check(meta['codec_name'].startswith('pcm_') or meta['codec_name'] == 'flac',
          "expected local PCM or FLAC")
    check(int(meta['sample_rate']) == rate and meta['channels'] == channels, "source format")
    n = Fraction(meta['time_base'])*int(meta['duration_ts'])*rate
    check(n > 0 and n.denominator == 1, "need exact input frame count")
    return int(n)


def pcm_source(files, dest, rate, n, indices):
    """Stream the selected mono stems in manifest order, or a lossless track."""
    frames, = set(pcm_format(p, rate, n//len(files)) for p in files)
    check(sorted(indices) == list(range(n)), "source permutation")
    with dest.open('xb') as out, ExitStack() as stack:
        out.write(b'caff\0\1\0\0')
        out.write(struct.pack('>4sqd4s5I', b'desc', 32, rate, b'lpcm', 3, 4*n, 1, n, 32))
        out.write(struct.pack('>4sq3I', b'chan', 12, tag(n), 0, 0))
        out.write(struct.pack('>4sqI', b'data', 4+4*n*frames, 0))
        offset = out.tell()
        decoders = []
        for path in files:
            args = ['ffmpeg', '-nostdin', '-v', 'error', '-protocol_whitelist', 'file,pipe',
                    '-threads', '1', '-i', path, '-map', '0:a:0',
                    '-c:a', 'pcm_f32le', '-f', 'f32le', 'pipe:1']
            process = stack.enter_context(subprocess.Popen(args, stdout=subprocess.PIPE,
                                                           stderr=subprocess.DEVNULL))
            decoders.append(process)
        for start in range(0, frames, 16384):
            count = min(16384, frames-start)
            columns = []
            for process in decoders:
                raw = process.stdout.read(4*count*n//len(files))
                check(len(raw) == 4*count*n//len(files), "short lossless track")
                columns.append(np.frombuffer(raw, dtype='<f4').reshape(count, -1))
            block = np.concatenate(columns, axis=1)[:, indices]
            check(np.isfinite(block).all(), "nonfinite programme PCM")
            out.write(block.tobytes(order='C'))
        for process in decoders:
            check(not process.stdout.read(1) and process.wait() == 0, "lossless duration mismatch")
    return frames, (dest, offset, None)


def source(args, row, dest):
    rate, n = row['rate'], row['channels']
    if row['kind'] == 'pcm':
        return pcm_source(row['files'], dest, rate, n, row.get('indices', list(range(n))))
    check(len(row['files']) == 1, "expected one APAC programme")
    result = json.loads(run([args.mapac, 'decode-sq', row['files'][0], '-o', dest]))['output']
    check(result['sample_rate'] == rate and result['source_layout']['tag'] == tag(n)
          and result['encoding'] == 'f32le' and result['pcm_bytes'] == result['frames']*n*4,
          "APAC programme metadata")
    # The reference writer puts Float32 PCM last.
    return result['frames'], (dest, result['file_bytes']-result['pcm_bytes'], result['pcm_sha256'])


def decode_file(mapac, path, dest, rate, channels, frames, backend):
    allowance = (frames*channels*4 >> 20)+32
    run([mapac, backend, path, '--out', dest, '--frames', str(frames+1024),
         '--max-output-mib', str(allowance)])
    doc = json.loads((dest/'pcm.json').read_text())
    check(doc['complete'] and doc['channels'] == channels and doc['frames'] == frames
          and doc['start_frame'] == 0 and doc['sample_rate'] == rate and
          doc['layout']['value']['tag'] == tag(channels), "decoded programme metadata")
    return dest/'pcm.f32le', 0, doc['sha256']


def verify(args, programme, reference, frames, limits, policy, mode, bps, pre, dest):
    rate, channels = programme['rate'], programme['channels']
    path = dest/('target.'+args.container)
    row = encode(args, reference[0], path, mode, bps, pre, rate, channels, frames)
    rust, native = [decode_file(args.mapac, path, dest/backend, rate, channels, frames, backend)
                    for backend in ('decode-sq', 'decode')]
    row.update(stats(reference, rust, native, rate, frames, channels, limits, policy['quality']))
    if not row['met']:
        row['failures'].append('bitrate')
    row.update(id=programme['id'], rate=rate, channels=channels, kind=programme['kind'],
               container=args.container, passed=not row['failures'])
    return row


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    p.add_argument('--stream', type=Path, required=True, help='built stream example')
    p.add_argument('--sources', type=Path, required=True)
    p.add_argument('--split', choices=['dev', 'holdout'], required=True)
    p.add_argument('--scratch', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True, help='new JSONL report')
    p.add_argument('--ids', nargs='+', help='select anonymous IDs')
    p.add_argument('--modes', nargs='+', choices=['file', 'stream'], default=['file', 'stream'])
    p.add_argument('--points', nargs='+', type=int, help="zero-based indices, default all per layout")
    rate_policy.add_policy(p)
    p.add_argument('--container', choices=['m4a', 'mp4', 'caf'], default='m4a')
    p.add_argument('--preroll', choices=['off', 'on', 'both'], default='both')
    args = p.parse_args()
    args.stream = args.stream.resolve(strict=True)
    check(args.scratch.is_dir() and not os.path.lexists(args.out), "output or scratch path")
    programmes = records(args.sources, args.split)
    if args.ids:
        programmes = [r for r in programmes if r['id'] in args.ids]
        check(len(programmes) == len(args.ids), "unknown or duplicate programme ID")
    check(programmes and len(args.modes) == len(set(args.modes)), "empty or duplicate test selection")
    limits = json.loads((ROOT/'thresholds.json').read_text())
    policy = rate_policy.load(args.policy)
    selected = rate_policy.select(policy, programmes, args.points)
    fingerprint = method(policy_files(args.policy))
    builds = executables(args)
    options = [False, True] if args.preroll == 'both' else [args.preroll == 'on']
    count = failed = 0
    with private_report(args.out) as f:
        header = dict(method=fingerprint, builds=builds, profile=policy['profile'], split=args.split,
                      ids=[r['id'] for r in programmes], points=selected, modes=args.modes,
                      preroll=options, container=args.container)
        print(json.dumps(header), file=f, flush=True)
        for index_in_run, r in enumerate(programmes, 1):
            with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
                root = Path(tmp)
                frames, ref = source(args, r, root/'source.caf')
                for index in selected[r['id']]:
                    bps = policy['bps'][str(r['channels'])][index]
                    for mode in args.modes:
                        for pre in options:
                            with tempfile.TemporaryDirectory(dir=root) as folder:
                                row = verify(args, r, ref, frames, limits, policy, mode, bps,
                                             pre, Path(folder))
                            ref = ref[0], ref[1], row['input_sha256']
                            count += 1
                            failed += int(not row['passed'])
                            print(json.dumps(row, separators=(',', ':'), allow_nan=False), file=f,
                                  flush=True)
                            print('programme', index_in_run, mode, bps, 'pre', pre, 'deviation %',
                                  round(row['deviation_percent'], 4), 'SNR',
                                  round(row['snr_db'] or 0., 2), row['failures'][:5], flush=True)
        check(executables(args) == builds and method(policy_files(args.policy)) == fingerprint,
              "qualification inputs changed")
        print(json.dumps(dict(complete=True, cases=count, failed=failed)), file=f)
    # A complete diagnostic report may include failing rates. Never silently
    # promote those to a recommendation.
    return int(failed != 0)


if __name__ == '__main__':
    run_cli(main)
