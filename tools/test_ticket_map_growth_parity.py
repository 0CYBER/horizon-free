#!/usr/bin/env python3
"""Compare how large the map that queues player tickets grows as players move.

Its size decides the order chunks load and are decorated in, and it never shrinks. A real DistanceManager is
given the players' moves, and its map's slots are read after each tick; Horizon's DecorationOrder is given the same.
"""
import itertools
import json
import random

try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab
    import oracle_harness as harness


def cases():
    """Levels: for each tick the chunk each player is in, or None while not in the level."""
    def alone(*path):
        return [[at] for at in path]

    yield alone((0, 0), (1, 0), (1, 1), (0, 0), (0, 0))
    yield alone((-33, 4), (-73, -27), (-73, -26))  # a long jump, then a step
    yield alone((5, 5), (5000, -5000), (5, 5))
    yield alone((0, 0), None, (900, 0))  # away in another level, and back elsewhere
    # Every distance over which the two areas come apart: straight, diagonal and lopsided.
    for dx, dz in ((1, 0), (0, -1), (1, 1), (-1, 2), (3, 1)):
        for distance in range(1, 70):
            yield alone((7, -9), (7 + dx * distance, -9 + dz * distance))
    # Two far apart: one leaves, the other stays, a third comes.
    yield [[(0, 0), None], [(0, 0), (900, 0)], [None, (900, 0)], [None, (901, 0)], [(0, 0), (901, 0)]]
    yield [[(0, 0), (900, 0)]]  # both in one tick
    yield [[(0, 0), None], [(0, 0), (900, 0)], [None, None]]  # both leaving in one tick
    yield [[(0, 0), None], [(0, 0), (900, 0)], [None, (900, 0)], [None, None]]  # one after the other
    yield [[(0, 0), None], [None, (900, 0)]]  # one for the other in one tick
    yield [[(0, 0), None], [(0, 0), (1000, 0)], [(1020, 0), (0, 0)]]  # trading places
    yield [[(0, 0), (0, 0)], [None, (0, 0)], [(0, 0), (900, 900)], [(900, 900), (900, 900)]]  # in one chunk
    yield [[(300 * i, 0) for i in range(n)] for n in (1, 2, 4, 8)]  # fewer and more at once
    yield [[(300 * i, 0) for i in range(8)], [(300 * i, 999) for i in range(8)]]
    for apart in (1, 10, 33, 64, 65, 66):  # stepping together, side by side
        yield [[(x, 0), (x + apart, 0)] for x in range(4)]
    rng = random.Random(0x5449434B)
    for players in (1, 2, 3, 8):
        for reach in (1, 4, 20, 40, 90):
            for _ in range(8):
                level, ticks = [None] * players, []
                for _ in range(10):
                    for i, at in enumerate(level):
                        roll = rng.random()
                        if at is None or roll < 0.1:
                            level[i] = (rng.randint(-60, 60), rng.randint(-60, 60)) if roll < 0.6 else None
                        elif roll < 0.8:
                            level[i] = (at[0] + rng.randint(-reach, reach), at[1] + rng.randint(-reach, reach))
                    ticks.append(list(level))
                yield ticks


# From the first join: Horizon starts with the size it gives the map, before which no chunk is queued.
CASES = [list(itertools.dropwhile(lambda tick: not any(tick), case)) for case in cases()]


def make_input(build):
    path = build / 'inputs.jsonl'
    path.write_text(''.join(json.dumps(case) + '\n' for case in CASES), encoding='utf-8')
    return path, len(CASES)


if __name__ == '__main__':
    harness.differential(
        'ticket-map-growth-parity', 'VanillaTicketMapGrowthOracle', 'ticket_map_growth_probe', make_input,
        'Slots of DistanceManager.PlayerTicketTracker.toUpdateFromLevel after each tick, for one player\'s steps '
        'and jumps over every distance to 69 chunks, and up to 8 players who join, move and leave together. '
        'Excludes the order the queued tickets are then run in.',
        sources=[lab.ROOT / 'crates/horizon-world/src/worldgen/decoration_order.rs'],
        expected_lines=sum(map(len, CASES)))
