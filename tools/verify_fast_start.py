"""Compare fast-start files with ordinary files across all file-API configurations."""
import argparse
from itertools import product
import json
from pathlib import Path
import tempfile
import shutil

import numpy as np

from corpus import (FAMILIES, RATES, add_executables, check, decode, digest, private_report,
                    run, run_cli, write_caf)
from verify_container import boxes, inspect
from verify_modes import program


def verify(args, src, dst, rate, n, frames, target, pre, front):
    command = [args.encoder, src, '-o', dst]
    if target:
        command += ['--bitrate', str(target)]
    if pre:
        command.append('--preroll')
    if front:
        command.append('--fast-start')
    out = json.loads(run(command))['output']
    check(out['fast_start'] is front, 'incorrect fast-start metadata')
    data = dst.read_bytes()
    atoms = boxes(data, 0, len(data))
    check((atoms[b'moov'][0] < atoms[b'mdat'][0]) == front, 'wrong movie position')
    check(len(data) == out['file_bytes'], 'wrong file size')
    row = inspect(dst, rate, n, frames, pre)
    check(row['payload_bytes'] == out['payload_bytes'], 'payload mismatch')
    if target:
        check(out['bitrate']['met_target'] and abs(8*rate*row['payload_bytes'] - frames*target)
              * 50 <= frames*target, 'rate miss')
    pcm = []
    for native in (False, True):
        dest = dst.parent/('native' if native else 'sq')
        pcm.append(decode(args.mapac, dst, dest, rate, n, frames, native=native, trim_check=True))
    delta = abs(pcm[0].astype(float)-pcm[1])
    check((delta <= 1e-6+1e-5*abs(pcm[1].astype(float))).all(), 'decoder tolerance')
    return row, pcm


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    add_executables(parser)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    builds = [digest(p.read_bytes()) for p in (args.encoder, args.mapac)]
    rows = []
    for rate, n in product(RATES, FAMILIES):
        x, _ = program(rate, n)
        with tempfile.TemporaryDirectory() as folder:
            src = Path(folder)/'in.caf'
            write_caf(src, x, rate)
            for target, pre in product([None, 172000*n], [False, True]):
                # Keep the two invocations identical, including their paths.
                # Apple's native rounding may vary with process layout.
                for ext in ('m4a', 'mp4'):
                    stage = Path(folder)/'stage'
                    dst = stage/('audio.'+ext)
                    stage.mkdir()
                    ref, decoded = verify(args, src, dst, rate, n, len(x), target, pre, False)
                    shutil.rmtree(stage)
                    stage.mkdir()
                    row, samples = verify(args, src, dst, rate, n, len(x), target, pre, True)
                    check(row == ref, 'fast-start changed packets or timeline')
                    check(np.array_equal(samples[0], decoded[0]), 'changed reference PCM')
                    check(np.array_equal(samples[1], decoded[1]), 'changed native PCM')
                    rows.append(dict(rate=rate, channels=n, target=target, preroll=pre,
                                     container=ext, sha256=digest(dst.read_bytes())))
                    shutil.rmtree(stage)
        print(rate, n, 'passed', flush=True)
    check(builds == [digest(p.read_bytes()) for p in (args.encoder, args.mapac)], 'changed builds')
    check(len(rows) == 112, 'incomplete matrix')
    with private_report(args.out) as out:
        json.dump(dict(builds=builds, cases=len(rows), rows=rows, passed=True), out)


if __name__ == '__main__':
    run_cli(main)
