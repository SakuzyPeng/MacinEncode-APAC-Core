"""Compare exact programme pairs without equating nominal bitrate with payload."""
import argparse
from collections import defaultdict
from itertools import product
import json
import math
from pathlib import Path
from statistics import median

from corpus import check, private_report, records, run_cli
from rate_summary import summarize
from rate_policy import DEFAULT

RULES = DEFAULT.with_name('comparison.json')


def read_rows(paths, sources, policy):
    summary = summarize(paths, sources=sources, policy_path=policy)
    rows = {}
    for path in paths:
        for line in path.read_bytes().splitlines()[1:-1]:
            row = json.loads(line)
            key = (row['id'], row['mode'], row['preroll'], row['target_bps'])
            check(key not in rows, 'duplicate rate case')
            rows[key] = row
    return summary, rows


def difference(a, b):
    return b-a if a is not None and b is not None else None


def pair(a, b, rules):
    identity = ['id', 'rate', 'channels', 'input_sha256', 'valid_frames', 'mode',
                'preroll', 'container', 'target_bps', 'kind']
    check(all(a[k] == b[k] for k in identity), 'different source or settings')
    delta = b['payload_bytes']/a['payload_bytes'] - 1
    row = {k: a[k] for k in identity if k != 'input_sha256'}
    row.update(rate_delta=delta, matched=abs(delta) <= rules['pair_tolerance'],
               baseline=a['actual_bps'], candidate=b['actual_bps'],
               core_db=difference(a['full_range']['core_snr_db'], b['full_range']['core_snr_db']),
               overall_db=difference(a['snr_db'], b['snr_db']), regressions=[])
    if not b['met'] or b['decoder_mismatches'] or (a['passed'] and not b['passed']):
        row['regressions'].append('rate, decoder or previous passing point')
    for i, (x, y) in enumerate(zip(a['speakers'], b['speakers'], strict=True)):
        if x['rms_source'] == 0 and y['peak_error']:
            row['regressions'].append(f'{i}: silence')
        for key, loss in [('snr_db', 'channel_loss_db'), ('p01_block_db', 'p01_loss_db')]:
            change = difference(x.get(key), y.get(key))
            if change is not None and change < -rules[loss] and y['rms_error'] > 1.e-6:
                row['regressions'].append(f'{i}: {key}')
        if x['rms_source'] < 1e-4 and y['rms_error'] > max(1e-6, x['rms_error']*1.25):
            row['regressions'].append(f'{i}: weak residual')
        if y.get('worst_band_db', 0.) > max(1.5, x.get('worst_band_db', 0.)+rules['band_loss_db']):
            row['regressions'].append(f'{i}: band energy')
    return row


def compare(base, test, rules):
    check(base and base.keys() == test.keys(), 'different rate matrices')
    rows = [pair(base[key], test[key], rules) for key in sorted(base)]
    grouped = defaultdict(list)
    required = rules['primary_bps']
    for row in rows:
        if row['rate'] == 48000 and row['target_bps'] in required.get(str(row['channels']), []):
            check(row['core_db'] is not None and math.isfinite(row['core_db']), 'missing core score')
            if row['matched']:
                grouped[row['channels'], row['mode'], row['preroll']].append(row['core_db'])
    groups = [dict(channels=n, mode=m, preroll=p, cases=len(vals), median_db=median(vals))
              for (n,m,p), vals in sorted(grouped.items())]
    complete = all((int(n), m, p) in grouped for n,m,p in
                   product(required, ['file','stream'], [False,True]))
    gain = median(g['median_db'] for g in groups) if groups else None
    return dict(rows=rows, groups=groups, median_db=gain, complete=complete,
                passed=complete and gain >= rules['core_improvement_db']
                and all(g['median_db'] >= -rules['group_loss_db'] for g in groups)
                and all(r['matched'] and not r['regressions'] for r in rows))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--baseline', type=Path, nargs='+', required=True)
    p.add_argument('--candidate', type=Path, nargs='+', required=True)
    p.add_argument('--sources', type=Path, required=True)
    p.add_argument('--policy', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    manifest = records(a.sources, 'holdout')
    old, x = read_rows(a.baseline, manifest, a.policy)
    new, y = read_rows(a.candidate, manifest, a.policy)
    check(old['method'] == new['method'] and old['builds']['mapac'] == new['builds']['mapac'],
          'different measurement method or decoder')
    rules = json.loads(RULES.read_bytes())
    result = compare(x, y, rules)
    with private_report(a.out) as out:
        json.dump(dict(result, rules=rules, baseline=old['builds'], candidate=new['builds']),
                  out, allow_nan=False, indent=2)
    print(len(result['rows']), 'pairs, median core delta', result['median_db'],
          'passed', result['passed'])
    return int(not result['passed'])


if __name__ == '__main__':
    run_cli(main)
