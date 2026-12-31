import base64
import json
from pathlib import Path
import tempfile
import struct
import unittest
import zipfile

import numpy as np

from corpus import VerificationError, write_caf
from package_listening import export
from prepare_listening import cartesian, equal_level
from reveal_listening import assess, read_ballot


class ListeningTests(unittest.TestCase):
    def test_rendering_coordinates_and_level(self):
        vectors = cartesian([(90, 0), (270, 0), (0, 90)])
        np.testing.assert_allclose(vectors, [[0, 1, 0], [0, -1, 0], [0, 0, 1]], atol=1e-12)
        x = np.array([[1.0, 2.0], [-1.0, 0.0]])
        output, _ = equal_level([x, 2 * x, x / 2])
        for signal in output:
            self.assertLessEqual(np.abs(signal).max(), 0.901)
            np.testing.assert_array_equal(signal, output[0])
        with self.assertRaises(VerificationError):
            equal_level([x, np.zeros_like(x)])

    def test_blind_ballot_must_match_exactly(self):
        trials = [
            dict(trial=i, channels=n, token=str(i), bps=n * 64000)
            for i, n in enumerate([2, 6, 12], 1)
        ]
        key = dict(keys=[dict(r, candidate="B") for r in trials])
        ballot = dict(
            device="headphones", answers=[dict(r, rating="未听出明显退化") for r in trials]
        )
        self.assertTrue(assess(key, ballot)["passed"])
        ballot["answers"][0]["rating"] = "B 明显较差"
        self.assertEqual(assess(key, ballot)["candidate_flagged"], [1])
        ballot["answers"][0]["rating"] = "无法判断"
        self.assertFalse(assess(key, ballot)["passed"])
        ballot["answers"][1]["token"] = "foreign"
        with self.assertRaises(VerificationError):
            assess(key, ballot)

    def test_archives_preserve_order_and_csv_keys(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            trials = []
            stereo = np.array([[0.25, -0.5], [0.5, 0.75]], dtype="<f4")
            with zipfile.ZipFile(root / "discrete.zip", "x") as z:
                for i, n in enumerate([2, 6, 12], 1):
                    clips = []
                    for j, label in enumerate("RAB", 1):
                        f = root / f"{i}-{label}.caf"
                        write_caf(f, np.tile(stereo / j, (1, n // 2)), 48000)
                        z.write(f, f.name)
                        clips.append(base64.b64encode((stereo / j).tobytes()).decode())
                    trials.append(
                        dict(
                            trial=i,
                            channels=n,
                            bps=64000 * n,
                            token=f"{i:016x}",
                            frames=2,
                            audio=clips,
                        )
                    )
            (root / "listen.html").write_text("const trials=" + json.dumps(trials) + ";")
            dest = root / "out"
            self.assertEqual(export(root, dest), 3)
            self.assertEqual(len(list(dest.glob("*.zip"))), 2)
            for archive in dest.glob("*.zip"):
                with zipfile.ZipFile(archive) as z:
                    self.assertEqual(len(z.namelist()), 12)
                    files = sorted(name for name in z.namelist() if name.endswith(".caf"))
                    self.assertEqual(len(files), 9)
                    for name in files:
                        data = z.read(name)
                        self.assertEqual(data[:4], b"caff")
                        self.assertEqual(struct.unpack_from(">d", data, 20)[0], 48000)
                        group = int(Path(name).name[:2])
                        n = 2 if "Headphones" in archive.name else trials[group - 1]["channels"]
                        self.assertEqual(struct.unpack_from(">I", data, 44)[0], n)
                        scale = "RAB".index(name[-5]) + 1
                        expected = np.tile(stereo / scale, (1, n // 2))
                        self.assertEqual(data[92:], expected.tobytes())
                    sheet = root / "scores.csv"
                    text = z.read(archive.stem + "/scores.csv").decode("utf-8-sig")
                    sheet.write_text(text.replace(",,,t-", ",未听出明显退化,,t-"), encoding="utf-8")
                    with self.assertRaises(VerificationError):
                        read_ballot(sheet)
                    ballot = read_ballot(sheet, "test")
                    self.assertTrue(
                        assess(dict(keys=[dict(t, candidate="B") for t in trials]), ballot)[
                            "passed"
                        ]
                    )
