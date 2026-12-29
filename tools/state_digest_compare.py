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
    """Read running tick records (with any indented detail lines) and count frozen random moves.

    Every level has its own random, so a move is counted against the same level's last record.
    """
    running, frozen_moves, last_random = [], 0, {}
    current = None
    with open(path) as handle:
        for raw in handle:
            line = raw.rstrip('\n')
            if line.startswith('tick='):
                fields = dict(part.split('=', 1) for part in line.split())
                dim, level_random = fields.get('dim'), fields.get('level_random')
                if fields.get('run') == '1':
                    current = {'fields': fields, 'details': {}}
                    running.append(current)
                else:
                    current = None
                    if dim in last_random and level_random != last_random[dim]:
                        frozen_moves += 1
                last_random[dim] = level_random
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


def _random_components(lines):
    # The producer hashes only entities with a random, in traversal order,
    # and only their ID and random words, not their entity rank or kind.
    components = []
    for line in lines:
        fields = dict(_parse_fields(line))
        random = fields.get('random')
        if 'id' in fields and random is not None and random.startswith('Some('):
            components.append((_detail_key(line), fields['id'], random))
    return components


def _first_differing_random(lines_a, lines_b, *, empty_a, empty_b):
    components_a = _random_components(lines_a)
    components_b = _random_components(lines_b)
    if (not components_a and not empty_a) or (not components_b and not empty_b):
        return None
    for idx in range(max(len(components_a), len(components_b))):
        if idx >= len(components_a):
            return f'{components_b[idx][0]} (only in B)'
        if idx >= len(components_b):
            return f'{components_a[idx][0]} (only in A)'
        ka, id_a, random_a = components_a[idx]
        kb, id_b, random_b = components_b[idx]
        key = ka if ka == kb else f'{ka} vs {kb}'
        if id_a != id_b:
            return f'{key} (id: {id_a} vs {id_b})'
        if random_a != random_b:
            # When the entity ranks differ, identify the shared ID explicitly.
            identity = '' if ka == kb else f'id: {id_a}, '
            return f'{key} ({identity}random: {random_a} vs {random_b})'
    return None


def first_differing_component(group, details_a, details_b, *, empty_a=False, empty_b=False):
    """Return a human-readable description of the first differing detail entry/field for `group`."""
    tag = DETAIL_PREFIX.get(group)
    if tag is None:
        return None
    lines_a = details_a.get(tag, [])
    lines_b = details_b.get(tag, [])
    if group == 'randoms':
        return _first_differing_random(lines_a, lines_b, empty_a=empty_a, empty_b=empty_b)
    if (not lines_a and not empty_a) or (not lines_b and not empty_b):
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
    for row in a + b:
        present_keys.update(row['fields'].keys())
    # Game time and level first: rows are paired by position, so these say whether a pair is the same tick at all.
    active_groups = [g for g in ['tick', 'dim'] + GROUPS if g not in ignored and g in present_keys]

    per_group = []
    earliest = None
    same = True
    for group in active_groups:
        diff = [t for t in ticks if a[t]['fields'].get(group) != b[t]['fields'].get(group)]
        if diff:
            same = False
            t = diff[0]
            value_a = a[t]['fields'].get(group)
            value_b = b[t]['fields'].get(group)
            comp = first_differing_component(
                group, a[t]['details'], b[t]['details'],
                empty_a=(value_a or '').startswith('0:'),
                empty_b=(value_b or '').startswith('0:'),
            )
            info = {
                'group': group,
                'count': len(diff),
                'step': t + 1,
                'tick': a[t]['fields']['tick'],
                'a': value_a,
                'b': value_b,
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
