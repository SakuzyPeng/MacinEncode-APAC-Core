"""Transport only synthetic inputs to workers without NumPy or a decoder."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile
import zipfile


def export(reference, dest):
    from replay_matrix import fixtures
    from corpus import write_caf

    matrix = json.loads(reference.read_bytes())
    if matrix['scope'] != 'platform' or not matrix['passed']:
        raise ValueError('need a complete platform reference')
    expected = matrix['hashes']
    rows = {}
    with zipfile.ZipFile(dest, 'x', zipfile.ZIP_DEFLATED, compresslevel=1) as z:
        for label, rate, x, tests in fixtures('platform'):
            with tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp)/'in.caf'
                write_caf(path, x, rate)
                identity = sha256(path.read_bytes()).hexdigest()
                if identity not in z.namelist():
                    z.write(path, identity)
            for mode, pre, ext, fast in tests:
                key = f'{label}-{mode}-{int(pre)}-{ext}-{int(fast)}'
                source, output = expected[key]
                if identity != source or key in rows:
                    raise ValueError('different or repeated input')
                rows[key] = [identity, mode, 172000*x.shape[1], pre, ext, fast, output]
        if rows.keys() != expected.keys() or len(rows) != 728:
            raise ValueError('incomplete reference')
        z.writestr('cases.json', json.dumps(rows))


def replay(args):
    binaries = [args.encoder, args.stream]
    builds = [sha256(p.read_bytes()).hexdigest() for p in binaries]
    hashes, mismatches = {}, []
    with zipfile.ZipFile(args.archive) as z, tempfile.TemporaryDirectory() as tmp:
        src = Path(tmp)/'in.caf'
        previous = None
        rows = json.loads(z.read('cases.json'))
        if len(rows) != 728:
            raise ValueError('incomplete replay corpus')
        for key, (identity, mode, target, pre, ext, fast, expected) in rows.items():
            if identity != previous:
                data = z.read(identity)
                if sha256(data).hexdigest() != identity:
                    raise ValueError('input digest mismatch')
                src.write_bytes(data)
                previous = identity
            if ext not in ('caf', 'm4a', 'mp4') or mode not in ('quality', 'file', 'stream'):
                raise ValueError('unexpected replay mode')
            dst = Path(tmp)/('out.'+ext)
            if mode == 'stream':
                cmd = [args.stream, src, dst, str(target)]
            else:
                cmd = [args.encoder, src, '-o', dst]
                if mode == 'file':
                    cmd += ['--bitrate', str(target)]
            if pre:
                cmd.append('--preroll')
            if fast:
                cmd.append('--fast-start')
            subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
            actual = sha256(dst.read_bytes()).hexdigest()
            dst.unlink()
            hashes[key] = [identity, actual]
            if actual != expected:
                mismatches.append(key)
    if builds != [sha256(p.read_bytes()).hexdigest() for p in binaries]:
        raise ValueError('build changed during replay')
    with args.out.open('x') as f:
        json.dump(dict(cases=len(rows), hashes=hashes, mismatches=mismatches,
                       builds=builds,
                       passed=not mismatches), f)
    print(len(rows), 'cases,', len(mismatches), 'mismatches')
    return int(bool(mismatches))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--archive', type=Path, required=True)
    p.add_argument('--export', type=Path, metavar='REFERENCE')
    p.add_argument('--encoder', type=Path)
    p.add_argument('--stream', type=Path)
    p.add_argument('--out', type=Path)
    a = p.parse_args()
    if a.export:
        return export(a.export, a.archive)
    if not a.encoder or not a.stream or not a.out:
        p.error('replay needs --encoder, --stream and --out')
    a.encoder = a.encoder.resolve(strict=True)
    a.stream = a.stream.resolve(strict=True)
    return replay(a)


if __name__ == '__main__':
    raise SystemExit(main())
