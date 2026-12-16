#!/usr/bin/env python3
"""Compare a downloaded memory_swarm_bench results folder (no testbox).

This is the offline half of tools/memory_swarm_bench.py: the same
load_runs/compare/compare_callgrind logic, exposed so a results folder
copied back after a box death can be re-compared without touching a box.

    python3 tools/memory_compare.py ~/work/memory-swarm/palette1/results
    python3 tools/memory_compare.py --callgrind-only ~/work/memory-swarm/palette-cg/results

Exit codes: 0 = compared (win or no-signal), 2 = hash mismatch, a
failed bench run, or (--callgrind-only) a missing Ir total on either
side. With --require-win, no-signal also exits 2.
The evidence bar (docs/memory-benchmark.md): a win needs every adjacent
interleaved pair to agree, >= 4 pairs, and a matching hash printed by
every run; anything less is no-signal (exit 2 with --require-win).
"""

import argparse
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from memory_swarm_bench import compare, compare_callgrind  # noqa: E402


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("results", type=Path,
                    help="results dir containing runs/*.json (or a parent holding it)")
    ap.add_argument("--higher-better", action="append", default=[],
                    help="metric-key substring that is higher-is-better (repeatable)")
    ap.add_argument("--require-win", action="store_true",
                    help="exit 2 unless some metric wins every adjacent pair")
    ap.add_argument("--callgrind-only", action="store_true",
                    help="only parse callgrind-*.txt Ir totals, skip run records")
    args = ap.parse_args(argv)

    results = args.results
    if not (results / "runs").is_dir() and (results / "results" / "runs").is_dir():
        results = results / "results"
    if args.callgrind_only:
        return compare_callgrind(results)
    code, any_win = compare(results, args.higher_better)
    if (results / "callgrind-base.txt").exists():
        compare_callgrind(results)
    if args.require_win and code == 0 and not any_win:
        return 2
    return code


if __name__ == "__main__":
    sys.exit(main())
