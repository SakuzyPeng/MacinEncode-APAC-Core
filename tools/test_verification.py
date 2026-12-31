import hashlib
from itertools import product
import json
from pathlib import Path
import struct
import tempfile
import unittest

import numpy as np

from corpus import VerificationError, tag
from metrics import bands
from rate_metrics import BLOCK, BandEnergy, stats
from rate_summary import summarize
from qualify_rate import method, policy_files
import rate_policy
from verify_container import inspect


class PacketTests(unittest.TestCase):
    def caf(self, packets):
        def chunk(key, value):
            return key+struct.pack('>Q', len(value))+value

        desc = struct.pack('>d4s5I', 48000, b'apac', 0, 0, 1024, 2, 0)
        layout = struct.pack('>3I', tag(2), 0, 0)
        header = struct.pack('>2Q2I', len(packets), (len(packets)-1)*1024, 1024, 0)
        table = header+bytes(len(p) for p in packets)
        return (b'caff\0\1\0\0' + chunk(b'desc', desc)+chunk(b'chan', layout)
                + chunk(b'kuki', b'\0\0\0\x08dapa')+chunk(b'pakt', table)
                + chunk(b'data', bytes(4)+b''.join(packets)))

    def test_missing_moved_or_changed_copy(self):
        ordinary = b'\x40\0'
        refresh = b'\x88\0\x10'+ordinary+b'\0\0'
        payload = [ordinary]*75+[refresh]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'out.caf'

            def scan(packets):
                path.write_bytes(self.caf(packets))
                return inspect(path, 48000, 2, 75*1024, True)

            result = scan(payload)
            self.assertEqual(result['first_packet'], 75)
            self.assertEqual(result['payload_bytes'], 157)
            for wrong in ([ordinary]*76, [ordinary]*74+[refresh, ordinary],
                          [ordinary]*75+[refresh.replace(ordinary, b'\x41\0')]):
                with self.assertRaises(VerificationError):
                    scan(wrong)
            path.write_bytes(self.caf(payload)[:-1])
            with self.assertRaises(VerificationError):
                inspect(path, 48000, 2, 75*1024, True)


class ScoreTests(unittest.TestCase):
    def test_bounded_band_energy_matches_whole_signal(self):
        for n in [1, 1024, BLOCK-1, BLOCK, BLOCK+1, 2*BLOCK+448]:
            x = np.random.default_rng(18).normal(size=(n, 2))
            for rate in [44100, 48000]:
                energy = BandEnergy(rate, 2)
                for offset in range(0, n, BLOCK):
                    energy.add(x[offset:offset+BLOCK], offset+BLOCK >= n)
                expected = np.column_stack([bands(c, rate) for c in x.T])
                np.testing.assert_allclose(energy.power, expected, rtol=1e-12)

    def test_residual_spectrum_and_lfe_separation(self):
        with tempfile.TemporaryDirectory() as folder:
            x = np.ones((8000, 6), dtype='<f4') * np.sin(
                np.arange(8000)[:, None]*2*np.pi*750/48000).astype('<f4')
            y = x*.75
            y[:, 3] = 0
            src, coded = Path(folder)/'a', Path(folder)/'b'
            src.write_bytes(x.tobytes())
            coded.write_bytes(y.tobytes())
            report = stats((src, 0, None), (coded, 0, None), (coded, 0, None), 48000,
                           len(x), 6, json.loads(Path(__file__).with_name('thresholds.json').read_bytes()),
                           rate_policy.load()['quality'])
            self.assertAlmostEqual(report['full_range']['core_snr_db'], 20*np.log10(4), places=5)
            self.assertAlmostEqual(report['lfe']['snr_db'], 0)
            self.assertAlmostEqual(report['lfe']['error_fraction'], 16/21, places=5)
            self.assertEqual(len(report['speakers'][3]['band_snr_db']), 8)

    def test_one_bad_sample_after_block_boundary_and_silent_leak(self):
        root = Path(__file__).parent
        limits = json.loads((root/'thresholds.json').read_text())
        policy = json.loads((root/'rate_targets.json').read_text())
        x = np.zeros((BLOCK+512, 2), dtype='<f4')
        x[:, 0] = np.random.default_rng(284).uniform(-0.2, 0.2, len(x))
        with tempfile.TemporaryDirectory() as folder:
            def pcm(name, samples):
                path = Path(folder)/name
                raw = samples.tobytes()
                path.write_bytes(raw)
                return path, 0, hashlib.sha256(raw).hexdigest()

            ref = pcm('source', x)
            clean = stats(ref, ref, ref, 48000, len(x), 2, limits, policy['quality'])
            self.assertEqual(clean['failures'], [])
            x[BLOCK+73, 1] = 0.01
            bad = stats(ref, pcm('bad', x), ref, 48000, len(x), 2, limits, policy['quality'])
            self.assertEqual(bad['decoder_mismatches'], 1)
            self.assertEqual(bad['first_mismatch'], [BLOCK+73, 1])
            self.assertIn('1: silent speaker', bad['failures'])


