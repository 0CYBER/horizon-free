#!/usr/bin/env python3
"""Compares two state digests step by step and names the first differing step, group, and component."""
import argparse
import re
import sys

GROUPS = [
    'entities',
    'randoms',
    'block_entities',
    'players',
    'seats',
    'retained',
    'level_random',
    'counters',
    'scheduled',
]

DETAIL_PREFIX = {
    'entities': 'e',
    'randoms': 'e',
    'block_entities': 'be',
    'players': 'p',
    'seats': 's',
    'retained': 'r',
}

_FIELD_RE = re.compile(r'([A-Za-z_][A-Za-z0-9_]*)=((?:\[[^\]]*\]|\([^)]*\)|[^\s])+)')


def read(path):
    """Read running tick records (with any indented detail lines) and count frozen random moves."""
    running, frozen_moves, last_random = [], 0, None
    current = None
    with open(path) as handle:
        for raw in handle:
            line = raw.rstrip('\n')
            if line.startswith('tick='):
                fields = dict(part.split('=', 1) for part in line.split())
                if fields.get('run') == '1':
                    current = {'fields': fields, 'details': {}}
                    running.append(current)
                else:
                    current = None
                    if last_random is not None and fields.get('level_random') != last_random:
                        frozen_moves += 1
                last_random = fields.get('level_random')
            elif current is not None and line.startswith('  '):
                stripped = line.strip()
                if not stripped or stripped.startswith('cost_total_ns='):
                    continue
                tag = stripped.split(None, 1)[0]
                current['details'].setdefault(tag, []).append(stripped)
    return running, frozen_moves


def _detail_key(line):
    parts = line.split()
    if not parts:
        return ''
    tag = parts[0]
    if tag == 'e' and len(parts) >= 3:
        return f'{tag} {parts[1]} {parts[2]}'
    if tag == 'be':
        m = re.match(r'(be \([^)]*\))', line)
        if m:
            return m.group(1)
    if len(parts) >= 2:
        return f'{tag} {parts[1]}'
    return tag


def _parse_fields(line):
    return [(m.group(1), m.group(2)) for m in _FIELD_RE.finditer(line)]


def first_differing_component(group, details_a, details_b):
    """Return a human-readable description of the first differing detail entry/field for `group`."""
    tag = DETAIL_PREFIX.get(group)
    if tag is None:
        return None
    lines_a = details_a.get(tag, [])
    lines_b = details_b.get(tag, [])
    if not lines_a or not lines_b:
        return None

    for idx in range(max(len(lines_a), len(lines_b))):
        if idx >= len(lines_a):
            return f'{_detail_key(lines_b[idx])} (only in B)'
        if idx >= len(lines_b):
            return f'{_detail_key(lines_a[idx])} (only in A)'
        la, lb = lines_a[idx], lines_b[idx]
        if la == lb:
            continue
        ka, kb = _detail_key(la), _detail_key(lb)
        if ka != kb:
            return f'{ka} vs {kb}'
        fa = dict(_parse_fields(la))
        fb = dict(_parse_fields(lb))
        if group == 'randoms':
            if fa.get('id') != fb.get('id') and (fa.get('random') != 'None' or fb.get('random') != 'None'):
                return f'{ka} (id: {fa.get("id")} vs {fb.get("id")})'
            if fa.get('random') != fb.get('random'):
                return f'{ka} (random: {fa.get("random")} vs {fb.get("random")})'
            continue
        diffs = []
        seen = []
        for k, _ in _parse_fields(la):
            if k not in seen:
                seen.append(k)
        for k, _ in _parse_fields(lb):
            if k not in seen:
                seen.append(k)
        for k in seen:
            if fa.get(k) != fb.get(k):
                diffs.append(f'{k}: {fa.get(k)} vs {fb.get(k)}')
        if diffs:
            return f'{ka} ({", ".join(diffs[:3])})'
        return f'{ka}: {la} vs {lb}'
    return None


def compare_digests(a, b, ignore_groups=()):
    """Compare two parsed digest sequences and return (same, earliest, per_group, missing)."""
    ignored = set(ignore_groups)
    ticks = range(min(len(a), len(b)))
    missing = not a or not b or len(a) != len(b)
    present_keys = set()
    for row in a[:1] + b[:1]:
        present_keys.update(row['fields'].keys())
    active_groups = [g for g in GROUPS if g not in ignored and g in present_keys]

    per_group = []
    earliest = None
    same = True
    for group in active_groups:
        diff = [t for t in ticks if a[t]['fields'].get(group) != b[t]['fields'].get(group)]
        if diff:
            same = False
            t = diff[0]
            comp = first_differing_component(group, a[t]['details'], b[t]['details'])
            info = {
                'group': group,
                'count': len(diff),
                'step': t + 1,
                'tick': a[t]['fields']['tick'],
                'a': a[t]['fields'].get(group),
                'b': b[t]['fields'].get(group),
                'component': comp,
            }
            per_group.append(info)
            if earliest is None or info['step'] < earliest['step']:
                earliest = info
        else:
            per_group.append({'group': group, 'count': 0})
    return same and not missing, earliest, per_group, missing


def parse_args(argv):
    parser = argparse.ArgumentParser(
        description='Compare two state digests step by step and name the first differing group/component.'
    )
    parser.add_argument('a', help='First digest file')
    parser.add_argument('b', help='Second digest file')
    parser.add_argument(
        '--ignore-group',
        action='append',
        default=[],
        help='Group name to skip during comparison (repeatable)',
    )
    return parser.parse_args(argv)


def main(argv=None):
    args = parse_args(sys.argv[1:] if argv is None else argv)
    (a, fa), (b, fb) = read(args.a), read(args.b)
    if a and b:
        print(
            f'running ticks: {len(a)} vs {len(b)}, '
            f'game time {a[0]["fields"]["tick"]}..{a[-1]["fields"]["tick"]} vs '
            f'{b[0]["fields"]["tick"]}..{b[-1]["fields"]["tick"]}'
        )
    else:
        print(f'no running records in one or both captures: {len(a)} vs {len(b)}')
        return 1
    print(f'frozen ticks that moved the level random: {fa} vs {fb}')

    ok, earliest, per_group, _missing = compare_digests(a, b, args.ignore_group)
    for info in per_group:
        group = info['group']
        if info['count']:
            print(
                f'{group:15} DIFFERS on {info["count"]} steps, '
                f'first step {info["step"]} (tick {info["tick"]}): {info["a"]} vs {info["b"]}'
            )
            if info['component']:
                print(f'  first differing component: {info["component"]}')
        else:
            print(f'{group:15} identical')
    if earliest is not None:
        line = f'earliest differing group: {earliest["group"]} at step {earliest["step"]} (tick {earliest["tick"]})'
        if earliest['component']:
            line += f' ({earliest["component"]})'
        print(line)
    print('IDENTICAL' if ok else 'DIFFERENT')
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
