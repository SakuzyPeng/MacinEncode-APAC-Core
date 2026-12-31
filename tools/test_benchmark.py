"""Local, generated inputs only. No Apple encoder required."""

from pathlib import Path
import struct
import tempfile
import unittest

from benchmark_apple import GRID, packet_table
from corpus import VerificationError, tag


class AppleTests(unittest.TestCase):
    def test_independent_priming_and_real_packet_bytes(self):
        def chunk(name, body):
            return struct.pack(">4sq", name, len(body)) + body

        data = (
            b"caff\x00\x01\x00\x00"
            + chunk(b"desc", struct.pack(">d4s5I", 48000, b"apac", 0, 0, 1024, 2, 0))
            + chunk(b"chan", struct.pack(">3I", tag(2), 0, 0))
            + chunk(b"free", bytes(39))
            + chunk(b"pakt", struct.pack(">qqii", 3, 1000, 2048, 24) + b"\x81\x00\x02\x03")
            + chunk(b"data", bytes(4) + b"\x80" + bytes(127) + b"\x40\0\x40\0\0")
        )
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "apple.caf"
            path.write_bytes(data)
            info = packet_table(path, 48000, 2, 1000)
            self.assertEqual(info["payload_bytes"], 133)
            self.assertEqual(info["priming_frames"], 2048)
            self.assertEqual(info["refreshes"], 1)
            with self.assertRaises(VerificationError):
                packet_table(path, 48000, 2, 999)
            path.write_bytes(data[:-1])
            with self.assertRaises(VerificationError):
                packet_table(path, 48000, 2, 1000)
        self.assertEqual(sum(map(len, GRID.values())), 24)


class PairTests(unittest.TestCase):
    def test_extra_bits_or_lfe_improvement_cannot_pass(self):
        import json
        from compare_rate import RULES, compare, pair

        rules = json.loads(RULES.read_bytes())
        speaker = dict(snr_db=41, rms_source=0.2, rms_error=0.001, p01_block_db=30)
        a = dict(
            id="D",
            rate=48000,
            channels=2,
            input_sha256="same",
            valid_frames=48000,
            mode="file",
            container="caf",
            preroll=False,
            target_bps=192000,
            kind="pcm",
            actual_bps=192000,
            payload_bytes=24000,
            met=True,
            passed=True,
            decoder_mismatches=0,
            snr_db=38,
            full_range=dict(core_snr_db=38),
            speakers=[speaker, speaker],
        )
        self.assertFalse(pair(a, dict(a, payload_bytes=24480), rules)["matched"])
        self.assertTrue(
            pair(a, dict(a, speakers=[speaker, dict(speaker, snr_db=35)]), rules)["regressions"]
        )
        self.assertFalse(compare({1: a}, {1: dict(a, snr_db=55)}, rules)["passed"])
        with self.assertRaises(VerificationError):
            pair(a, dict(a, mode="stream"), rules)


class CurveTests(unittest.TestCase):
    def test_missing_mismatched_and_private_fields(self):
        import json
        from rd_curves import collect, panel

        header = dict(builds={}, strategy=None, preroll=True, system_build="build", grid="test")
        scores = dict(actual_bps=268000, full_range=dict(core_snr_db=32.0))
        point = dict(
            id="<private>",
            kind="pcm",
            channels=2,
            rate=48000,
            requested_bps=256000,
            apple=scores,
            test=scores,
            matched=True,
        )
        failed = dict(point, requested_bps=128000, error="private name")
        different = dict(point, requested_bps=192000, matched=False)
        footer = dict(complete=True, cases=3, failed=1)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "rd.jsonl"
            path.write_text("\n".join(map(json.dumps, [header, point, failed, different, footer])))
            group, rows = next(iter(collect([path]).items()))
            html = panel(group, rows, 1)
            self.assertNotIn("private", html)
            self.assertEqual(html.count("<circle"), 2)
            self.assertIn("未配对", html)
            with self.assertRaises(VerificationError):
                collect([path, path])
