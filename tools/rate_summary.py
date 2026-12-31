#!/usr/bin/env python3
"""Aggregate complete holdout runs without discarding unsuccessful rate points."""
import argparse
from collections import defaultdict
from itertools import product
import json
import math
from pathlib import Path

from corpus import RATES, check, digest, private_report, records, run_cli
from qualify_rate import ROOT, policy_files
import rate_policy
from verify_modes import method


def metric(record, key, nullable=False):
    check(key in record, f'missing measurement: {key}')
    value = record[key]
    if nullable and value is None:
        return None
    check(type(value) in (int, float) and math.isfinite(value), f'invalid measurement: {key}')
    return value


def measured_failures(row, met, limits, gates):
    """Independently apply the frozen gates to the saved measurements."""
    failures = []
    if row['decoder_mismatches']:
        failures.append('decoder tolerance')
    total = metric(row, 'snr_db', nullable=True)
    for ch, speaker in enumerate(row['speakers']):
        source = metric(speaker, 'rms_source')
        error = metric(speaker, 'rms_error')
        peak = metric(speaker, 'peak_error')
        check(min(source, error, peak) >= 0, "negative PCM magnitude")
        rust = metric(speaker, 'snr_db', nullable=True)
        native = metric(speaker, 'native_snr_db', nullable=True)
        if source == 0:
            if peak or error:
                failures.append(f'{ch}: silent speaker')
        else:
            # Null denotes an exact reconstruction for that decoder.
            check(error == 0 or rust is not None or native is not None, "missing channel SNR")
            check(total is not None or rust is None, "missing programme SNR")
            if error > limits['near_silent_rms'] and any(
                    v is not None and v < gates['channel_snr_db'] for v in (rust, native)):
                failures.append(f'{ch}: channel SNR')
        # A quiet channel can still contain an active block. The converse
        # is guaranteed when the whole-channel RMS exceeds the activity floor.
        if (source >= limits['min_active_rms'] or 'p01_block_db' in speaker
                or 'worst_block_db' in speaker):
            p01 = metric(speaker, 'p01_block_db', nullable=True)
            if p01 is not None and p01 < gates['p01_block_db']:
                failures.append(f'{ch}: active blocks')
        if source >= limits['min_band_rms']:
            band = metric(speaker, 'worst_band_db')
            check(band >= 0., "negative absolute band error")
            if band > gates['band_error_db']:
                failures.append(f'{ch}: band energy')
    if total is not None and total < gates['total_snr_db']:
        failures.append('program SNR')
    if not met:
        failures.append('bitrate')
    return failures


def mode_summary(rows, mode, preroll, near_silent_rms):
    group = [r for r in rows if r['mode'] == mode and r['preroll'] == preroll]
    speakers = [s for r in group for s in r['speakers']]
    # A quiet speaker may pass on absolute error. Do not represent that
    # exception as a high SNR, or include perfect reconstructions as zeros.
    scored = [s for s in speakers if s['rms_error'] > near_silent_rms]
    channel_scores = [s[k] for s in scored for k in ('snr_db', 'native_snr_db')
                      if s[k] is not None]
    return dict(mode=mode, preroll=preroll, cases=len(group),
                passes=sum(r['passed'] for r in group),
                min_actual_bps=min(r['actual_bps'] for r in group),
                max_actual_bps=max(r['actual_bps'] for r in group),
                min_deviation_percent=min(r['deviation_percent'] for r in group),
                max_deviation_percent=max(r['deviation_percent'] for r in group),
                minimum_snr_db=min((r['snr_db'] for r in group
                                    if r['snr_db'] is not None), default=None),
                minimum_scored_channel_snr_db=min(channel_scores, default=None),
                minimum_p01_db=min((s['p01_block_db'] for s in speakers
                                    if s.get('p01_block_db') is not None), default=None),
                worst_band_db=max((s['worst_band_db'] for s in speakers
                                   if s.get('worst_band_db') is not None), default=None))


