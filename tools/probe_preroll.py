#!/usr/bin/env python3
"""Optional macOS probe of the *combined* access-unit limit.

Use only generated test noise and ordinary packets from the tested CLI.
A successful independent decode establishes valid APAC syntax for every
probe. This reports native outcomes without assuming all OS builds agree.
"""
import argparse
import json
from pathlib import Path
import platform
import subprocess
import tempfile

import numpy as np

from corpus import FAMILIES, RATES, add_executables, check, digest, run, run_cli, write_caf
from verify_container import caf


def length(n):
    out = [n % 128]
    n >>= 7
    while n:
        out.append(128+(n % 128))
        n >>= 7
    return bytes(reversed(out))


def paired(prefix, prev, core):
    outer = (0x880000 + len(prev)*8).to_bytes(3, 'big') + prev + core
    data = bytes(4)+prev+outer
    table = (2).to_bytes(8, 'big') + (1024).to_bytes(8, 'big') + (1024).to_bytes(4, 'big')
    table += bytes(4)+length(len(prev))+length(len(outer))
    return (prefix+b'data'+len(data).to_bytes(8, 'big')+data+
            b'pakt'+len(table).to_bytes(8, 'big')+table)


def generate(args, root, n, rate):
    # Generate a pool around 2048 bytes per channel. Different packet
    # lengths let us hit the three outer lengths without adding junk.
    source, dest = root/'source.caf', root/'pool.caf'
    rng = np.random.default_rng(901)
    frames = 1200*1024
    x = rng.uniform(-.4, .4, size=(frames, n)).astype('<f4')
    x[np.arange(frames) % 512 > 350] *= .1
    write_caf(source, x, rate)
    del x
    bps = (708000 if rate == 44100 else 770000)*n
    run([args.encoder, source, '-o', dest, '--bitrate', str(bps)])
    raw = dest.read_bytes()
    _, sizes, (at, _), _, _ = caf(raw, rate, n)
    prefix = raw[:at-16]
    packets = {}
    for size in sizes:
        packet = raw[at:at+size]
        check(packet[0] >> 6 == 1, "need ordinary type 1 inputs")
        packets[size] = packet
        at += size
    return prefix, packets


def bodies(packet):
    # An outer refresh starts the same core at a byte boundary. Removing
    # the two ASP bits can remove one alignment byte. Try the shorter
    # spelling only when the last two bytes are zero; verify by decoding.
    bits = int.from_bytes(packet, 'big') << 2
    body = (bits & ((1 << (8*len(packet)))-1)).to_bytes(len(packet), 'big')
    yield body
    if body.endswith(b'\0\0'):
        yield body[:-1]


def observe(args, prefix, packets, n, size):
    for packet in packets.values():
        for body in bodies(packet):
            prev = packets.get(size-3-len(body))
            if not prev or len(prev) > n*2048:
                continue
            data = paired(prefix, prev, body)
            with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
                root = Path(tmp)
                path = root/'probe.caf'
                path.write_bytes(data)

                def decode(command):
                    return subprocess.run([args.mapac, command, path, '--out', root/command,
                                           '--frames', '1024'], capture_output=True)

                if decode('decode-sq').returncode:
                    continue
                result = decode('decode')
                status = 0
                if result.returncode:
                    error = json.loads(result.stderr)['error']
                    check('ExtAudioFileRead' in error['operation'], "unrelated native failure")
                    status = error['os_status']
                return dict(packet_bytes=size, embedded=len(prev), sha256=digest(data),
                            rust_complete=True, native_status=status)
    raise RuntimeError("insufficient packet size diversity in the generated pool")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    add_executables(p)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--scratch', type=Path)
    args = p.parse_args()
    check(not args.out.exists() and platform.system() == 'Darwin', "output exists or not macOS")
    result = dict(macos=platform.mac_ver()[0], encoder=digest(args.encoder.read_bytes()),
                  mapac=digest(args.mapac.read_bytes()), cases=[])
    for rate in RATES:
        for n in FAMILIES:
            with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
                prefix, packets = generate(args, Path(tmp), n, rate)
            rows = [observe(args, prefix, packets, n, n*4096+delta) for delta in (-1, 0, 1)]
            result['cases'].append(dict(rate=rate, channels=n, sizes=rows))
            print(rate, n, [row['native_status'] for row in rows], flush=True)
    with args.out.open('x') as f:
        json.dump(result, f, indent=2)


if __name__ == '__main__':
    run_cli(main)
