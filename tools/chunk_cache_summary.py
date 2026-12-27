#!/usr/bin/env python3
"""Summarises the reports `tools/chunk_cache_matrix.sh` wrote: one row per scenario and side, the mean of its
rounds, with the chunk caches' observed counter deltas where the server logged them.

Hit rates, saved time and compression time use the last periodic log snapshot before measurement
and the last snapshot at report time (after disconnects and any linger). The logged interval is
only an approximation of the measured window: it may include extra work or omit work since the
last sample. If both snapshots select the same sample, zero logged time delta does not prove zero
work occurred. Without a before snapshot, these counters fall back to process-lifetime totals.
Bytes, peaks and the waste ratio describe the final snapshot, not window deltas.

    python3 tools/chunk_cache_summary.py DIR [DIR...]
"""
import json
import statistics
import sys
from pathlib import Path


def window(run, section, key):
    """Counter delta between available log snapshots (or the lifetime counter without a baseline)."""
    now, before = run.get('chunk_cache'), run.get('chunk_cache_before')
    if not now:
        return None
    if section is not None:
        now = now[section]
        before = before[section] if before else None
    return now[key] - (before[key] if before else 0)


def mean(values):
    values = [v for v in values if v is not None]
    return round(statistics.fmean(values), 2) if values else None


def split_report_name(name):
    """The (scenario, side) of `scenario.side.rN.json`, keeping dots inside the side label."""
    stem = name.removesuffix('.json')
    prefix, suffix = stem.rsplit('.', 1)
    if suffix.startswith('r') and suffix[1:].isdigit() and '.' in prefix:
        stem = prefix
    return tuple(stem.split('.', 1))


def main():
    rows = {}
    for directory in sys.argv[1:]:
        for path in sorted(Path(directory).glob('*.json')):
            scenario, side = split_report_name(path.name)
            report = json.loads(path.read_text())
            for run in report['runs']:
                if 'error' not in run:
                    rows.setdefault((scenario, side), []).append(run)
    print(f'{"scenario":10} {"side":9} {"n":>2} {"MSPT":>6} {"P95":>6} {"P99":>6} {"RSS":>7} {"RSSmax":>7} {"CPU%":>6} '
          f'{"chunk/s":>7} {"kB/chunk":>8} | {"sec hit%":>8} {"frm hit%":>8} {"hgt hit%":>8} {"kept MiB":>8} {"peak":>6} '
          f'{"waste%":>6} {"saved s":>7} {"compr s":>7} {"queue MiB":>9}')
    for (scenario, side), runs in sorted(rows.items()):
        def hit(section):
            h = [window(r, section, 'hits') for r in runs]
            n = [window(r, section, 'lookups') for r in runs]
            return mean([100 * a / b for a, b in zip(h, n) if a is not None and b])
        stored = [window(r, s, 'inserts') for r in runs for s in ('sections',)]
        peak = mean([sum(r['chunk_cache'][s]['peak_bytes'] for s in ('sections', 'heights', 'frames')) / 2**20
                     for r in runs if r.get('chunk_cache')])
        kept = mean([sum(r['chunk_cache'][s]['bytes'] for s in ('sections', 'heights', 'frames')) / 2**20
                     for r in runs if r.get('chunk_cache')])
        wasted = mean([100 * sum(r['chunk_cache'][s]['wasted'] for s in ('sections', 'heights', 'frames'))
                       / max(sum(r['chunk_cache'][s]['inserts'] for s in ('sections', 'heights', 'frames')), 1)
                       for r in runs if r.get('chunk_cache')])
        saved = mean([sum(window(r, s, 'saved_ms') for s in ('sections', 'heights', 'frames')) / 1000
                      for r in runs if r.get('chunk_cache')])
        compress = mean([window(r, None, 'compress_ms') / 1000 for r in runs if r.get('chunk_cache')])
        queued = mean([r['chunk_cache']['peak_queued_bytes'] / 2**20 for r in runs if r.get('chunk_cache')])
        kb = mean([r['bots_bytes_in'] / max(r['chunks_total'] or 1, 1) / 1024 for r in runs if r.get('bots_bytes_in')])
        print(f'{scenario:10} {side:9} {len(runs):>2} {mean([r["mspt"]["average"] for r in runs])!s:>6} '
              f'{mean([r["mspt"]["p95"] for r in runs])!s:>6} {mean([r["mspt"]["p99"] for r in runs])!s:>6} '
              f'{mean([r["rss_mb"]["mean"] for r in runs])!s:>7} {mean([r["rss_mb"]["max"] for r in runs])!s:>7} '
              f'{mean([r["cpu_percent"] for r in runs])!s:>6} {mean([r["chunks_per_second"] for r in runs])!s:>7} '
              f'{kb!s:>8} | {hit("sections")!s:>8} {hit("frames")!s:>8} {hit("heights")!s:>8} {kept!s:>8} {peak!s:>6} '
              f'{wasted!s:>6} {saved!s:>7} {compress!s:>7} {queued!s:>9}')


if __name__ == '__main__':
    main()