class RecommendationTests(unittest.TestCase):
    def run_data(self, path=rate_policy.DEFAULT):
        policy = rate_policy.load(path)
        header = dict(split='holdout', profile=policy['profile'], method=method(policy_files(path)),
                      builds={'encoder': 'v1'}, ids=['B'], container='m4a',
                      preroll=[False, True], modes=['file', 'stream'], points={'B': list(range(len(policy['bps']['2'])))})
        rows = []
        for mode, pre, bps in product(header['modes'], header['preroll'], policy['bps']['2']):
            failure = mode == 'stream' and pre and bps == policy['bps']['2'][0]
            rows.append(dict(id='B', channels=2, rate=48000, kind='pcm', input_sha256='input',
                             valid_frames=384000, mode=mode, preroll=pre, container='m4a',
                             payload_bytes=bps, target_bps=bps, actual_bps=bps,
                             met=True, decoder_mismatches=0,
                             speakers=[dict(snr_db=41, native_snr_db=40, rms_source=.1,
                                            rms_error=.001, peak_error=.005,
                                            p01_block_db=23.5, worst_band_db=.6),
                                       dict(snr_db=12, native_snr_db=13, rms_source=4.e-7,
                                            rms_error=1.e-7, peak_error=5.e-7)],
                             deviation_percent=0., decoder_max_abs=0., snr_db=30 if failure else 40,
                             passed=not failure, failures=['program SNR'] if failure else []))
        footer = dict(complete=True, cases=len(rows), failed=1)
        return header, rows, footer

    def test_per_programme_grid_and_frozen_thresholds(self):
        path = Path(__file__).with_name('rate_targets_dev.json')
        policy = rate_policy.load(path)
        rows = [dict(id='A', channels=1), dict(id='B', channels=2)]
        self.assertEqual(rate_policy.select(policy, rows, None),
                         {'A': [0, 1, 2], 'B': [0, 1, 2, 3, 4]})
        for bad in [[0, 0], [3], [-1]]:
            with self.assertRaises(VerificationError):
                rate_policy.select(policy, rows, bad)
        with tempfile.TemporaryDirectory() as tmp:
            report = Path(tmp)/'test.jsonl'
            h, data, f = self.run_data(path)
            report.write_text('\n'.join(map(json.dumps, [h, *data, f])))
            self.assertEqual(summarize([report], policy_path=path)['cases'], 20)
            with self.assertRaises(VerificationError):
                summarize([report])
            policy['quality']['total_snr_db'] = 20
            report.write_text(json.dumps(policy))
            with self.assertRaises(VerificationError):
                rate_policy.load(report)

    def test_holdout_metadata_must_match_even_with_the_same_id(self):
        header, rows, footer = self.run_data()
        source = dict(id='B', rate=48000, channels=2, kind='pcm', start=100, frames=1024)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'report.jsonl'
            path.write_text('\n'.join(map(json.dumps, [header, *rows, footer])))
            # The manifest's short excerpt bounds do not apply to full recordings.
            self.assertEqual(summarize([path], sources=[source])['cases'], 12)
            for change in [dict(rate=44100), dict(channels=1), dict(kind='apac')]:
                with self.subTest(change=change), self.assertRaises(VerificationError):
                    summarize([path], sources=[source | change])
            with self.assertRaises(VerificationError):
                summarize([path], sources=[source, source | dict(id='C')])
            rows[0]['kind'] = 'apac'
            path.write_text('\n'.join(map(json.dumps, [header, *rows, footer])))
            with self.assertRaises(VerificationError):
                summarize([path])

    def test_quality_decisions_are_checked_against_the_measurements(self):
        header, rows, footer = self.run_data()
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'quality.jsonl'

            def verify(edited, totals=footer):
                path.write_text('\n'.join(map(json.dumps, [header, *edited, totals])))
                return summarize([path])

            # Leave the low programme SNR intact, change both flags and fix the totals.
            with self.assertRaises(VerificationError):
                verify([r | dict(passed=True, failures=[]) for r in rows], dict(footer, failed=0))

            good, quiet = rows[0]['speakers']
            for change in [dict(snr_db=27), dict(native_snr_db=27), dict(p01_block_db=17.9),
                           dict(worst_band_db=1.51), dict(snr_db=float('nan')),
                           dict(rms_source=0, snr_db=None, native_snr_db=None)]:
                with self.subTest(change=change), self.assertRaises(VerificationError):
                    verify([rows[0] | dict(speakers=[good | change, quiet]), *rows[1:]])

            silent = dict(rms_source=0, rms_error=0, peak_error=0, snr_db=None, native_snr_db=None)
            exact = good | dict(snr_db=None, native_snr_db=None, rms_error=0, peak_error=0,
                                p01_block_db=None, worst_band_db=0.)
            verify([rows[0] | dict(snr_db=None, speakers=[exact, silent]), *rows[1:]])
            boundary = good | dict(snr_db=28, native_snr_db=28, p01_block_db=18, worst_band_db=1.5)
            verify([rows[0] | dict(snr_db=35, speakers=[boundary, quiet]), *rows[1:]])

    def test_a_failed_mode_and_an_incomplete_run_cannot_be_recommended(self):
        header, rows, footer = self.run_data()
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'report.jsonl'

            def write(lines):
                path.write_text('\n'.join(map(json.dumps, lines)))

            write([header, *rows, footer])
            summary = summarize([path], ['B'])
            rec = summary['recommendations'][0]
            self.assertEqual(rec['lowest_common_bps'], 512000)
            self.assertEqual(rec['lowest_bps_by_mode'], {'file': 320000, 'stream': 512000})
            modes = rec['points'][0]['modes']
            self.assertEqual([r['passes'] for r in modes], [1, 1, 1, 0])
            self.assertEqual(modes[0]['minimum_scored_channel_snr_db'], 40)
            self.assertEqual(modes[0]['minimum_p01_db'], 23.5)
            self.assertEqual(modes[0]['worst_band_db'], .6)
            with self.assertRaises(VerificationError):
                summarize([path], ['B', 'C'])
            with self.assertRaises(VerificationError):
                summarize([path, path])
            write([header, *rows])
            with self.assertRaises(VerificationError):
                summarize([path])
            write([header, *[r for r in rows if r['passed']], dict(footer, cases=11, failed=0)])
            with self.assertRaises(VerificationError):
                summarize([path])
            for edit in [dict(deviation_percent=.1), dict(actual_bps=1), dict(speakers=[])]:
                write([header, rows[0] | edit, *rows[1:], footer])
                with self.assertRaises(VerificationError):
                    summarize([path])


if __name__ == '__main__':
    unittest.main()
