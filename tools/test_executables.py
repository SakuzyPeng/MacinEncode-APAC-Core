"""Regression tests for command paths used in qualification reports."""
import argparse
from contextlib import chdir
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from corpus import add_executables, private_report, run, timed_encode


class ExecutableTests(unittest.TestCase):
    def setUp(self):
        self.parser = argparse.ArgumentParser(exit_on_error=False)
        add_executables(self.parser)
        self.options = ["--encoder", "./mapac-enc", "--mapac", "./mapac"]

    @unittest.skipUnless(os.name == "posix", "uses executable shell fixtures")
    def test_explicit_local_binaries_take_precedence_over_path(self):
        with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
            other = Path.cwd() / "other"
            other.mkdir()
            for name in ("mapac-enc", "mapac"):
                for folder, source in [(Path.cwd(), "local"), (other, "other")]:
                    file = folder / name
                    file.write_text(f"#!/bin/sh\necho {source}\n")
                    file.chmod(0o700)
            with patch.dict(os.environ, PATH=str(other)):
                args = self.parser.parse_args(self.options)
                for exe in (args.encoder, args.mapac):
                    self.assertEqual(exe.parent, Path.cwd())
                    self.assertEqual(run([exe]), b"local\n")

    def test_missing_path_and_directory_rejected_before_running(self):
        with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
            for path in ["missing", "."]:
                with self.subTest(path=path), self.assertRaises(argparse.ArgumentError):
                    self.parser.parse_args(["--encoder", path, "--mapac", __file__])

    def test_failed_tool_does_not_quote_input_or_diagnostics(self):
        script = "import sys; print(sys.argv[1], file=sys.stderr); sys.exit(23)"
        with self.assertRaises(RuntimeError) as error:
            run([sys.executable, "-c", script, "unpublished-track.wav"])
        self.assertEqual(str(error.exception), f"{Path(sys.executable).name} exited 23")

    def test_missing_manifest_does_not_print_its_path_or_traceback(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = subprocess.run([sys.executable, "-B", Path(__file__).with_name("qualify.py"),
                                "--encoder", sys.executable, "--mapac", sys.executable,
                                "--split", "dev", "--sources", Path(tmp) / "private-list.json",
                                "--out", Path(tmp) / "report.json"], capture_output=True)
            self.assertNotEqual(p.returncode, 0)
            self.assertIn(b"FileNotFoundError", p.stderr)
            self.assertNotIn(b"private-list", p.stderr)
            self.assertNotIn(os.fsencode(tmp), p.stderr)
            self.assertNotIn(b"Traceback", p.stderr)
            self.assertEqual(p.stdout, b"")

    @patch("corpus.subprocess.run")
    def test_timed_encoder_reports_only_counters_or_status(self, invoke):
        args = ["mapac-enc", "private-mix.wav", "output.caf"]
        counters = b"private-mix.wav\n  0.02 real\n  1024 maximum resident set size\n"
        invoke.return_value = subprocess.CompletedProcess(args, 0, b'{"complete":true}', counters)
        self.assertEqual(timed_encode(*args), ({"complete": True}, 1024, 0.02))
        invoke.return_value = subprocess.CompletedProcess(args, 7, b"", counters)
        with self.assertRaisesRegex(RuntimeError, "^mapac-enc exited 7$"):
            timed_encode(*args)

    def test_invalid_manifest_does_not_echo_private_fields_or_checkout(self):
        row = dict(id="PrivateCase", rate=48000, channels=2, frames=10, start=0, kind="pcm",
                   files=["PrivateCase.wav"], split="dev", recording="PrivateCase")
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "PrivateCase.json"
            for value in [{}, [{k: v for k, v in row.items() if k != "recording"}],
                          [row | dict(rate=1)], [row | dict(files=["PrivateCase\0.wav"])],
                          [row | dict(indices=[0, "PrivateCase"])]]:
                src.write_text(json.dumps(value))
                p = subprocess.run([sys.executable, "-B", Path(__file__).with_name("qualify.py"),
                                    "--encoder", sys.executable, "--mapac", sys.executable,
                                    "--split", "dev", "--sources", src,
                                    "--out", Path(tmp) / "report.json"], capture_output=True)
                self.assertNotEqual(p.returncode, 0)
                self.assertEqual(p.stdout, b"")
                for secret in [b"PrivateCase", b"Traceback", os.fsencode(tmp), os.fsencode(Path.cwd())]:
                    self.assertNotIn(secret, p.stderr)

    def test_raw_reports_are_exclusive_and_private(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "raw.json"
            with private_report(dest) as out:
                out.write("{}")
            if os.name == "posix":
                self.assertEqual(dest.stat().st_mode & 0o077, 0)
            with self.assertRaises(FileExistsError):
                private_report(dest)


if __name__ == "__main__":
    unittest.main()
