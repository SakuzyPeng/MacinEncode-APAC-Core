"""Cross-check complete packages, timing, decoder identity and target feedback."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

import numpy as np

from corpus import (FAMILIES, RATES, add_executables, check, decode, digest, run_cli,
                    tag, write_caf)
from verify_container import inspect


def method(files=()):
    names = ['verify_modes.py', 'verify_container.py', 'corpus.py', 'thresholds.json', *files]
    return digest(b''.join((Path(__file__).parent / name).read_bytes() for name in names))


def executables(args):
    return {name: digest(getattr(args, name).read_bytes()) for name in ('encoder', 'mapac', 'stream')}


def encode(args, source, dest, mode, bps, pre, rate, channels, frames):
    """Independently recover the achieved rate and actual preroll schedule."""
    if mode == 'stream':
        command = [args.stream, source, dest, str(bps)]
    else:
        command = [args.encoder, source, '-o', dest]
        if bps is not None:
            command += ['--bitrate', str(bps)]
    if pre:
        command.append('--preroll')
    start = time.monotonic()
    process = subprocess.run(command, capture_output=True, check=False)
    elapsed = time.monotonic()-start
    check(process.returncode == 0, f'{mode} encode failed ({process.returncode})')
    response = json.loads(process.stdout)
    row = inspect(dest, rate, channels, frames, pre)
    actual = 8*row['payload_bytes']*rate/frames
    delta = 8*row['payload_bytes']*rate - bps*frames if bps else None
    err = 100*delta/(bps*frames) if bps else None
    met = abs(delta)*50 <= bps*frames if bps else None
    warning = b'Warning:' in process.stderr
    check(warning == (met is False), "wrong warning behavior")
    if mode == 'stream':
        out = result = response
        check(row['refreshes'] == out['refreshes'], "stream refresh count")
    else:
        check(response['complete'] and response['sample_rate'] == rate and
              response['channels'] == channels and response['input']['frames'] == frames,
              "CLI metadata")
        out = response['output']
        check(out['file_bytes'] == dest.stat().st_size and out['container'] == dest.suffix[1:]
              and out['layout_tag'] == tag(channels), "CLI output format")
        check(sum(out['window_counts'].values()) == row['packets']*channels, "window counters")
        info = out['preroll']
        check(info['enabled'] is pre and info['interval_packets'] == 75, "preroll option")
        for key in info.keys()-{'enabled', 'interval_packets'}:
            check(row[key] == info[key], f'preroll report {key}')
        check(out['max_packet_bytes'] == row['max_packet_bytes'], "maximum packet size")
        result = out['bitrate']
        check(result['mode'] == ('target_average' if bps else 'quality_vbr')
              and result['passes'] == (2 if bps else 1)
              and abs(result['actual_bps'] - actual) < 1e-5, "bitrate mode")
        check(bool(result['reason']) == warning, "missing or spurious miss reason")
    for key in ['valid_frames', 'priming_frames', 'remainder_frames', 'payload_bytes', 'packets']:
        check(out[key] == row[key], f'wrong {key}')
    check(abs(out['average_payload_bps'] - actual) < 1e-5, "payload bitrate")
    check(result['target_bps'] == bps and result['met_target'] is met, "rate decision")
    if bps:
        check(abs(result['deviation_percent'] - err) < 1e-7, "reported deviation")
    counts = out.get('tools', out)
    row.update(mode=mode, target_bps=bps, actual_bps=actual, deviation_percent=err, met=met,
               preroll=pre, file_bytes=dest.stat().st_size, encode_seconds=elapsed,
               cac_pairs=counts['cac_pairs'], tns_channels=counts['tns_channels'])
    return row


def program(rate, n):
    # Isolated speaker markers, then wideband and correlated tone bursts.
    frames = 159*1024+181
    x = np.zeros((frames, n), dtype='<f4')
    markers = 2048 + 1467*np.arange(n)
    x[markers, np.arange(n)] = .65
    rng = np.random.default_rng(21587 + rate + 5*n)
    start = int(markers[-1])+3072
    t = np.arange(frames-start)
    common = rng.uniform(-.09, .09, len(t)) * (t % 512 < 180)
    for i in range(n):
        bass = (i == 3 and n >= 6) or (n == 24 and i == 9)
        freq = 48 + i if bass else 365+119*i
        signal = .21*np.sin(2*np.pi*freq*t/rate) + rng.uniform(-.025, .025, len(t))
        x[start:, i] = signal + (common if i % 2 else -common)
    return x, markers


def measure(args, path, root, rate, x, markers, limits):
    frames, channels = x.shape
    decoded, native = [decode(args.mapac, path, root/d, rate, channels, frames,
                              native=apple, trim_check=True)
                       for d, apple in [('rust', False), ('apple', True)]]
    diff = np.abs(decoded.astype(float) - native)
    failed = np.count_nonzero(diff > limits['decoder_absolute'] +
                              limits['decoder_relative']*np.abs(native.astype(float)))
    check(failed == 0, f'Apple mismatch at {failed} samples')
    reference = x.astype(float)
    snr = 10*np.log10(np.sum(reference**2, axis=0)/np.sum((reference-decoded)**2, axis=0))
    check(np.isfinite(snr).all(), "undefined SNR")
    before = early = 0.
    for stream in [decoded, native]:
        for i, peak in enumerate(markers):
            check(np.argmax(np.abs(stream[:markers[-1]+1000, i])) == peak, "marker moved")
            check(abs(stream[peak, i]) > .4, "missing marker")
            before = max(before, float(np.max(np.abs(stream[peak-1024:peak, i]))))
            early = max(early, float(np.max(np.abs(stream[peak-1024:peak-256, i]))))
            # Check an isolated speaker with all other channels at rest.
            check(np.count_nonzero(np.delete(stream[peak], i)) == 0, "speaker leak")
    return dict(pcm_sha256=digest(decoded.tobytes()), decoder_max_abs=float(np.max(diff)),
                min_channel_snr_db=float(np.min(snr)), pre_peak=before, early_pre_peak=early)


def matrix(args, encoder_ids):
    limits = json.loads(Path(__file__).with_name('thresholds.json').read_text())
    report = dict(method=method(), builds=encoder_ids, results=[])
    for rate in RATES:
        for n in FAMILIES:
            x, markers = program(rate, n)
            for mode in ['quality', 'file', 'stream']:
                bps = None if mode == 'quality' else 172000*n
                for pre in [False, True]:
                    compare = None
                    for ext in ['caf', 'm4a', 'mp4']:
                        with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
                            root = Path(tmp)
                            source, dest = root/'src.caf', root/('out.'+ext)
                            write_caf(source, x, rate)
                            row = encode(args, source, dest, mode, bps, pre, rate, n, len(x))
                            row.update(measure(args, dest, root, rate, x, markers, limits))
                            row.update(rate=rate, channels=n, container=ext,
                                       file_sha256=digest(dest.read_bytes()))
                        keys = ('packets_sha256', 'cookie_sha256', 'pcm_sha256')
                        signature = tuple(row[k] for k in keys)
                        check(compare is None or compare == signature, "container difference")
                        compare = signature
                        check(row['refreshes'] == 2*int(pre), "missing refresh windows")
                        report['results'].append(row)
            group = report['results'][-18:]
            print(rate, n, 'checked', len(group), 'missed', sum(r['met'] is False for r in group),
                  'min SNR', round(min(r['min_channel_snr_db'] for r in group), 1), flush=True)
    report['cases'] = len(report['results'])
    report['misses'] = sum(r['met'] is False for r in report['results'])
    report['passed'] = report['cases'] == 252 and not report['misses']
    return report


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    p.add_argument('--stream', type=Path, required=True, help='built example stream')
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--scratch', type=Path)
    p.add_argument('--compare', type=Path, help='also compare to an earlier complete matrix')
    args = p.parse_args()
    check(not os.path.lexists(args.out), "output exists")
    args.stream = args.stream.resolve(strict=True)
    ids = executables(args)
    result = matrix(args, ids)
    check(ids == executables(args) and result['method'] == method(), "verification inputs changed")
    if args.compare:
        other = json.loads(args.compare.read_text())
        check(other['passed'] and other['method'] == result['method'], "different matrix")
        fields = ('rate', 'channels', 'mode', 'target_bps', 'preroll', 'container',
                  'packets_sha256', 'pcm_sha256', 'file_sha256')
        matches = sum(all(a[k] == b[k] for k in fields) for a, b in
                      zip(other['results'], result['results'], strict=True))
        result['cross_build'] = dict(reference=other['builds'], matches=matches)
        result['passed'] &= matches == result['cases']
    with args.out.open('x') as f:
        json.dump(result, f, separators=(',', ':'), allow_nan=False)
        f.write('\n')
    return int(not result['passed'])


if __name__ == '__main__':
    run_cli(main)
