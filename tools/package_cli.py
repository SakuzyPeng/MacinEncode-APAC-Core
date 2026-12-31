#!/usr/bin/env python3
"""Create one local host CLI bundle using the locked offline workspace."""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
LICENSE = re.compile(r"^(?:LICEN[SC]ES?|COPYING|COPYRIGHT|NOTICES?|UNLICENSE|AUTHORS?)(?:$|[._-])", re.I)


def command(*args, env=None):
    return subprocess.check_output(args, cwd=ROOT, text=True, env=env).strip()


def build_environment():
    # strip=debuginfo leaves Rust panic locations intact. Remap those paths
    # at compile time, including in dependencies, without changing source.
    env = os.environ.copy()
    flags = env.get("CARGO_ENCODED_RUSTFLAGS")
    flags = flags.split(chr(31)) if flags else env.get("RUSTFLAGS", "").split()
    mappings = [(Path.home(), "/home"), (Path(env.get("CARGO_HOME", Path.home()/".cargo")), "/cargo"),
                (ROOT, "/macinencode-apac")]
    for local, public in mappings:
        for path in dict.fromkeys([local.absolute(), local.resolve()]):
            flags.append(f"--remap-path-prefix={path}={public}")
    env["CARGO_ENCODED_RUSTFLAGS"] = chr(31).join(flags)
    return env


def sha(data):
    return hashlib.sha256(data).hexdigest()


def dependency_notices(metadata, lock):
    # Include the full locked set, including build-only and target-specific crates.
    packages = sorted((p for p in metadata["packages"] if p.get("source")),
                      key=lambda p: (p["name"], p["version"]))
    expected = {(p["name"], p["version"], p["source"]) for p in
                tomllib.loads(lock.decode())["package"] if p.get("source")}
    if {(p["name"], p["version"], p["source"]) for p in packages} != expected:
        raise ValueError("incomplete locked dependencies")
    result = [f"Rust dependency notices\nCargo.lock SHA-256 {sha(lock)}"]
    for p in packages:
        folder = Path(p["manifest_path"]).resolve().parent
        files = set()
        for entry in folder.iterdir():
            if LICENSE.match(entry.name):
                files.update(entry.rglob("*") if entry.is_dir() else [entry])
        if p.get("license_file"):
            files.add(folder/p["license_file"])
        files = sorted(f for f in files if f.is_file())
        if not files:
            raise ValueError(f"missing notice for {p['name']}")
        result.append(f"{p['name']} {p['version']} ({p.get('license')})\n{p['source']}")
        for f in files:
            if not f.resolve().is_relative_to(folder):
                raise ValueError("notice outside dependency directory")
            result.append(f"--- {f.relative_to(folder).as_posix()} ---\n\n{f.read_text(encoding='utf-8').rstrip()}")
    return ("\n\n".join(result)+"\n").encode()


def build_host_cli():
    compiler = command("rustc", "-Vv")
    target = next(line.split()[1] for line in compiler.splitlines() if line.startswith("host:"))
    # Cargo can default to a different target through config or environment.
    # A version check alone also succeeds under emulation.
    stdout = command("cargo", "build", "--locked", "--offline", "--release", "--target", target,
                     "-p", "mapac-enc", "--message-format=json", env=build_environment())
    executable = next(Path(r["executable"]) for r in map(json.loads, stdout.splitlines())
                      if r["reason"] == "compiler-artifact" and r["target"]["name"] == "mapac-enc"
                      and r.get("executable"))
    return compiler, target, executable


def check_distribution(folder, parser):
    # The bundle uses an allowlist, but the containing folder may be shared as-is.
    for entry in folder.rglob("*"):
        if entry.is_symlink():
            parser.error("keep symbolic links outside the distribution directory")
        name = entry.name.lower()
        if name in {".env.example", ".env.sample"}:
            continue
        # Verification tools accept arbitrary report names. Share only the
        # aggregate archive, not individual JSON files from a report directory.
        if (name == ".env" or name.startswith(".env.")
                or name.endswith((".json", ".jsonl", "-validation.tar.xz"))
                or name in {"listen.html", "discrete.zip", "scores.csv"}
                or ("-audition-" in name and name.endswith(".zip"))
                or name.endswith((".caf", ".m4a", ".mp4", ".f32le", ".wav", ".rf64", ".flac"))):
            parser.error("keep the private source manifest, loose JSON files, environment, media and raw reports outside the distribution directory")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", required=True, type=Path)
    args = parser.parse_args()
    check_distribution(args.out_dir, parser)
    if command("git", "status", "--porcelain"):
        raise ValueError("commit the release inputs first")
    revision = command("git", "rev-parse", "HEAD")
    metadata = json.loads(command("cargo", "metadata", "--locked", "--offline", "--format-version", "1"))
    version = next(p["version"] for p in metadata["packages"] if p["name"] == "mapac-enc")
    compiler, target, executable = build_host_cli()
    if command(executable, "--version") != "mapac-enc "+version:
        raise ValueError("wrong executable")
    lock = (ROOT/"Cargo.lock").read_bytes()
    payloads = {executable.name: executable.read_bytes(),
                "README.md": (ROOT/"docs/cli.md").read_bytes(),
                "LICENSES/Rust-dependencies.txt": dependency_notices(metadata, lock)}
    for name in ("LICENSE", "LICENSES/Apache-2.0.txt", "THIRD_PARTY.md"):
        payloads[name] = (ROOT/name).read_bytes()
    for local in (Path.home(), ROOT):
        if str(local).encode() in payloads[executable.name]:
            raise ValueError("local build path present in packaged executable")
    info = dict(version=version, source=revision, target=target, rustc=compiler, remapped_paths=True,
                cargo_lock_sha256=sha(lock), files={k: sha(v) for k, v in payloads.items()})
    payloads["build-info.json"] = (json.dumps(info, indent=2, sort_keys=True)+"\n").encode()
    prefix = f"mapac-enc-v{version}-{target}"
    output = io.BytesIO()
    with gzip.GzipFile(fileobj=output, mode="wb", mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w") as tar:
            for key, data in sorted(payloads.items()):
                member = tarfile.TarInfo(f"{prefix}/{key}")
                member.size = len(data)
                member.mode = 0o755 if key == executable.name else 0o644
                tar.addfile(member, io.BytesIO(data))
    if command("git", "rev-parse", "HEAD") != revision or command("git", "status", "--porcelain"):
        raise ValueError("source changed while packaging")
    args.out_dir.mkdir(parents=True, exist_ok=True)
    check_distribution(args.out_dir, parser)
    path = args.out_dir/(prefix + ".tar.gz")
    data = output.getvalue()
    with path.open("xb") as f:
        f.write(data)
    print(f"{sha(data)}  {path.name}")


if __name__ == "__main__":
    main()
