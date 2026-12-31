import argparse
from contextlib import redirect_stderr
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import package_cli


class PackageTests(unittest.TestCase):
    def test_nested_or_variant_private_inputs_are_not_distributable(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "nested").mkdir()
            for name in ("sources-full.local.json", "sources.holdout.json", "private.local.json",
                         "dev.json", "HOLDOUT.JSON", "edges.json", "rate-summary.json",
                         "whole.json", "custom-report.Json", "key.private.json",
                         ".env", ".env.release", "run.jsonl", "v1-validation.tar.xz",
                         "listen.html", "discrete.zip", "apac-audition.json",
                         "APAC-0.3.0-Audition-Discrete-CAF.zip", "scores.csv", "secret.caf", "pcm.f32le"):
                with self.subTest(name=name):
                    item = root / "nested" / name
                    item.touch()
                    with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                        package_cli.check_distribution(root, argparse.ArgumentParser())
                    item.unlink()
            for name in (".env.example", ".env.sample", "v1-validation-public.tar.xz",
                         "SHA256SUMS", "mapac-enc-v0.3.0-aarch64-apple-darwin.tar.gz"):
                (root / name).touch()
            package_cli.check_distribution(root, argparse.ArgumentParser())

    @unittest.skipUnless(os.name == "posix", "requires symbolic links")
    def test_link_cannot_hide_a_private_report_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            public = root / "dist"
            public.mkdir()
            private = root / "private"
            private.mkdir()
            (private / "holdout.json").touch()
            (public / "reports").symlink_to(private, target_is_directory=True)
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                package_cli.check_distribution(public, argparse.ArgumentParser())

    @patch.object(package_cli, "command")
    def test_private_manifest_cannot_share_package_directory(self, command):
        with tempfile.TemporaryDirectory() as tmp:
            manifest = Path(tmp) / "sources.local.json"
            manifest.write_text("[]")
            err = io.StringIO()
            with patch("sys.argv", ["package_cli.py", "--out-dir", tmp]), redirect_stderr(err):
                with self.assertRaises(SystemExit) as error:
                    package_cli.main()
            self.assertEqual(error.exception.code, 2)
            self.assertIn("private source manifest", err.getvalue())
            self.assertEqual(list(Path(tmp).iterdir()), [manifest])
            command.assert_not_called()

    @patch.dict(os.environ, CARGO_BUILD_TARGET="x86_64-apple-darwin")
    @patch.object(package_cli, "command")
    def test_build_uses_host_even_with_a_runnable_cross_target(self, command):
        host = "aarch64-apple-darwin"
        compiler = f"rustc 1.98.0\nhost: {host}\n"
        binary = Path("shared") / host / "release" / "mapac-enc"
        event = dict(reason="compiler-artifact", target=dict(name="mapac-enc"), executable=str(binary))
        command.side_effect = [compiler, json.dumps(event)]

        self.assertEqual(package_cli.build_host_cli(), (compiler, host, binary))
        build = command.call_args.args
        self.assertEqual(build[:2], ("cargo", "build"))
        self.assertEqual(build[build.index("--target") + 1], host)


if __name__ == "__main__":
    unittest.main()
