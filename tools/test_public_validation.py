import hashlib
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

from corpus import VerificationError
from public_validation import publish


class PublicValidationTests(unittest.TestCase):
    def test_private_fields_and_tar_metadata_do_not_escape(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            secret = dict(id="PrivateCase", start=12345, frames=654321, input_sha256="a"*64,
                          path="private/stem.wav", extra={"nested": "private"})
            row = dict(secret, failures=[], kind="program")
            for name in ("dev", "holdout", "edges"):
                (root / (name + ".json")).write_text(json.dumps(
                    dict(secret, cases=1, failures=0, passed=True, results=[row])))
            points = [dict(secret, bps=b, cases=4, failed=[secret] if b == 128000 else [])
                      for b in (128000, 192000, 256000)]
            group = dict(secret, rate=48000, channels=1, points=points, lowest_common_bps=192000)
            rates = dict(secret, cases=12, passes=11, recommendations=[group])
            source = root / "rate-summary.json"
            with self.assertRaises(VerificationError):
                publish(root, root/"missing.tar.xz", require_rates=True)
            empty = dict(points[1], cases=0)
            invalid = dict(rates, cases=8, passes=7, recommendations=[
                dict(group, points=[points[0], empty, points[2]])])
            source.write_text(json.dumps(invalid))
            with self.assertRaises(VerificationError):
                publish(root, root/"empty.tar.xz")
            source.write_text(json.dumps(rates))
            dest = root / "public.tar.xz"
            publish(root, dest)
            with tarfile.open(dest) as archive:
                self.assertEqual(archive.getnames(), ["summary.json", "SHA256SUMS"])
                for m in archive:
                    self.assertFalse(m.uname or m.gname or m.mtime or m.pax_headers)
                data = archive.extractfile("summary.json").read()
                checksum = hashlib.sha256(data).hexdigest()
                self.assertEqual(archive.extractfile("SHA256SUMS").read(),
                                 f"{checksum}  summary.json\n".encode())
            for value in (b"private", b"12345", b"654321", b"a"*64, b"sha256", b"start"):
                self.assertNotIn(value, data.lower())
            self.assertEqual(json.loads(data)["target"]["passes"], 11)
            with self.assertRaises(FileExistsError):
                publish(root, dest)
            group["lowest_common_bps"] = 128000
            source.write_text(json.dumps(rates))
            with self.assertRaises(VerificationError):
                publish(root, root / "invalid.tar.xz")
            self.assertFalse((root / "invalid.tar.xz").exists())
