"""Portable byte replay. No native decoder or Apple SDK needed."""
import argparse
import json
from pathlib import Path
import tempfile
from itertools import product

from corpus import FAMILIES, RATES, check, digest, private_report, run, run_cli, write_caf
from qualify import cases
from tail_validation import varying_sweeps
from verify_modes import program


def fixtures(scope):
    if scope == 'platform':
        for split in ('dev', 'holdout'):
            for meta, x, _ in cases(split, [], None):
                yield split+'-'+meta['id'], meta['rate'], x, [('quality', False, 'caf', False)]
        for rate, n, tail in product(RATES, FAMILIES, (1, 2, 3, 5, 11, 37, 241, 449, 715, 1023)):
            yield f'tail-{rate}-{n}-{tail}', rate, varying_sweeps(rate, n, tail), [
                ('quality', False, 'caf', False)]
    modes = ['quality'] if scope == 'vbr' else ['quality', 'file', 'stream']
    for rate, n in product(RATES, FAMILIES):
        tests = list(product(modes, [False, True], ['caf', 'm4a', 'mp4'], [False]))
        if scope == 'platform':
            tests.extend(product(['quality', 'file'], [False, True], ['m4a', 'mp4'], [True]))
        yield f'modes-{rate}-{n}', rate, program(rate, n)[0], tests


def execute(args):
    hashes = {}
    for label, rate, x, tests in fixtures(args.scope):
        with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
            src = Path(tmp)/'input.caf'
            write_caf(src, x, rate)
            identity = digest(src.read_bytes())
            for mode, pre, ext, fast in tests:
                dest = Path(tmp)/('out.'+ext)
                target = 172000*x.shape[1]
                if mode == 'stream':
                    cmd = [args.stream, src, dest, str(target)]
                else:
                    cmd = [args.encoder, src, '-o', dest]
                    if mode == 'file':
                        cmd += ['--bitrate', str(target)]
                if fast:
                    cmd.append('--fast-start')
                if pre:
                    cmd.append('--preroll')
                run(cmd)
                key = f'{label}-{mode}-{int(pre)}-{ext}-{int(fast)}'
                check(key not in hashes, 'duplicate replay case')
                hashes[key] = [identity, digest(dest.read_bytes())]
                dest.unlink()
    check(len(hashes) == {'vbr': 84, 'modes': 252, 'platform': 728}[args.scope],
          'incomplete replay corpus')
    return hashes


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--scope', choices=['vbr', 'modes', 'platform'], required=True)
    p.add_argument('--encoder', type=Path, required=True)
    p.add_argument('--stream', type=Path)
    p.add_argument('--scratch', type=Path)
    p.add_argument('--compare', type=Path)
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    args.encoder = args.encoder.resolve(strict=True)
    if args.scope != 'vbr':
        check(args.stream, 'stream example required')
        args.stream = args.stream.resolve(strict=True)
    binaries = [args.encoder] + ([args.stream] if args.stream else [])
    builds = [digest(f.read_bytes()) for f in binaries]
    hashes = execute(args)
    check(builds == [digest(f.read_bytes()) for f in binaries], 'binary changed during replay')
    mismatches = []
    if args.compare:
        other = json.loads(args.compare.read_bytes())
        check(other['scope'] == args.scope and other['passed']
              and hashes.keys() == other['hashes'].keys(), 'incompatible replay matrix')
        mismatches = [key for key in hashes if hashes[key] != other['hashes'][key]]
    with private_report(args.out) as out:
        json.dump(dict(scope=args.scope, builds=builds, hashes=hashes, cases=len(hashes),
                       mismatches=mismatches, passed=not mismatches), out, indent=1)
    print(args.scope, len(hashes), 'cases,', len(mismatches), 'mismatches', mismatches[:3])
    return int(bool(mismatches))


if __name__ == '__main__':
    run_cli(main)
