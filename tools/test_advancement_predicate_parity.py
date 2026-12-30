#!/usr/bin/env python3
"""Compare DistancePredicate and InputPredicate with the pinned game: the real
vanilla predicates (DistancePredicate over MinMaxBounds.Doubles factories;
InputPredicate over an Input) against Horizon's advancements::distance and
the player-input arm of advancements::entity, on float-rounding distance
boundaries and on every input field (predicates ask each field true and
false, the held inputs are given once as booleans and once as the Input flag
byte). The trigger dispatch around them (realms screens, mounts, tick
criteria) is not exercised; the unit and daily tests cover that."""
import json

try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab, oracle_harness as harness

# Input.STREAM_CODEC's flag bits, in the codec's own order (the $1 codec
# reads/writes one byte: forward 1, backward 2, left 4, right 8, jump 16,
# shift 32, sprint 64).
INPUT_FIELDS = ('forward', 'backward', 'left', 'right', 'jump', 'shift', 'sprint')
BITS = dict(zip(INPUT_FIELDS, (1, 2, 4, 8, 16, 32, 64)))
PREDICATE_FIELDS = ('forward', 'backward', 'left', 'right', 'jump', 'sneak', 'sprint')

EMPTY_INPUT = {'predicate': {}, 'held': dict.fromkeys(INPUT_FIELDS, False), 'flags': 0}
ZERO_DISTANCE = {'bounds': {}, 'a': [0.0, 0.0, 0.0], 'b': [0.0, 0.0, 0.0]}


def distance_cases():
    bounds = [
        {},
        {'x': {'max': 1.0}}, {'x': {'min': 1.0}}, {'x': {'min': 1.0, 'max': 1.0}},
        {'x': {'max': 0.9999999}}, {'x': {'max': 2.0}},
        {'y': {'max': 1.0}}, {'y': {'min': 1.0, 'max': 1.0}},
        {'z': {'max': 1.0}}, {'z': {'min': 0.5}}, {'z': {'max': 0.9999999}},
        {'horizontal': {'max': 1.0}}, {'horizontal': {'min': 1.5}},
        {'horizontal': {'min': 5.0, 'max': 5.0}}, {'horizontal': {'max': 4.999999}},
        {'absolute': {'max': 1.0}}, {'absolute': {'min': 1.5}},
        {'absolute': {'min': 3.0, 'max': 3.0}}, {'absolute': {'max': 5.0}},
        {'absolute': {'min': 5.0}},
        {'x': {'max': 16777216.0}}, {'absolute': {'max': 1e20}},
        {'x': {'max': 1.0}, 'y': {'max': 0.0}, 'z': {'max': 0.0}},
        {'x': {'min': 1.0}, 'horizontal': {'min': 1.0}, 'absolute': {'min': 1.0}},
    ]
    points = [
        ([0.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
        # Past 1.0 as a double, 1.0f32 as a float diff (the unit test's case).
        ([0.0, 0.0, 0.0], [1.00000005, 0.0, 0.0]),
        ([0.0, 0.0, 0.0], [1.5, 0.0, 0.0]),
        ([0.0, 0.0, 0.0], [0.0, 1.00000005, 0.0]),
        ([0.0, 0.0, 0.0], [0.0, 0.0, 1.00000005]),
        ([0.0, 0.0, 0.0], [-1.00000005, 0.0, 0.0]),
        ([0.0, 0.0, 0.0], [2.0000001, 0.0, 0.0]),
        ([0.0, 0.0, 0.0], [3.0, 4.0, 0.0]),
        ([0.0, 0.0, 0.0], [1.0, 2.0, 2.0]),
        ([0.0, 0.0, 0.0], [0.0000001, 0.0, 0.0]),
        ([0.0, 0.0, 0.0], [16777217.0, 0.0, 0.0]),
        ([0.0, 0.0, 0.0], [1e20, 0.0, 0.0]),
        ([10.5, 64.0, 0.5], [11.50000005, 64.0, 0.5]),
        ([10.5, 64.0, 0.5], [13.5, 68.0, 0.5]),
    ]
    return [{'distance': {'bounds': bound, 'a': a, 'b': b}, 'input': EMPTY_INPUT}
            for bound in bounds for a, b in points]


def input_cases():
    helds = [dict.fromkeys(INPUT_FIELDS, False), dict.fromkeys(INPUT_FIELDS, True)]
    helds += [{field: field == only for field in INPUT_FIELDS} for only in INPUT_FIELDS]
    helds.append({'forward': True, 'backward': False, 'left': True, 'right': False,
                  'jump': True, 'shift': False, 'sprint': True})
    helds.append({'forward': False, 'backward': True, 'left': False, 'right': True,
                  'jump': False, 'shift': True, 'sprint': False})
    predicates = [{}]
    predicates += [{field: True} for field in PREDICATE_FIELDS]
    predicates += [{field: False} for field in PREDICATE_FIELDS]
    predicates.append(dict.fromkeys(PREDICATE_FIELDS, True))
    predicates.append(dict.fromkeys(PREDICATE_FIELDS, False))
    predicates.append({'forward': True, 'left': True, 'jump': True, 'sneak': False, 'sprint': True})
    predicates.append({'backward': True, 'right': True, 'sneak': True})
    out = []
    for held in helds:
        flags = sum(BITS[field] for field, on in held.items() if on)
        for predicate in predicates:
            out.append({'distance': ZERO_DISTANCE,
                        'input': {'predicate': predicate, 'held': held, 'flags': flags}})
    return out


def make_cases(build):
    path = build / 'cases.jsonl'
    cases = distance_cases() + input_cases()
    with path.open('w') as out:
        for case in cases:
            out.write(json.dumps(case, separators=(',', ':')) + '\n')
    return path, len(cases)


def main():
    scope = ('DistancePredicate.matches (f32 diffs, f32 sums of squares against squared bounds, every axis and '
             'the horizontal/absolute bounds, at float-rounding boundaries) and InputPredicate.matches (every '
             'field true and false, sneak asking shift, absent fields unconstrained; held inputs as booleans and '
             'as the Input.STREAM_CODEC flag byte) of the pinned game against advancements::distance and '
             'the player-input arm of advancements::entity. Trigger dispatch is not exercised.')
    harness.differential(
        'rust-advancement-predicate-parity', 'VanillaAdvancementPredicateOracle',
        'advancement_predicate_probe', make_cases, scope,
        sources=[lab.ROOT / 'crates/horizon-client/src/advancements.rs'])


if __name__ == '__main__':
    main()
