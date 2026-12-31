#!/usr/bin/env python3
"""Measure short, silent and transient controls independently of real programmes."""
import argparse
import json
import os
from pathlib import Path
import tempfile

import numpy as np
import rate_policy

from corpus import FAMILIES, RATES, add_executables, check, decode, digest, run_cli, write_caf
from verify_modes import encode, executables, measure, method, program

ROOT = Path(__file__).parent
FILES = ('verify_rate_edges.py', 'rate_policy.py')


def signals():
    active = np.random.default_rng(83211).uniform(-.32, .32, (96000, 1)).astype('<f4')
    quiet = np.zeros((48000, 1), dtype='<f4')
    yield 'one_frame', np.array([[.5]], dtype='<f4'), 192000
    yield 'silent', np.zeros_like(active), 192000
    yield 'leading_silence', np.vstack([quiet, active]), 192000
    yield 'trailing_silence', np.vstack([active, quiet]), 192000
    yield 'too_low', active, 1
    yield 'too_high', active, 4294967295


def extremes(args, limits):
    results = []
    for kind, x, target in signals():
        for mode in ['file', 'stream']:
            for pre in [False, True]:
                with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
                    root = Path(tmp)
                    src, dst = root/'source.caf', root/'test.m4a'
                    write_caf(src, x, 48000)
                    row = encode(args, src, dst, mode, target, pre, 48000, 1, len(x))
                    y, z = [decode(args.mapac, dst, root/sub, 48000, 1, len(x),
                                   native=apple, trim_check=True)
                            for sub, apple in [('rust', False), ('native', True)]]
                diff = np.abs(y.astype(float)-z)
                tol = limits['decoder_absolute']+limits['decoder_relative']*np.abs(z.astype(float))
                check((diff <= tol).all(), f'{kind}: decoder mismatch')
                if kind == 'silent':
                    check(not y.any() and not z.any(), "silence leaked")
                    check(row['payload_bytes'] == 2*row['packets'] + 5*row['refreshes'],
                          "unexpected silent padding")
                if kind in ('one_frame', 'silent', 'too_low', 'too_high'):
                    check(not row['met'], f'{kind}: missing rate miss')
                elif mode == 'file':
                    check(row['met'], f'{kind}: two-pass allocation missed')
                row.update(kind=kind, rate=48000, channels=1, container='m4a',
                           decoder_max_abs=float(diff.max()), pcm_sha256=digest(y.tobytes()))
                results.append(row)
                print(kind, mode, pre, round(row['actual_bps'], 2), row['met'], flush=True)
    return results


def markers(args, limits):
    """Absolute pre-echo peaks require a known silent interval before each onset."""
    targets = rate_policy.load(args.policy)['bps']
    results = []
    for rate in RATES:
        for n in FAMILIES:
            x, peaks = program(rate, n)
            for bps in targets[str(n)]:
                for mode in ['file', 'stream']:
                    for pre in [False, True]:
                        with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
                            root = Path(tmp)
                            src, dst = root/'source.caf', root/'test.m4a'
                            write_caf(src, x, rate)
                            row = encode(args, src, dst, mode, bps, pre, rate, n, len(x))
                            row.update(measure(args, dst, root, rate, x, peaks, limits))
                        row.update(rate=rate, channels=n, container='m4a')
                        results.append(row)
            print(rate, n, 'markers checked', flush=True)
    return results


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    p.add_argument('--stream', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--scratch', type=Path)
    p.add_argument('--markers', action='store_true', help='also probe each candidate with isolated onsets')
    rate_policy.add_policy(p)
    args = p.parse_args()
    check(not os.path.lexists(args.out), "output exists")
    args.stream = args.stream.resolve(strict=True)
    limits = json.loads((ROOT/'thresholds.json').read_text())
    builds, signature = executables(args), method((*FILES, args.policy.resolve()))
    report = dict(builds=builds, method=signature, edges=extremes(args, limits))
    if args.markers:
        report['markers'] = markers(args, limits)
    check(executables(args) == builds and method((*FILES, args.policy.resolve())) == signature, "verification inputs changed")
    with args.out.open('x') as f:
        json.dump(report, f, separators=(',', ':'), allow_nan=False)
        f.write('\n')


if __name__ == '__main__':
    run_cli(main)
