"""Review first prediction discrepancies against earlier, comparable players."""
import argparse
from collections import Counter, defaultdict
from datetime import datetime
import math
import re
from statistics import median

LINE = re.compile(r"^\[(.*?)\] (\S+) (.*)")
CLIENT = re.compile(r" brand=(\S+) version=(\S+) build=(\S+)$")
TURN = re.compile(r"; off ([+\-.\d ]+), moved [.\d]+, client ([+\-.\d ]+), ([^,]+), keys ([^,]+), at ")
UNKNOWN = ("unknown",) * 3


def observation(detail):
    match = TURN.search(detail)
    if not match or "using none)" not in detail:
        return None
    off, client, state, keys = match.groups()
    if state not in ("ground", "ground sprinting", "air", "air sprinting"):
        return None
    inputs = set(keys.split())
    if not inputs.intersection({"forward", "backward", "left", "right"}) or "shift" in inputs:
        return None
    dx, dy, dz = map(float, off.split())
    x, _, z = map(float, client.split())
    excess = math.hypot(x, z) - math.hypot(x - dx, z - dz)
    return (state, "jump" in inputs), (excess, dy)


HELD = re.compile(r" (\d+) more turns not logged, up to ([\d.]+) blocks off;")


def incidents(paths, gap, counts, since, split, until):
    pending = {}
    seen = set()
    for path in paths:
        with open(path, errors="replace") as log:
            for line in log:
                match = LINE.match(line)
                if not match:
                    continue
                stamp, name, detail = match.groups()
                ping = "pings unanswered" in detail
                if detail.startswith("gliding, would fail "):
                    # Glides are only logged, and not ranked: they are counted apart.
                    if split <= datetime.fromisoformat(stamp) < until and line not in seen:
                        seen.add(line)
                        counts["glide lines"] += 1
                        held = HELD.search(detail)
                        if held:
                            counts["glide turns not logged"] += int(held[1])
                            counts["glide worst not logged (blocks)"] = max(
                                counts["glide worst not logged (blocks)"], float(held[2]))
                    continue
                if not ping and not detail.startswith("failed prediction "):
                    continue
                time = datetime.fromisoformat(stamp)
                if not since <= time < until or line in seen:
                    continue
                seen.add(line)
                metadata = CLIENT.search(detail)
                client = metadata.groups() if metadata else UNKNOWN
                key = name.casefold(), client
                prior = pending.get(key)
                if prior and time < prior[1]:
                    raise ValueError("Supply logs oldest first")
                if prior and (time - prior[1]).total_seconds() > gap:
                    yield key, pending.pop(key)
                if time >= split:
                    counts["ping lines" if ping else "movement lines"] += 1
                if key not in pending:
                    pending[key] = [time, time, False, None]
                current = pending[key]
                current[1] = time
                current[2] |= ping
                if not ping and current[3] is None:
                    # Keep an ineligible first tick ineligible even if a later one looks clearer.
                    current[3] = observation(detail) or False
    yield from pending.items()


def rank(value, peers):
    # Half credit for ties, one vote per reference account.
    return 100 * sum((value > p) + 0.5 * (value == p) for p in peers) / len(peers)


def review(paths, since, split, until, gap=10):
    counts = Counter()
    baseline = defaultdict(lambda: defaultdict(list))
    holdout = defaultdict(list)
    for (name, client), (start, end, ping, first) in incidents(paths, gap, counts, since, split, until):
        if end < split:
            if first and not ping:
                context, values = first
                baseline[client, context][name].append(values)
            continue
        if start < split:
            counts["crossed split"] += 1
        elif first is None:
            counts["ping only"] += 1
        elif ping:
            counts["mixed with pings"] += 1
        elif not first:
            counts["ambiguous"] += 1
        else:
            counts["eligible"] += 1
            holdout[name, client].append(first)

    rows = []
    for (name, client), observations in holdout.items():
        scores = []
        for context, values in observations:
            peers = [list(zip(*samples)) for other, samples in baseline[client, context].items()
                     if other != name]
            if len(peers) < 10:
                counts["too few peers"] += 1
                continue
            scores.append([rank(value, [median(peer[i]) for peer in peers])
                           for i, value in enumerate(values)])
        if len(scores) >= 3:
            horizontal, vertical = map(median, zip(*scores))
            rows.append((horizontal, vertical, len(scores), name, client))
    counts["eligible profiles"] = len(holdout)
    counts["ranked profiles"] = len(rows)
    return counts, sorted(rows, reverse=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="+", help="oldest first")
    parser.add_argument("--since", type=datetime.fromisoformat, default=datetime.min)
    parser.add_argument("--split", type=datetime.fromisoformat, required=True)
    parser.add_argument("--until", type=datetime.fromisoformat, default=datetime.max)
    parser.add_argument("--gap", type=int, default=10)
    parser.add_argument("--details", action="store_true", help="include player and client labels")
    args = parser.parse_args()
    if args.gap < 0 or not args.since < args.split < args.until:
        parser.error("Use a nonnegative gap and since < split < until")
    totals, results = review(args.logs, args.since, args.split, args.until, args.gap)
    for label, count in sorted(totals.items()):
        print(f"{label}: {count}")
    print("Median peer ranks of attempted movement (0–100), review only")
    for across, up, size, player, labels in results:
        suffix = f"  {player}  {' '.join(labels)}" if args.details else ""
        print(f"across {across:5.1f}  upward {up:5.1f}  incidents {size}{suffix}")