def summarize(paths, expected_ids=None, *, sources=None, policy_path=rate_policy.DEFAULT):
    policy = rate_policy.load(policy_path)
    limits = json.loads((ROOT/'thresholds.json').read_text())
    quiet = limits['near_silent_rms']
    fingerprint = method(policy_files(policy_path))
    builds = container = None
    hashes, subjects, tests = {}, {}, {}
    for path in paths:
        raw = path.read_bytes()
        lines = list(map(json.loads, raw.splitlines()))
        check(len(lines) >= 3, "empty or incomplete run")
        header, rows, footer = lines[0], lines[1:-1], lines[-1]
        check(header['split'] == 'holdout' and header['profile'] == policy['profile']
              and header['method'] == fingerprint, "different method or development run")
        check(footer.get('complete') and footer['cases'] == len(rows)
              and footer['failed'] == sum(not row['passed'] for row in rows), "bad run totals")
        if builds is None:
            builds, container = header['builds'], header['container']
        check(header['builds'] == builds and header['container'] == container, "mixed builds or container")
        selection = header['points']
        if isinstance(selection, list):
            selection = {uid: selection for uid in header['ids']}
        check(set(selection) == set(header['ids']) and len(selection) == len(header['ids'])
              and all(p and len(set(p)) == len(p) for p in selection.values()),
              "invalid selections")
        expected = {(uid, m, pre, i) for uid, points in selection.items()
                    for m, pre, i in product(header['modes'], header['preroll'], points)}
        for row in rows:
            uid, n, rate = row['id'], row['channels'], row['rate']
            check(rate in RATES and str(n) in policy['bps'] and row.get('kind') in ('pcm', 'apac'),
                  "invalid programme format")
            identity = (rate, n, row['kind'], row['input_sha256'], row['valid_frames'])
            check(subjects.setdefault(uid, identity) == identity, "source changed between runs")
            points = policy['bps'][str(n)]
            check(row['target_bps'] in points and row['container'] == container, "unexpected mode")
            point = points.index(row['target_bps'])
            key = (uid, row['mode'], row['preroll'], point)
            check(key in expected and key not in tests, "unexpected or repeated result")
            expected.remove(key)
            goal = row['target_bps']*row['valid_frames']
            measured = 8*row['payload_bytes']*rate
            check(goal > 0 and measured > 0 and len(row.get('speakers', [])) == n,
                  "incomplete programme measurements")
            met = 50*abs(measured-goal) <= goal
            check(abs(row['actual_bps'] - measured/row['valid_frames']) < 1e-5 and
                  abs(row['deviation_percent'] - 100*(measured-goal)/goal) < 1e-7,
                  "rate statistics disagree with measured packets")
            failures = measured_failures(row, met, limits, policy['quality'])
            check(row['met'] is met and row['passed'] is (not failures)
                  and row['failures'] == failures, "contradictory result")
            tests[key] = row
        check(not expected, "missing result")
        hashes[digest(raw)] = header['ids']

    check(subjects and (expected_ids is None or set(subjects) == set(expected_ids)),
          "missing or extra programme")
    if sources is not None:
        expected = {r['id']: (r['rate'], r['channels'], r['kind']) for r in sources}
        check(subjects.keys() == expected.keys(), "missing or extra programme")
        check(all(identity[:3] == expected[uid] for uid, identity in subjects.items()),
              "programme format differs from source manifest")
    check(len({s[3] for s in subjects.values()}) == len(subjects), "duplicate input recording")
    by_format = defaultdict(list)
    for uid, (rate, channels, *_) in sorted(subjects.items()):
        by_format[rate, channels].append(uid)
    recommendations = []
    for (rate, n), ids in sorted(by_format.items()):
        points = []
        for i, bps in enumerate(policy['bps'][str(n)]):
            keys = list(product(ids, ['file', 'stream'], [False, True], [i]))
            check(all(k in tests for k in keys), "need both input modes and both preroll settings")
            rows = [tests[k] for k in keys]
            failures = [dict(id=row['id'], mode=row['mode'], preroll=row['preroll'],
                             checks=row['failures']) for row in rows if not row['passed']]
            points.append(dict(bps=bps, cases=len(rows), failed=failures,
                               modes=[mode_summary(rows, mode, pre, quiet)
                                      for mode, pre in product(['file', 'stream'], [False, True])],
                               worst_deviation_percent=max(abs(r['deviation_percent']) for r in rows),
                               minimum_snr_db=min((r['snr_db'] for r in rows
                                                   if r['snr_db'] is not None), default=None)))
        recommended = next((pt for pt in points if not pt['failed']), None)
        by_mode = {mode: next((pt['bps'] for pt in points
                               if not any(f['mode'] == mode for f in pt['failed'])), None)
                   for mode in ['file', 'stream']}
        recommendations.append(dict(rate=rate, channels=n, ids=ids, points=points,
                                    lowest_bps_by_mode=by_mode,
                                    lowest_common_bps=recommended['bps'] if recommended else None))
    return dict(profile=policy['profile'], method=fingerprint, builds=builds, container=container, runs=hashes,
                cases=len(tests), passes=sum(v['passed'] for v in tests.values()),
                rate_misses=sum(not v['met'] for v in tests.values()),
                decoder_mismatches=sum(v['decoder_mismatches'] for v in tests.values()),
                max_abs=max(v['decoder_max_abs'] for v in tests.values()),
                recommendations=recommendations)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('reports', nargs='+', type=Path)
    parser.add_argument('--sources', type=Path, help='verify coverage of the entire holdout set')
    parser.add_argument('--out', type=Path, required=True)
    rate_policy.add_policy(parser)
    args = parser.parse_args()
    sources = records(args.sources, 'holdout') if args.sources else None
    result = summarize(args.reports, sources=sources, policy_path=args.policy)
    with private_report(args.out) as f:
        json.dump(result, f, indent=2, allow_nan=False)
        f.write('\n')
    for row in result['recommendations']:
        print(row['rate'], 'Hz', row['channels'], 'channels:', row['lowest_common_bps'])
    print(result['passes'], 'of', result['cases'], 'passed all gates')


if __name__ == '__main__':
    run_cli(main)
