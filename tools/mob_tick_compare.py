#!/usr/bin/env python3
"""Print per-phase median deltas between two mob_tick_bench JSON reports.

Usage: python3 tools/mob_tick_compare.py BASE.json BRANCH.json
Positive % means the branch is slower. Reports come from the
`mob_tick_bench` example (see docs/benchmark.md).
"""

import json
import sys


def load(path):
    with open(path) as f:
        report = json.load(f)
    return report["phases"]


def main():
    if len(sys.argv) != 3:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    base = load(sys.argv[1])
    branch = load(sys.argv[2])
    print(f"{'phase':<28} {'base ns/tick':>14} {'branch ns/tick':>14} {'delta':>9}")
    for name in sorted(set(base) | set(branch), key=lambda n: -(branch.get(n, {}).get("median_ns_per_tick", 0.0))):
        b = base.get(name, {}).get("median_ns_per_tick")
        c = branch.get(name, {}).get("median_ns_per_tick")
        if b is None or c is None:
            print(f"{name:<28} {b if b is not None else '-':>14} {c if c is not None else '-':>14} {'-':>9}")
            continue
        delta = (c - b) / b * 100.0 if b else 0.0
        print(f"{name:<28} {b:>14,.0f} {c:>14,.0f} {delta:>+8.2f}%")
    return 0


if __name__ == "__main__":
    sys.exit(main())
