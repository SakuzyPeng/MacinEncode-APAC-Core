"""One immutable candidate grid for measurements, validation and publication."""
import json
from pathlib import Path

from corpus import FAMILIES, check

DEFAULT = Path(__file__).with_name('rate_targets.json')


def add_policy(parser):
    parser.add_argument('--policy', type=Path, default=DEFAULT,
                        help='candidate grid with the original quality gates (default: v1)')


def load(path=DEFAULT):
    policy = json.loads(path.read_bytes())
    original = json.loads(DEFAULT.read_bytes())
    check(isinstance(policy.get('profile'), str) and policy['profile']
          and policy['quality'] == original['quality'], 'missing profile or changed quality gates')
    if policy['profile'] == original['profile']:
        check(policy == original, 'modified v1 candidate grid')
    check(set(policy['bps']) == set(map(str, FAMILIES)), 'incomplete candidate grid')
    for points in policy['bps'].values():
        check(isinstance(points, list) and points
              and all(type(p) is int and 0 < p <= 4294967295 for p in points)
              and sorted(set(points)) == points, 'expected distinct increasing bitrates')
    return policy


def select(policy, programmes, requested):
    selections = {}
    for row in programmes:
        grid = policy['bps'][str(row['channels'])]
        points = list(range(len(grid))) if requested is None else requested
        check(points and all(type(i) is int and 0 <= i < len(grid) for i in points)
              and len(set(points)) == len(points), 'invalid candidate index for selected layout')
        selections[row['id']] = points
    return selections
