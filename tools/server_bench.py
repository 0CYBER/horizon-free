#!/usr/bin/env python3
"""Server benchmark: the same bots on Horizon's server and on the pinned vanilla version (docs/server.md, section 9).

Every run starts a fresh server from the same server.properties (seed, view and simulation distance 10,
offline, creative so the bots can fly), waits for `Done`, lets `horizon-bots` join one a second, warms up,
then measures for a while:

- MSPT (average, P50, P95, P99) from each server's own `/tick query`, asked every 5 seconds on the console:
  weighted by game ticks since the preceding query (or measurement start). These are rolling summaries,
  so windows can overlap and the percentile means are not pooled percentiles. With regions on,
  these times cover only the global server thread (see region_windows for worker timings).
- RSS and CPU of the server's whole process tree, once a second; on Linux also its anonymous memory, peak RSS and
  job pool workers (threads named `horizon-worker-*`: how many, and their CPU over the window), Horizon's own memory
  report (`memory` on the engine's control endpoint) and the resident part of the guest-sized thread stacks at the end
  of the window, and the seconds until the bots' different chunks reach 98 % of the run's most (a full view, for
  `stand` bots); `--linger N` keeps measuring for N seconds after the bots leave (what the server gives back);
- chunks the bots receive per second (new terrain while the `explore` bots fly outwards), chunks sent again
  while a bot still held them, and the moves the server refused (pull-backs; "moved too quickly" and
  "moved wrongly" lines);
- the block changes a second the `build` bots made, as the server told them back (they also use chests, chat
  and send `/msg`: a block log's and chat moderation's load);
- the start time to `Done`, and every bot that failed to join or was dropped.

    python3 tools/server_bench.py --servers horizon,vanilla --bots 1,10,25 --behaviour walk,explore

The bots can run on another machine, so they don't take the server's CPU: `--bots-via 'ssh macmini'` with
`--bots-bin` naming horizon-bots there and `--connect` the address it reaches this machine at. `--nice 19`
runs every server at the lowest priority (a shared machine). The explore bots fly as fast as each server
sends them chunks, so a faster server gets more terrain to generate; `--explore-speed` slows them to a rate
both servers keep up with, for equal work. After the runs, the work table compares the servers at each bot
count: chunks sent and new chunks generated a second, against the busiest server's. A run whose work is more
than 10 % apart isn't a fair comparison of its tick times.

The vanilla side runs the pinned server jar from tools/lab.py prepare (your own copy). It needs Java 25. The
Horizon side runs target/release/horizon-server with the engine beside it; build both first:
    cargo build --release -p horizon-game --bin horizon-client -p horizon-server -p horizon-bots

Two more Java servers, both dev-only downloads into .local/server-bench/jars (never committed or shipped):
- `paper`: Paper's newest build for the pinned version, from PaperMC's download API, checked against the
  SHA-256 it publishes, with Paper's own defaults except `connection-throttle` (off: the bots all join from
  one address). Paperclip patches the pinned server jar (your copy, put in
  its cache so nothing is fetched from Mojang).
- `fabric`: the pinned vanilla server on the pinned Fabric loader (tools/benchmark-deps/fabric.lock.json) with Lithium from
  tools/benchmark-deps/mods.lock.json (and Fabric API only if Lithium asks for it), checked against the lock's SHA-512.
Both run with the same heap as vanilla (`--heap`).

A copy of a real world: `--world DIR` gives every run a fresh copy of the world folder DIR (it holds `level.dat`;
the copy is deleted after the run, and the original is never touched). Links in the copied tree must resolve
inside that copy; dangling or cyclic links are refused too. The copy's server settings are the
benchmark's own: offline mode, bound to 127.0.0.1 (unless `--bots-via` is on), automatic backups off, no Discord
webhook or other secret (only the world folder is copied, never the server's settings). `--clone-players` gives
`Bot0..BotN-1` the saved data of the world's N most recently active players (tools/world_players.py), so the bots
stand where those players stood. The bots are held to `--ready-timeout`: the measure window starts, after
`--warmup`, only once every bot holds the chunks round it (`ready` in horizon-bots' line), and the run reports
how long that took (`load_seconds`). `--regions alternate` with `--repeat N` runs regions off and on, one after
the other in the opposite order every second round; the report gives each regions-on run's split ticks and
the reasons regions came home (`region_windows`).

Three more load shapes for the chunk senders (`--churn`, `--slow`, `--hop`, below) run beside the main bots; with
`HORIZON_CHUNK_STATS=10` Horizon logs its chunk cache counters periodically. Runs record the last
available sample before measurement (`chunk_cache_before`) and at report time, after disconnects
and any linger (`chunk_cache`), not exact measurement-boundary snapshots.
`HORIZON_CHUNK_CACHE=...` changes their policy (src/lan/chunk_cache.rs).

`--profile[=ARGS]` has Horizon record its measure window with `horizon-report ARGS` and attaches the run's record with `horizon-perf attach` (docs/hosting.md).

`--spread N` measures a server whose players are spread out (#11755): once the bots are in, the console teleports
each to a random point in an N × N square centred on the spawn, as high above it as the bots fly, before the
warm-up. The points come from `--seed`, so every run and every server gets the same ones.

`pumpkin` runs Pumpkin (github.com/Pumpkin-MC/Pumpkin, GPL-3.0), a binary you built yourself and name with
`--pumpkin`: a black box, nothing of it is read or shipped. A first start in a scratch folder (on 127.0.0.1
only, without telemetry) writes its default configuration; every run gets that file with the same settings
as the others (seed, view and simulation distance 10, creative, offline, no encryption, 127.0.0.1) and
Pumpkin's Bedrock and LAN listeners, query, plugins and telemetry off. docs/performance/server-benchmarks.md
has the five-way comparison and its commands.
"""

import argparse
import collections
import datetime
import json
import os
from pathlib import Path
import platform
import random
import re
import shutil
import statistics
import subprocess
import sys
import threading
import time
import urllib.request
import zipfile

try:
    from .bench import parse_gametime
    from . import lab, runtime, test_rust_parity as base, world_players
except ImportError:
    from bench import parse_gametime
    import lab
    import runtime
    import test_rust_parity as base
    import world_players

ROOT = lab.ROOT
EXE = '.exe' if os.name == 'nt' else ''
# Where horizon-server and horizon-bots are (the engine is found beside horizon-server or on the PATH).
BIN = Path(os.environ.get('HORIZON_BENCH_BIN', ROOT / 'target/release'))

PERF = BIN / f'horizon-perf{EXE}'
# The longest window horizon-report records.
REPORT_MAX_SECONDS = 600
# What a run's record is called inside the capture it is attached to.
RUN_RECORD = 'server-bench-run'
# The line the server logs once the capture is on disk.
SAVED = re.compile(r'Saved (.+?\.hzperf) \(the file stays')

PROPERTIES = {
    'level-seed': '12345',
    'view-distance': os.environ.get('HORIZON_BENCH_VIEW', '10'),
    'simulation-distance': os.environ.get('HORIZON_BENCH_VIEW', '10'),
    'online-mode': 'false',
    'white-list': 'false',
    'gamemode': 'creative',
    'force-gamemode': 'true',
    'spawn-protection': '0',
    'max-players': '200',
    'difficulty': 'easy',
    'sync-chunk-writes': 'true',
}


def cpu_seconds(text):
    """ps's cumulative CPU time: [[DD-]HH:]MM:SS[.ss]."""
    days, _, rest = text.rpartition('-')
    parts = [float(p) for p in rest.split(':')]
    seconds = 0.0
    for p in parts:
        seconds = seconds * 60 + p
    return seconds + (float(days) * 86400 if days else 0)


def tree_usage(root):
    """RSS (bytes) and CPU seconds of a process and all its descendants."""
    if os.name == 'nt':
        ps_cmd = (
            f"$root = {root}; "
            "$procs = Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,WorkingSetSize,KernelModeTime,UserModeTime; "
            "$byId = @{}; foreach ($p in $procs) { $byId[[int]$p.ProcessId] = $p }; "
            "$tree = New-Object 'System.Collections.Generic.HashSet[int]'; [void]$tree.Add($root); "
            "$q = New-Object 'System.Collections.Generic.Queue[int]'; $q.Enqueue($root); "
            "while ($q.Count -gt 0) { $cur = $q.Dequeue(); foreach ($p in $procs) { "
            "if ([int]$p.ParentProcessId -eq $cur -and $tree.Add([int]$p.ProcessId)) { $q.Enqueue([int]$p.ProcessId) } } }; "
            "$rss = [double]0; $cpu = [double]0; "
            "foreach ($id in $tree) { if ($byId.ContainsKey($id)) { $p = $byId[$id]; "
            "$rss += [double]$p.WorkingSetSize; $cpu += ([double]$p.KernelModeTime + [double]$p.UserModeTime) / 1e7 } }; "
            "Write-Output \"$rss $cpu\""
        )
        out = subprocess.run(['powershell', '-NoProfile', '-Command', ps_cmd], capture_output=True, text=True).stdout.strip()
        parts = out.split()
        if len(parts) == 2:
            return int(float(parts[0])), float(parts[1])
        return 0, 0.0
    out = subprocess.run(['ps', '-A', '-o', 'pid=,ppid=,rss=,time='], capture_output=True, text=True).stdout
    rows = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 4:
            rows[int(parts[0])] = (int(parts[1]), int(parts[2]) * 1024, cpu_seconds(parts[3]))
    tree, frontier = {root}, [root]
    while frontier:
        parent = frontier.pop()
        for pid, (ppid, _, _) in rows.items():
            if ppid == parent and pid not in tree:
                tree.add(pid)
                frontier.append(pid)
    rss = sum(rows[p][1] for p in tree if p in rows)
    cpu = sum(rows[p][2] for p in tree if p in rows)
    return rss, cpu


CLOCK_TICKS = os.sysconf('SC_CLK_TCK') if hasattr(os, 'sysconf') else 100


def tree_pids(root):
    """The pids of a process and all its descendants (Linux, from /proc)."""
    children = {}
    for entry in Path('/proc').iterdir():
        if entry.name.isdigit():
            try:
                stat = (entry / 'stat').read_text(errors='replace')
            except OSError:
                continue
            children.setdefault(int(stat.rpartition(')')[2].split()[1]), []).append(int(entry.name))
    tree, frontier = [root], [root]
    while frontier:
        for child in children.get(frontier.pop(), []):
            tree.append(child)
            frontier.append(child)
    return tree


def tree_detail(root, region_profile=False):
    """Linux only, else None: the tree's anonymous resident bytes (RssAnon), the sum of each process's peak
    resident set (VmHWM), and its job pool workers (threads named `horizon-worker-*`): how many and their
    CPU seconds."""
    if not Path('/proc/self/status').exists():
        return None
    anon = peak = workers = 0
    worker_cpu = 0.0
    worker_tids = []
    region_threads = {}
    for pid in tree_pids(root):
        base = Path('/proc') / str(pid)
        try:
            for line in (base / 'status').read_text(errors='replace').splitlines():
                if line.startswith('RssAnon:'):
                    anon += int(line.split()[1]) * 1024
                elif line.startswith('VmHWM:'):
                    peak += int(line.split()[1]) * 1024
            tasks = list((base / 'task').iterdir())
        except OSError:
            continue
        for task in tasks:
            try:
                name = (task / 'comm').read_text(errors='replace')
                if region_profile and name.startswith('Region worker '):
                    fields = (task / 'stat').read_text(errors='replace').rpartition(')')[2].split()
                    status = (task / 'status').read_text(errors='replace').splitlines()
                    switches = {k: int(v) for k, _, v in (l.partition(':') for l in status)
                                if k in ('voluntary_ctxt_switches', 'nonvoluntary_ctxt_switches')}
                    if len(switches) == 2:
                        # Start time distinguishes a reused Linux thread ID.
                        region_threads[(task.name, fields[19])] = (
                            (int(fields[11]) + int(fields[12])) / CLOCK_TICKS,
                            switches['voluntary_ctxt_switches'], switches['nonvoluntary_ctxt_switches'])
                    continue
                if not name.startswith('horizon-worker'):
                    continue
                fields = (task / 'stat').read_text(errors='replace').rpartition(')')[2].split()
            except OSError:
                continue
            workers += 1
            worker_tids.append(task.name)
            worker_cpu += (int(fields[11]) + int(fields[12])) / CLOCK_TICKS
    return {'anon': anon, 'peak': peak, 'workers': workers, 'worker_cpu': worker_cpu,
            'worker_tids': tuple(sorted(worker_tids)), 'at': time.monotonic(), 'region_threads': region_threads}


GUEST_STACK = (128 + 8) * 1024 * 1024


def stack_rss(root):
    """The guest-sized thread stacks of the tree (horizon_guest_stack, 136 MiB reserved each) from
    /proc/<pid>/smaps: how many, and the bytes of them resident. Linux only, else None."""
    if not Path('/proc/self/smaps').exists():
        return None
    count = rss = 0
    for pid in tree_pids(root):
        try:
            text = (Path('/proc') / str(pid) / 'smaps').read_text(errors='replace')
        except OSError:
            continue
        inside = False
        for line in text.splitlines():
            head = line.split()
            if head and '-' in head[0] and len(head) >= 5 and not head[0].endswith(':'):
                try:
                    start, end = (int(x, 16) for x in head[0].split('-'))
                except ValueError:
                    continue
                inside = len(head) == 5 and GUEST_STACK <= end - start <= GUEST_STACK + (1 << 16)
                count += inside
            elif inside and line.startswith('Rss:'):
                rss += int(head[1]) * 1024
    return {'stacks': count, 'rss_mb': round(rss / 1e6, 1)} if count else None


def engine_memory(directory):
    """Horizon's own memory report (`horizon-ctl memory`, the engine's control endpoint), or None."""
    import socket
    try:
        endpoint = json.loads((directory / '.horizon/engine.json').read_text())
        with socket.create_connection(('127.0.0.1', endpoint['port']), timeout=30) as conn:
            stream = conn.makefile('rw', encoding='utf-8')
            stream.write(f'auth {endpoint["token"]}\n')
            stream.flush()
            auth = json.loads(stream.readline())
            if not isinstance(auth, dict) or auth.get('ok') is not True:
                return None
            stream.write('memory\n')
            stream.flush()
            reply = json.loads(stream.readline())
            # A control error ({"error": "game exited"}) is not a report.
            if not isinstance(reply, dict) or 'error' in reply or not {'process', 'job_pool', 'named_mb'} <= reply.keys():
                return None
            return reply
    except (OSError, ValueError, KeyError):
        return None


def worker_utilization(samples):
    """The job pool workers' busy share over the sampled intervals, or None.

    `samples` are `tree_detail` results in time order (the pre-window baseline first), each stamped with a
    monotonic clock. An interval counts only when every worker in its first sample is still there in its
    second: a retired worker's CPU seconds leave the live total with it, so an interval spanning a
    retirement cannot be recovered and is skipped instead of reporting a shortfall. Available worker-seconds
    are the elapsed intervals at the average worker count across each."""
    used = available = 0.0
    for before, after in zip(samples, samples[1:]):
        elapsed = after['at'] - before['at']
        if elapsed <= 0 or not set(before.get('worker_tids', ())) <= set(after.get('worker_tids', ())):
            continue
        delta = after['worker_cpu'] - before['worker_cpu']
        if delta < 0:
            continue
        used += delta
        available += elapsed * (before['workers'] + after['workers']) / 2
    return round(used / available, 3) if available else None


def region_thread_usage(samples):
    """Linux region pool only, including parked threads. Exclude intervals with thread churn."""
    cpu = voluntary = involuntary = seconds = capacity = 0.0
    for before, after in zip(samples, samples[1:]):
        a, b = before['region_threads'], after['region_threads']
        elapsed = after['at'] - before['at']
        if not a or a.keys() != b.keys() or elapsed <= 0:
            continue
        seconds += elapsed
        capacity += elapsed * len(a)
        for tid, (used, slept, preempted) in b.items():
            cpu += used - a[tid][0]
            voluntary += slept - a[tid][1]
            involuntary += preempted - a[tid][2]
    if not seconds:
        return None
    return {'sample_seconds': round(seconds, 3), 'mean_threads': round(capacity / seconds, 2),
            'cpu_cores': round(cpu / seconds, 4), 'utilization': round(cpu / capacity, 4),
            'voluntary_switches_per_second': round(voluntary / seconds, 2),
            'involuntary_switches_per_second': round(involuntary / seconds, 2)}


def seconds_to_98pct_unique(samples, bots):
    """Seconds from the first bot online until the bots' cumulatively visited chunks first reach 98 % of the
    largest `unique` count of the run. `unique` only grows (a chunk counts once however often revisited), so
    this is a time to 98 % of all chunks observed, not a settled view: moving bots can still be finding new
    chunks in the final sample."""
    online = [s for s in samples if s.get('online')]
    if not online or bots == 0:
        return None
    plateau = max(s['unique'] for s in online)
    if not plateau:
        return None
    first = online[0]['t']
    return next((s['t'] - first for s in online if s['unique'] >= 0.98 * plateau), None)


# What horizon-server logs before it kills a game that does not stop (crates/horizon-server/src/supervisor.rs).
KILLED_GAME = 'The game did not stop within'


class Server:
    """A server with its console on stdin and its output collected."""

    def __init__(self, command, directory, log_path, env=None):
        self.lines = []
        # Monotonic arrival time of each line, parallel to `lines`: a duration measured to a
        # line (a save's `Saved the game`) must not include however long the reader was busy
        # before polling for it.
        self.line_times = []
        self.lock = threading.Lock()
        self.log = log_path.open('w', encoding='utf-8')
        try:
            self.process = subprocess.Popen([str(c) for c in command], cwd=directory, stdin=subprocess.PIPE,
                                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                                            encoding='utf-8', errors='replace',
                                            env=lab.game_env(env))
        except BaseException:
            self.log.close()
            raise
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        # A child can keep the pipe open beyond stop()'s deadline. Only the reader closes it.
        with self.process.stdout as output:
            for line in output:
                with self.lock:
                    self.lines.append(line.rstrip('\n'))
                    self.line_times.append(time.monotonic())
                    if not self.log.closed:
                        self.log.write(line)
                        self.log.flush()

    def count(self):
        with self.lock:
            return len(self.lines)

    def since(self, n):
        with self.lock:
            return self.lines[n:]

    def line_time(self, n, needle):
        """When (monotonic) the first line from `n` containing `needle` arrived, or None."""
        with self.lock:
            for line, at in zip(self.lines[n:], self.line_times[n:]):
                if needle in line:
                    return at
        return None

    def wait_for(self, pattern, timeout):
        regex = re.compile(pattern)
        deadline = time.time() + timeout
        while time.time() < deadline:
            if any(regex.search(l) for l in self.since(0)):
                return
            if self.process.poll() is not None:
                raise RuntimeError('the server exited:\n' + '\n'.join(self.since(0)[-20:]))
            time.sleep(0.1)
        raise RuntimeError(f'no {pattern!r} within {timeout} s')

    def console(self, line):
        self.process.stdin.write(line + '\n')
        self.process.stdin.flush()

    def stop(self):
        """Stops the server; whether it, or the game it supervises, had to be killed for that (or still holds the
        output, so nobody can tell)."""
        killed = False
        if self.process.poll() is None:
            try:
                self.console('stop')
                self.process.wait(timeout=180)
            except (OSError, subprocess.TimeoutExpired):
                # With a closed console Windows can report EINVAL instead of BrokenPipeError.
                killed = True
                self.process.kill()
                self.process.wait()
        try:
            self.process.stdin.close()
        except OSError:
            # Closing can retry a buffered stop after the console went away.
            pass
        # The last lines can still be on their way after the process has ended.
        self.reader.join(timeout=10)
        unread = self.reader.is_alive()
        with self.lock:
            self.log.close()
        return killed or unread or any(KILLED_GAME in line for line in self.since(0))


# The line every server logs once it is up: vanilla, Fabric and Horizon `[time] [Server thread/INFO]: Done (`,
# Paper `[time INFO]: Done (`.
DONE = r'INFO\]: Done \('
# Pumpkin's, once it listens.
PUMPKIN_READY = r'Server is now running|Done \('
TICK_AVERAGE = re.compile(r'Average time per tick: ([0-9.]+) ?ms')
TICK_PERCENTILES = re.compile(r'P50: ([0-9.]+) ?ms P95: ([0-9.]+) ?ms P99: ([0-9.]+) ?ms')


# The newest Paper build for the pinned version, from PaperMC's download API (dev-only, never committed).
PAPER_API = 'https://fill.papermc.io/v3/projects/paper/versions/{version}/builds/latest'
JARS = lab.LOCAL / 'server-bench/jars'


def paper_jar():
    """Paper's newest build for the pinned version, downloaded once and checked against its SHA-256."""
    lock, _ = lab.config()
    version = lock['minecraft']['version']
    request = urllib.request.Request(PAPER_API.format(version=version),
                                     headers={'User-Agent': 'horizon-server-bench (github.com/horizon-rust/horizon)'})
    with urllib.request.urlopen(request, timeout=30) as response:
        build = json.load(response)
    download = build['downloads']['server:default']
    jar = runtime.fetch(download['url'], JARS / download['name'], download['checksums']['sha256'], 'sha256')
    return jar, build['id']


def fabric_mods():
    """Lithium from tools/benchmark-deps/mods.lock.json, plus Fabric API if Lithium depends on it (checked, cached)."""
    lock = json.loads((ROOT / 'tools/benchmark-deps/mods.lock.json').read_text())
    def fetch(name):
        project = lock['projects'][name]
        return runtime.fetch(project['url'], JARS / project['filename'], project['hashes']['sha512'], 'sha512')
    jars = [fetch('lithium')]
    with zipfile.ZipFile(jars[0]) as archive:
        depends = json.loads(archive.read('fabric.mod.json')).get('depends', {})
    if any(d == 'fabric-api' or d.startswith('fabric-') and d != 'fabricloader' for d in depends):
        jars.append(fetch('fabric-api'))
    return jars, {'fabric_loader': lock['fabric_loader'], 'lithium': lock['projects']['lithium']['version']}


# What Pumpkin's first start gets: its own defaults listen on every address (and for Bedrock and LAN
# players) and send telemetry. It fills in the rest of the file.
PUMPKIN_SEED = '''[networking.java]
address = "127.0.0.1:{port}"
online_mode = false
encryption = false

[networking.query]
enabled = false
address = "127.0.0.1:{query}"

[networking.bedrock]
enabled = false

[networking.bedrock.nethernet]
enabled = false
address = "127.0.0.1:0"

[networking.lan_broadcast]
enabled = false

[networking.management]
enabled = false

[plugins]
enabled = false

[telemetry]
enabled = false
endpoint = ""
'''


def pumpkin_defaults(exe, out):
    """Pumpkin's default configuration files (name → text), written by a first start in a scratch folder
    from PUMPKIN_SEED."""
    directory = out / 'pumpkin-defaults'
    shutil.rmtree(directory, ignore_errors=True)
    directory.mkdir(parents=True)
    (directory / 'pumpkin.toml').write_text(PUMPKIN_SEED.format(port=lab.free_port(), query=lab.free_port()))
    server = Server([exe], directory, out / 'pumpkin-defaults.log')
    try:
        server.wait_for(PUMPKIN_READY, 600)
    finally:
        server.stop()
    files = {p.relative_to(directory): p.read_text() for p in directory.rglob('*.toml')}
    if not any('[networking.java]' in t for t in files.values()):
        raise RuntimeError(f'Pumpkin wrote no [networking.java] configuration in {directory}')
    shutil.rmtree(directory)
    return files


def pumpkin_config(text, port, args):
    """Pumpkin's default configuration with the benchmark's settings (PROPERTIES), listening on 127.0.0.1 only,
    with no Bedrock or LAN listener, query, plugins or telemetry.

    Every declared key is written with its declared value: a key the template already has is replaced in place,
    a missing one is inserted, and a missing section is added. Keeping an absent key out of the output would
    silently leave Pumpkin's upstream default in place instead of applying the benchmark's setting.
    """
    top = {'seed': f'"{args.seed}"', 'default_difficulty': '"Easy"', 'default_gamemode': '"Creative"',
           'force_gamemode': 'true', 'spawn_protection': '0', 'white_list': 'false', 'use_tty': 'false'}
    sections = {
        'logging': {'color': 'false'},
        'networking.java': {'address': f'"127.0.0.1:{port}"', 'online_mode': 'false', 'encryption': 'false',
                            'max_players': '200', 'view_distance': str(getattr(args, 'view_distance', 10)),
                            'simulation_distance': str(getattr(args, 'simulation_distance', 10))},
        'networking.java.authentication': {'enabled': 'false'},
        'networking.java.authentication.textures': {'enabled': 'false'},
        'networking.query': {'enabled': 'false', 'address': f'"127.0.0.1:{port + 1}"'},
        'networking.management': {'enabled': 'false'},
        'networking.bedrock': {'enabled': 'false'},
        'networking.bedrock.nethernet': {'enabled': 'false', 'address': '"127.0.0.1:0"'},
        'networking.lan_broadcast': {'enabled': 'false'},
        'plugins': {'enabled': 'false'},
        'telemetry': {'enabled': 'false', 'endpoint': '""'},
    }
    def setting(body, key, value):
        """Replace key in a TOML body; insert it (preserving trailing whitespace) when it is absent."""
        pattern = r'(?m)^[ \t]*' + re.escape(key) + r'[ \t]*=[ \t]*.*$'
        line = f'{key} = {value}'
        if re.search(pattern, body):
            return re.sub(pattern, line, body)
        stripped = body.rstrip('\n')
        trailing = body[len(stripped):] or '\n'
        return stripped + ('\n' if stripped else '') + line + trailing
    first_table = re.search(r'(?m)^[ \t]*\[', text)
    head = text[:first_table.start()] if first_table else text
    rest = text[len(head):]
    for key, value in top.items():
        head = setting(head, key, value)
    for name, settings in sections.items():
        m = re.search(r'(?ms)^[ \t]*\[' + re.escape(name) + r'\][ \t]*(?:#[^\n]*)?(?:\n|\Z)'
                      r'(.*?)(?=^[ \t]*\[|\Z)', rest)
        if not m:
            # The template does not declare this section at all: add it with every declared key.
            rest = rest.rstrip('\n') + '\n[' + name + ']\n' + ''.join(f'{k} = {v}\n' for k, v in settings.items())
            continue
        body = m.group(1)
        for key, value in settings.items():
            body = setting(body, key, value)
        rest = rest[:m.start(1)] + body + rest[m.end(1):]
    return head + rest


def save_stats(lines):
    """The last `save-palette-stats` line the server printed (HORIZON_SAVE_STATS=1), as numbers."""
    found = [l for l in lines if 'save-palette-stats' in l]
    if not found:
        return {}
    return {'save_palette': {k: int(v) for k, v in re.findall(r'(\w+)=(\d+)', found[-1])}}


def tick_query_start(server):
    """Sends `tick query` and returns the state `tick_query_poll` reads its answer from."""
    start = server.count()
    server.console('tick query')
    return {'from': start, 'deadline': time.monotonic() + 5, 'average': None, 'percentiles': None}


def tick_query_poll(server, query):
    """Reads what a started `tick query` has printed so far, without waiting for the rest.

    Returns `(result, done)`: the average and percentiles (both servers print the same) once
    both lines are in, `None` once the five-second deadline passes without them.
    """
    for line in server.since(query['from']):
        if (m := TICK_AVERAGE.search(line)) and query['average'] is None:
            query['average'] = float(m.group(1))
        if (m := TICK_PERCENTILES.search(line)) and query['percentiles'] is None:
            query['percentiles'] = tuple(float(g) for g in m.groups())
    if query['average'] is not None and query['percentiles'] is not None:
        p = query['percentiles']
        return {'average': query['average'], 'p50': p[0], 'p95': p[1], 'p99': p[2]}, True
    if time.monotonic() >= query['deadline']:
        return None, True
    return None, False


def tick_query(server):
    """Asks `tick query` and reads the average and percentiles it prints, waiting for them."""
    query = tick_query_start(server)
    result, done = None, False
    while not done:
        result, done = tick_query_poll(server, query)
        if not done:
            time.sleep(0.05)
    return result


class TickSampler:
    """Pair each rolling tick query with a game clock reading. Sample: 100 is the ring size."""

    def __init__(self, server):
        self.server = server
        self.start = server.count()
        server.console('time query gametime')
        self.pending = None
        self.samples = []
        self.marker = None
        self.timeouts = 0

    def begin(self):
        if self.start is not None:
            self.previous = parse_gametime(self.server.since(self.start))
            self.start = None
        self.clock_start = self.server.count()
        if self.marker:
            self.server.console('say ' + self.marker)
        self.server.console('time query gametime')
        self.pending = tick_query_start(self.server)

    def poll(self):
        # After a timeout, wait for a unique console marker before accepting either
        # reply. The previous clock and timing lines can still be queued together.
        if self.marker:
            for i, line in enumerate(self.server.since(self.clock_start)):
                if self.marker in line:
                    self.clock_start += i + 1
                    self.pending['from'] = self.clock_start
                    break
            else:
                if time.monotonic() >= self.pending['deadline']:
                    self.finish_timeout(None)
                return
            self.marker = None
        sample, done = tick_query_poll(self.server, self.pending)
        if not done:
            return
        # A delayed baseline or timed-out reply may precede this query’s own reading.
        current = parse_gametime(reversed(self.server.since(self.clock_start)))
        if sample is None:
            self.finish_timeout(current)
            return
        sample['ticks'] = current - self.previous if current is not None and self.previous is not None else None
        self.samples.append(sample)
        self.previous = current
        self.pending = None

    def finish_timeout(self, current):
        self.timeouts += 1
        self.marker = f'BENCHSYNC{self.timeouts}X'
        # Even a timed-out query ends an interval. Never bridge a missing clock reading.
        self.previous = current
        self.pending = None


def tick_report(ticks, regions_on):
    # Keep the ordinary query mean for servers without game-time readings. Once counts
    # are available, only intervals with positive progress contribute to the means.
    counted = any(t.get('ticks') is not None for t in ticks)
    rows = [t for t in ticks if not counted or (t.get('ticks') or 0) > 0]
    weights = [t['ticks'] for t in rows] if counted else None
    means = {k: statistics.fmean((t[k] for t in rows), weights) if rows else None
             for k in ('average', 'p50', 'p95', 'p99')}
    mspt = {k: round(v, 2) if v is not None else None for k, v in means.items()}
    report = {'mspt': mspt, 'mspt_worst_p99': max((t['p99'] for t in ticks), default=None)}
    if regions_on:
        report['mspt_scope'] = 'global_server_thread'
        report['tps_unavailable_reason'] = 'Region TPS is unavailable because tick query samples only the global server thread.'
    else:
        # /tick query reports times, so estimate 20 TPS while the average fits in 50 ms.
        average = means['average']
        report['tps'] = round(min(20.0, 1000 / max(average, 1e-9)), 2) if average is not None else None
    return report


# The server's own profile of region ticking (one line every 200 ticks), and what a problem looks like in its log.
REGION_WINDOW = re.compile(r'regions: region ticks .*?split ticks (\d+) \(.*?; landed for: ?(.*)$')
# The regions' own ticks in a window, on their threads (each region on its own schedule).
REGION_OWN_TICKS = re.compile(r'regions: region ticks (\d+) \(avg ([\d.]+) p95 ([\d.]+) p99 ([\d.]+) max ([\d.]+) ms\)')
REGION_CHANGE = re.compile(r'regions: region \d+ (split off|merged into) region \d+(?: in ([\d.]+) ms)?')
REGION_REASON = re.compile(r'\s*(.+?) (\d+)\s*(?:,|$)')
REGION_TICKS_PER_WINDOW = 200
WORKER_PHASES = re.compile(r'regions: worker (CPU|wall) ([\d.]+) ms/tick over (\d+) ticks: (.*)')
WORKER_DETAIL = re.compile(r'regions: worker detail ticks (\d+) scheduled (\d+) missed (\d+) '
                           r'lag_sum_ms ([\d.]+) lag_max_ms ([\d.]+) scanned (\d+) rebuilds (\d+)')
SERVER_PHASES = re.compile(r'per tick: (.*?); landed for:')
PHASE_TIME = re.compile(r'(\w+) (-?\d+(?:\.\d+)?)')
PROBLEMS = {
    'entity_ids_exhausted': 'entity ids exhausted',
    'entity_pass_lifted': 'entity pass is lifted',
    'save_lost_entities': 'regions: save lost entities',
    'region_failed': 'a region of',
    'panicked': 'panicked',
    'game_stopped': 'The game stopped unexpectedly',
}


def phase_means(samples):
    """Averages weighted by the number of measured ticks, including when the region count changes."""
    ticks = sum(n for n, _, _ in samples)
    totals = {}
    for n, _, phases in samples:
        for name, ms in phases.items():
            totals[name] = totals.get(name, 0.0) + n * ms
    return {'ticks': ticks, 'ms_per_tick': round(sum(n * ms for n, ms, _ in samples) / ticks, 4),
            'phases_ms': {k: round(v / ticks, 4) for k, v in totals.items()}}


def region_windows(lines, *, skip_partial=False):
    """What the server's region profile lines (`regions: ...`, one every 200 ticks) say: the ticks they cover, the
    ticks that split or merged regions, and why regions came home;
    with the regions' own ticks (how many, their average, and the worst window's P99 and max, in ms) when the lines
    have them. None when there is no such line (regions off, or a window too short to log one)."""
    # The worker lines precede their server summary. Only commit them when that summary arrives.
    pending = {}
    samples = {'cpu': [], 'wall': []}
    details, server_steps = [], []
    windows = ticks = split_ticks = 0
    changes = {'splits': [], 'merges': []}
    reasons = {}
    own = {'ticks': 0, 'sum': 0.0, 'p95': 0.0, 'p99': 0.0, 'max': 0.0}
    for line in lines:
        if 'regions: ' not in line:
            continue
        change = REGION_CHANGE.search(line)
        if change:
            kind = 'splits' if change.group(1) == 'split off' else 'merges'
            changes[kind].append(float(change.group(2)) if change.group(2) else None)
            continue
        if timing := WORKER_PHASES.search(line):
            clock, total, count, phases = timing.groups()
            if int(count):
                pending[clock.lower()] = (int(count), float(total), {k: float(v) for k, v in PHASE_TIME.findall(phases)})
            continue
        if detail := WORKER_DETAIL.search(line):
            pending['detail'] = detail.groups()
            continue
        m = REGION_WINDOW.search(line)
        if not m:
            continue
        # The first 200-tick window may start in warmup. Split/merge events are timestamped
        # individually and still count throughout the measurement.
        if skip_partial:
            skip_partial = False
            pending.clear()
            continue
        for clock in samples:
            if clock in pending:
                samples[clock].append(pending[clock])
        if 'detail' in pending:
            details.append(pending['detail'])
        pending.clear()
        if steps := SERVER_PHASES.search(line):
            server_steps.append({k: float(v) for k, v in PHASE_TIME.findall(steps.group(1))})
        windows += 1
        ticks += REGION_TICKS_PER_WINDOW
        split_ticks += int(m.group(1))
        for why, n in REGION_REASON.findall(m.group(2)):
            reasons[why] = reasons.get(why, 0) + int(n)
        o = REGION_OWN_TICKS.search(line)
        if o:
            n = int(o.group(1))
            own['ticks'] += n
            own['sum'] += n * float(o.group(2))
            for k, g in (('p95', 3), ('p99', 4), ('max', 5)):
                own[k] = max(own[k], float(o.group(g)))
    if not windows:
        return None
    out = {'windows': windows, 'ticks': ticks, 'split_ticks': split_ticks,
           'split_share': round(split_ticks / ticks, 3),
           'reasons': dict(sorted(reasons.items(), key=lambda kv: -kv[1]))}
    for clock, rows in samples.items():
        if rows:
            out['worker_' + clock] = phase_means(rows)
    if server_steps:
        out['server_ms_per_tick'] = {k: round(statistics.fmean(row[k] for row in server_steps), 4)
                                     for k in server_steps[0] if all(k in row for row in server_steps)}
    if details:
        completed, scheduled, missed, lag, worst, scanned, rebuilt = zip(*details)
        scheduled = sum(map(int, scheduled))
        out['worker_detail'] = {
            'ticks': sum(map(int, completed)), 'scheduled': scheduled, 'missed': sum(map(int, missed)),
            'start_lag_ms': round(sum(map(float, lag)) / scheduled, 4) if scheduled else None,
            'max_start_lag_ms': max(map(float, worst)) if scheduled else None,
            'chunks_scanned': sum(map(int, scanned)), 'topology_rebuilds': sum(map(int, rebuilt)),
        }
    for kind, events in changes.items():
        times = sorted(t for t in events if t is not None)
        out[kind] = {'count': len(events), 'timed': len(times)}
        if times:
            out[kind].update(p99_ms=times[int(len(times) * 0.99)], max_ms=times[-1])
    if own['ticks']:
        out['region_ticks'] = {'ticks': own['ticks'], 'average': round(own['sum'] / own['ticks'], 2),
                               'p95': own['p95'], 'p99': own['p99'], 'max': own['max']}
    return out


def problems(lines):
    """How many log lines show each problem of PROBLEMS (only those that appear)."""
    counts = {key: sum(text in l for l in lines) for key, text in PROBLEMS.items()}
    return {k: n for k, n in counts.items() if n}


def harden_toml(text, bots_via=False):
    """A server.toml for a run on a copy of a real server: listening on 127.0.0.1 only (unless the bots come from
    another machine), automatic backups off, offline mode, no web panel, and no Discord webhook (a copied
    server.toml could carry one: the whole [discord] table goes)."""
    if not bots_via:
        text = text.replace('bind = ""', 'bind = "127.0.0.1"', 1)
    text = re.sub(r'(?ms)(^\[backups\]$.*?^every = )"[^"]*"', r'\1"0"', text)
    text = re.sub(r'(?m)^online_mode = \w+', 'online_mode = false', text)
    text = re.sub(r'(?ms)^\[discord\]\n.*?(?=^\[|\Z)', '', text)
    return text


def copy_world(source, target):
    """A copy of the world folder `source` at `target` (copy-on-write where the file system has it), without its
    session lock. Returns the seconds it took."""
    # The folder itself: `cp -a` copies a link as a link, and the run would then write to the original.
    source = Path(source).resolve()
    if not (source / 'level.dat').is_file():
        raise RuntimeError(f'{source} is not a world folder (no level.dat)')
    started = time.time()
    if os.name == 'nt':
        shutil.copytree(source, target, symlinks=True)
    else:
        # macOS's own cp by its path: a GNU one earlier in PATH has another option for the clone.
        clone = ['/bin/cp', '-ca'] if sys.platform == 'darwin' else ['cp', '-a', '--reflink=auto']
        try:
            subprocess.run([*clone, str(source), str(target)], check=True)
        except FileNotFoundError:
            shutil.copytree(source, target, symlinks=True)
    # The copy operations preserve nested links. Validate in the *copied* tree: even a link to
    # an absolute path inside the original world would otherwise let the benchmark write there.
    # Do not descend into directory symlinks; validate each entry before walking its children.
    root = target.resolve(strict=True)

    def walk_error(error):
        raise error

    for folder, dirs, files in os.walk(root, followlinks=False, onerror=walk_error):
        for name in dirs + files:
            path = Path(folder) / name
            try:
                resolved = path.resolve(strict=True)
            except (OSError, RuntimeError) as error:
                raise RuntimeError(f'world copy has an unresolvable path {path.relative_to(root)}') from error
            if not resolved.is_relative_to(root):
                raise RuntimeError(f'world copy has a path outside the copy: {path.relative_to(root)}')
    (target / 'session.lock').unlink(missing_ok=True)
    return round(time.time() - started, 1)


def wait_ready(bot_lines, bots, timeout, process):
    """Waits until the bots' per-second line says every bot is online and holds its chunks; returns when (seconds
    it waited). Raises when they don't within `timeout`, or when the bots stop."""
    started = time.time()
    while time.time() - started < timeout:
        for line in reversed(list(bot_lines)[-3:]):
            try:
                sample = json.loads(line)
            except ValueError:
                continue
            if isinstance(sample, dict) and 'ready' in sample:
                if sample.get('ready', 0) >= bots:
                    return round(time.time() - started, 1)
                break
        if process.poll() is not None:
            raise RuntimeError('the bots stopped before they held their chunks')
        time.sleep(1)
    raise RuntimeError(f'the bots did not all hold their chunks within {timeout} s')


def server_command(kind, directory, args):
    java = ['java', f'-Xms{args.heap}', f'-Xmx{args.heap}', '-Duser.timezone=UTC']
    if kind == 'vanilla':
        _, jars, libraries = base.verify_artifacts()
        classpath = os.pathsep.join(map(str, [jars['server'], *libraries]))
        return [*java, '-cp', classpath, 'net.minecraft.server.Main', 'nogui']
    if kind == 'paper':
        lock, jars, _ = base.verify_artifacts()
        jar, _ = paper_jar()
        # Paperclip's cache, libraries and patched jar are shared by every run; the pinned server jar (your
        # copy) seeds its cache, so it never downloads Mojang's.
        shared = lab.LOCAL / 'server-bench/paper-shared'
        cache = shared / 'cache'
        cache.mkdir(parents=True, exist_ok=True)
        mojang = cache / f'mojang_{lock["minecraft"]["version"]}.jar'
        if not mojang.exists():
            shutil.copyfile(jars['server'].parent / 'server.jar', mojang)
        for name in ('libraries', 'versions'):
            (shared / name).mkdir(exist_ok=True)
        # Paperclip keeps cache/, libraries/ and versions/ under bundlerRepoDir: no folder links, which some
        # network shares refuse.
        java.append(f'-DbundlerRepoDir={shared}')
        # Paper refuses a second login from one address within 4 s (bukkit.yml's connection-throttle), and
        # every bot comes from the same one. Off, as on vanilla; Paper fills in the rest of the file.
        (directory / 'bukkit.yml').write_text('settings:\n  connection-throttle: -1\n')
        return [*java, '-jar', jar, '--nogui']
    if kind == 'fabric':
        _, jars, libraries = base.verify_artifacts()
        mods = directory / 'mods'
        mods.mkdir()
        for jar in fabric_mods()[0]:
            shutil.copyfile(jar, mods / jar.name)
        classpath = os.pathsep.join(map(str, [jars['server'], *libraries, *runtime.fabric_libraries()]))
        return [*java, '-Dfabric.log.disableAnsi=true', '-cp', classpath,
                'net.fabricmc.loader.impl.launch.knot.KnotServer', 'nogui']
    if kind == 'pumpkin':
        if not args.pumpkin:
            raise RuntimeError('--pumpkin names the Pumpkin binary to run')
        if args.pumpkin_files is None:
            args.pumpkin_files = pumpkin_defaults(args.pumpkin, directory.parent)
        for name, text in args.pumpkin_files.items():
            (directory / name).parent.mkdir(parents=True, exist_ok=True)
            (directory / name).write_text(pumpkin_config(text, args.port, args) if '[networking.java]' in text else text)
        return [args.pumpkin]
    server = BIN / f'horizon-server{EXE}'
    subprocess.run([server, '--dir', directory, 'import', directory / 'server.properties'], check=True,
                   capture_output=True)
    toml = directory / 'server.toml'
    if getattr(args, 'world', None):
        # The copy's level.dat names the mods the real server ran (a code mod such as `smp`), which a bench box
        # does not have: without this the game refuses to open the copy. The copy is thrown away, so it may lose
        # those mods' blocks.
        toml.write_text(harden_toml(toml.read_text(), bool(args.bots_via)) + '\n[missing_mods]\nallow = true\n')
    # The same settings, without the web panel.
    toml.write_text(re.sub(r'(?m)^bind = "127\.0\.0\.1:8130"', 'bind = ""', toml.read_text()))
    if args.anticheat:
        # Every check on with its defaults (docs/anticheat.md), to measure what it costs. The bots move
        # by their own rules, not vanilla's: the prediction plays every move again but, with this
        # tolerance, flags none (an honest player's moves agree).
        toml.write_text(toml.read_text()
                        + '\n[anticheat]\nenabled = true\n[anticheat.prediction]\ntolerance = 1000.0\n')
    else:
        # The anticheat is on by default: off, to measure the server without it.
        toml.write_text(toml.read_text() + '\n[anticheat]\nenabled = false\n')
    if args.dab:
        # Mob AI far from players (docs/hosting.md): the defaults of Pufferfish's DAB.
        toml.write_text(toml.read_text() + '\n[entities]\ndab = true\n')
    if getattr(args, 'regions_on', False):
        # Region ticking (docs/hosting.md, "Regions"), with its default deadline.
        toml.write_text(toml.read_text() + '\n[regions]\nenabled = true\n')
    if getattr(args, 'max_view_distance', 0):
        # The far ring (docs/hosting.md, "Seeing further"): saved chunks past the view distance.
        text, found = re.subn(r'(?m)^max_view_distance = \d+', f'max_view_distance = {args.max_view_distance}',
                              toml.read_text())
        if not found:
            raise RuntimeError('server.toml has no max_view_distance to set')
        toml.write_text(text)
    return [server, '--dir', directory, 'run']


def report_line(seconds, extra=''):
    """The console line that records the measure window; the game ends a report at REPORT_MAX_SECONDS."""
    return ' '.join(['horizon-report', str(min(seconds, REPORT_MAX_SECONDS)), *extra.split()])


def saved_capture(lines, directory):
    """The capture the server said it saved (it prints the path from its own folder), or None."""
    for line in lines:
        if found := SAVED.search(line):
            return directory / found.group(1)
    return None


def attach_run(capture, record, directory, run=subprocess.run):
    """Adds the run's record to the capture as an attachment, with horizon-perf."""
    body = directory / 'run-record.json'
    body.write_text(json.dumps(record))
    run([PERF, 'attach', capture, '--name', RUN_RECORD, '--body', body], check=True, capture_output=True, text=True)


def start_profile(server, kind, args):
    """Has Horizon's console record the measure window; true when it was asked to (only Horizon writes captures)."""
    if args.profile is None or kind != 'horizon':
        return False
    server.console(report_line(args.seconds, args.profile))
    return True


def finish_profile(server, directory, result, run=subprocess.run):
    """Waits for the capture and attaches the run's record to it; a failure is noted, the run stands."""
    try:
        server.wait_for(SAVED.pattern, 120)
        capture = saved_capture(server.since(0), directory)
        attach_run(capture, {k: v for k, v in result.items() if k != 'bots_failed'}, directory, run)
        result['profile'] = str(capture)
    except (RuntimeError, subprocess.CalledProcessError, OSError) as e:
        result['profile_error'] = str(e)


def flag_count(directory):
    """The lines of Horizon's anticheat log: one a flag (none when it is off)."""
    log = directory / 'logs/anticheat.log'
    return len(log.read_text().splitlines()) if log.exists() else 0


def bots_command(args):
    """horizon-bots here, or through `--bots-via` (for example `ssh macmini`) on another machine."""
    if args.bots_via:
        return [*args.bots_via.split(), args.bots_bin or 'horizon-bots']
    return [args.bots_bin or BIN / f'horizon-bots{EXE}']


# How far above the spawn the bots fly: horizon-bots' default --height (--ground passes 0; fight bots keep the
# spawn's height). --spread puts them there, as high as they fly at the spawn: lower, a hill would bury them and
# the server refuse their moves.
BOT_HEIGHT = 24


def drain(stream, keep=40):
    """Reads a process's stream to its end on a thread of its own, so the process never blocks on a full pipe
    (horizon-bots' stderr), and keeps its last `keep` lines to explain a failure. Returns the lines and the
    thread, which ends with the stream."""
    tail = collections.deque(maxlen=keep)
    thread = threading.Thread(target=lambda: tail.extend(line.rstrip('\n') for line in stream), daemon=True)
    thread.start()
    return tail, thread


def spread_points(bots, size, seed):
    """`--spread N`: each bot's offset from the spawn in whole blocks, (dx, dz) inside the N × N square centred on
    it. The same seed gives the same points."""
    rng = random.Random(seed)
    half = size // 2
    return [(rng.randint(-half, half), rng.randint(-half, half)) for _ in range(bots)]


def bots_status(lines):
    """From horizon-bots' stdout so far: the first bot's spawn position and the bots online and failed in the
    latest second's line."""
    spawn, online, failed = None, 0, 0
    for line in lines:
        try:
            sample = json.loads(line)
        except ValueError:
            continue
        if isinstance(sample, dict) and 'spawn' in sample:
            spawn = sample['spawn']
        elif isinstance(sample, dict) and 't' in sample:
            online, failed = sample.get('online', 0), sample.get('failed', 0)
    return spawn, online, failed


def spread(server, bot_lines, bots, size, seed, wait, height=0):
    """Teleports Bot0, Bot1... to their spread points around the first bot's spawn, `height` blocks above it,
    once horizon-bots says every bot is online or failed, or after `wait` seconds. A bot takes a far teleport as
    its position and the new centre of its walk, not as a pull-back. Returns how many bots were online."""
    deadline = time.time() + wait
    while True:
        spawn, online, failed = bots_status(list(bot_lines))
        if spawn is not None and online + failed >= bots or time.time() >= deadline:
            break
        time.sleep(0.5)
    if spawn is None:
        raise RuntimeError(f'--spread: no bot spawned within {wait} s')
    x, y, z = spawn
    for i, (dx, dz) in enumerate(spread_points(bots, size, seed)):
        server.console(f'tp Bot{i} {x + dx} {y + height} {z + dz}')
    return online


def block_changes(window, summary):
    """A run with `build` bots: the block changes a second over the measured window, as the server told the bots
    of them, and over the whole run the chests they opened and the chat lines and /msg they sent."""
    if not summary.get('block_changes'):
        return {}
    out = {k: summary.get(k) for k in ('block_changes', 'chests_opened', 'chat_lines', 'msgs')}
    if len(window) > 1:
        out['block_changes_per_second'] = round(
            (window[-1]['block_changes'] - window[0]['block_changes']) / (len(window) - 1), 2)
    return out


def populate(server, spec, seed):
    """Fills the level around the players with `spec` = "items,carts,mobs" (counts), as a busy server has it: the
    entity tracker and the entity states cost by what is in the level, not only by how many players walk in it.
    Each one goes at a random offset of up to 120 blocks from a random player: the offsets
    come from the same seed on every run, but `execute at @r` picks the player with the server's own RNG, so the
    placements still differ between runs."""
    import random
    rng = random.Random(seed)
    counts = [int(n) for n in (spec.split(',') + ['0', '0'])[:3]]
    things = [
        ('item', '{Item:{id:"minecraft:cobblestone",count:1},Age:-32768s}'),
        ('minecart', ''),
        ('chicken', '{PersistenceRequired:1b}'),
    ]
    for count, (kind, data) in zip(counts, things):
        for _ in range(count):
            dx, dz = rng.randint(-120, 120), rng.randint(-120, 120)
            server.console(f'execute at @r run summon {kind} ~{dx} ~3 ~{dz} {data}'.rstrip())


def horizon_memory(directory):
    """The game's `memory` report (`horizon-ctl memory`), asked on its control endpoint
    (`.horizon/engine.json`: a port and a token), cut to what a benchmark compares; None if it can't be asked."""
    import socket
    try:
        endpoint = json.loads((directory / '.horizon' / 'engine.json').read_text())
        with socket.create_connection(('127.0.0.1', int(endpoint['port'])), timeout=60) as sock:
            lines = sock.makefile('rw', encoding='utf-8')
            replies = []
            for line in (f'auth {endpoint["token"]}', 'memory'):
                lines.write(line + '\n')
                lines.flush()
                replies.append(json.loads(lines.readline()))
    except (OSError, ValueError, KeyError) as e:
        return {'error': str(e)}
    report = replies[1]
    keep = ('process', 'allocator', 'columns', 'terrain_storage', 'light_queue', 'generation_queue')
    out = {k: report.get(k) for k in keep if k in report}
    generation = report.get('server_generation') or {}
    out['generation_mb'] = {k: v for k, v in generation.items() if k.endswith('_mb')}
    return out


def stopped_lines(lines):
    """The lines that say the game stopped and the supervisor started it again, with the error before each."""
    out = []
    for i, line in enumerate(lines):
        if 'The game stopped unexpectedly' in line:
            cause = next((l for l in reversed(lines[max(0, i - 30):i]) if 'ERROR' in l or 'panicked' in l), None)
            out.append(f'{cause.strip()} -> {line.strip()}' if cause else line.strip())
    return out


CHUNK_CACHE = re.compile(r'\[chunk-cache\] (\{.*\})')


def chunk_cache_stats(lines):
    """The last `[chunk-cache]` statistics line in `lines` (`HORIZON_CHUNK_STATS`), or None."""
    for line in reversed(lines):
        if match := CHUNK_CACHE.search(line):
            return json.loads(match.group(1))
    return None


def start_sidecars(server, args, port, bot_lines, stop):
    """`--churn`, `--slow` and `--hop` beside the main bots, until `stop` is set. Returns the threads and
    processes to wait for and end."""
    procs, threads = [], []

    def spawn(name, count, behaviour, seconds, *extra):
        proc = subprocess.Popen(
            [*bots_command(args), '--server', f'{args.connect}:{port}', '--bots', str(count), '--behaviour', behaviour,
             '--join-every', '0.5', '--seconds', str(max(int(seconds), 5)), '--seed', str(args.seed), '--name', name,
             *extra], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        procs.append(proc)
        return proc

    if args.churn:
        count, period = (int(n) for n in args.churn.split(','))

        def churn():
            # Players who leave and come back: each round is new names, so a new join and a new view.
            round_ = 0
            while not stop.is_set():
                proc = spawn(f'Churn{round_}x', count, 'walk', period)
                round_ += 1
                while proc.poll() is None and not stop.is_set():
                    time.sleep(0.5)
        threads.append(threading.Thread(target=churn, daemon=True))
    if args.slow:
        # Clients that connect and never read: what is sent to them queues up on the server.
        spawn('Slow', args.slow, 'walk', 10 ** 6, '--no-read')
    if args.hop:
        def hop():
            # Every few seconds half the bots go to the End and back: levels changing under the senders.
            while not stop.wait(args.hop):
                spawn_at, _, _ = bots_status(list(bot_lines))
                if spawn_at is None:
                    continue
                x, y, z = spawn_at
                for i in range(0, args.bots_hopping, 2):
                    server.console(f'execute in minecraft:the_end run tp Bot{i} {100 * i} 100 {100 * i}')
                if stop.wait(args.hop):
                    return
                for i in range(0, args.bots_hopping, 2):
                    server.console(f'execute in minecraft:overworld run tp Bot{i} {x + 40 * i} {y + BOT_HEIGHT} {z}')
        threads.append(threading.Thread(target=hop, daemon=True))
    for thread in threads:
        thread.start()
    return threads, procs


def horizon_server_env(regions_on, region_profile):
    env = lab.game_env(HORIZON_TRACE_MOVEMENT=1, HORIZON_REGIONS=int(regions_on))
    if regions_on:
        # The benchmark's region mode must agree with the mode the game uses.
        env.update(HORIZON_PARALLEL_TICK='1', HORIZON_REGION_THREADS='1')
    if region_profile:
        env['HORIZON_REGION_PROFILE'] = '1'
    return env


def run_once(kind, bots, behaviour, args, out, regions=None):
    """One run. `regions` is None for a server without the setting (or when --regions is plain on or off), else
    True or False, the side of a `--regions alternate` pair."""
    label = kind if regions is None else f'{kind}-regions-{"on" if regions else "off"}'
    args.regions_on = kind == 'horizon' and (args.regions == 'on' if regions is None else regions)
    name = f'{label}-{behaviour}-{bots}'
    directory = out / name
    shutil.rmtree(directory, ignore_errors=True)
    directory.mkdir(parents=True)
    port = args.port = lab.free_port()
    view = str(args.view or args.view_distance or PROPERTIES['view-distance'])
    props = dict(PROPERTIES, **{'server-port': str(port), 'level-seed': str(args.seed),
                                'view-distance': view, 'simulation-distance': str(args.simulation_distance or view)})
    if args.difficulty:
        props['difficulty'] = args.difficulty
    if args.ground:
        props.update({'level-type': 'minecraft\\:flat', 'generate-structures': 'false', 'gamemode': 'survival'})
    if behaviour in ('roam', 'stand'):
        # On foot: survival, and the server lets a bot hold its height.
        props.update({'gamemode': 'survival', 'allow-flight': 'true'})
    (directory / 'server.properties').write_text(''.join(f'{k}={v}\n' for k, v in props.items()))
    (directory / 'eula.txt').write_text('eula=true\n')
    result = {'server': label, 'bots': bots, 'behaviour': behaviour}
    if args.world:
        # A fresh copy of the world every run; the copy is deleted when the run is over.
        try:
            if kind != 'horizon':
                raise RuntimeError('--world is for the Horizon server')
            result['world_copy_seconds'] = copy_world(args.world, directory / 'world')
            if args.clone_players:
                cloned = world_players.assign(directory / 'world', bots)
                result['players_cloned'] = len(cloned)
                dims = {}
                for entry in cloned.values():
                    dims[entry['dim']] = dims.get(entry['dim'], 0) + 1
                result['player_dimensions'] = dims
        except (RuntimeError, OSError, subprocess.CalledProcessError, SystemExit) as e:
            result['error'] = f'the world copy: {e}'
            shutil.rmtree(directory / 'world', ignore_errors=True)
            return result
    command = server_command(kind, directory, args)
    if args.nice:
        command = ['nice', '-n', str(args.nice), *command]
    started = time.time()
    env = horizon_server_env(args.regions_on, args.region_profile) if kind == 'horizon' else None
    server = Server(command, directory, out / f'{name}.log', env=env)
    try:
        server.wait_for(PUMPKIN_READY if kind == 'pumpkin' else DONE, 600)
        result['start_seconds'] = round(time.time() - started, 2)
        # Every bot appears on the world spawn itself, not spread around it, so both servers see the same paths.
        server.console('gamerule respawn_radius 0')
        for rule in filter(None, args.gamerule.split(',')):
            server.console('gamerule ' + rule.replace('=', ' '))
        if args.farm:
            # A farm of mobs ~100 blocks east of the spawn, inside the simulation distance and far from
            # the bots: the mobs a player is not near, which DAB slows. Cows and villagers (zombies would burn in daylight), two blocks apart so cramming leaves them be.
            for i in range(args.farm):
                x, z = 90 + i % 40 * 2, -80 + i // 40 * 2
                mob_kind = 'minecraft:villager' if i % 2 else 'minecraft:cow'
                server.console(f'summon {mob_kind} {x} 100 {z} {{PersistenceRequired:1b}}')
        time.sleep(5)
        report = out / f'{name}-bots.json'
        # The far ring is a circle and goes on filling while a bot moves: the bots never hold a whole square of it,
        # so the warm-up covers its fill.
        far_ring = kind == 'horizon' and args.max_view_distance > int(view)
        gate = bool(bots and (args.world or args.wait_ready) and not far_ring)
        total = (bots * args.join_every + (args.ready_timeout if gate else 0) + args.warmup + args.seconds
                 + (200 if args.grid else 0))
        # The summary comes back on stdout after the per-second lines, so it works over ssh too.
        # No bots: the idle server, measured the same way.
        bot_process = subprocess.Popen(['true'] if bots == 0 else [
             *bots_command(args), '--server', f'{args.connect}:{port}', '--bots', str(bots),
             '--behaviour', behaviour, '--join-every', str(args.join_every), '--seconds', str(int(total)),
             '--seed', str(args.seed), '--report', '-', '--stdin-stop', '--view-distance',
             str(args.max_view_distance if far_ring else view),
             *(['--explore-speed', str(args.explore_speed)] if args.explore_speed else []),
             *(['--height', '0', '--ground'] if args.ground else []),
             *(['--say-every', str(args.chat_every)] if args.chat_every else []),
             *(['--capture', str(args.capture)] if args.capture else [])],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding='utf-8',
            errors='replace')
        bot_lines = []
        threading.Thread(target=lambda: bot_lines.extend(bot_process.stdout), daemon=True).start()
        # Unread, a chatty run's stderr fills the pipe and the bots block on it.
        bot_errors, errors_read = drain(bot_process.stderr)
        # All bots in, then the warm-up: after every bot holds its chunks, when it matters (a real world's chunks
        # come off the disk, so the first minutes are loading, not the work being measured). --spread waits for
        # the last bots inside the warm-up.
        time.sleep(bots * args.join_every)
        if gate:
            result['load_seconds'] = wait_ready(bot_lines, bots, args.ready_timeout, bot_process)
        warm_until = time.time() + args.warmup
        if args.spread and bots:
            result['spread_online'] = spread(server, bot_lines, bots, args.spread, args.seed, args.warmup,
                                             0 if args.ground or behaviour == 'fight' else BOT_HEIGHT)
        if args.entities:
            populate(server, args.entities, args.seed)
        time.sleep(max(0.0, warm_until - time.time()))
        grid = args.grid
        if grid:
            # Keep the original 13-column grid and allow several bots at each location.
            for b in range(bots):
                cell = b // args.grid_group
                server.console(f'tp Bot{b} {(cell % 13 - 6) * grid} 169 {(cell // 13 - 6) * grid}')
                time.sleep(0.02)
            time.sleep(45)
        if os.environ.get('HORIZON_BENCH_PROBE'):
            for b in range(0, bots, max(1, bots // 12)):
                server.console(f'data get entity Bot{b} Pos')
            time.sleep(2)
        stop_sidecars = threading.Event()
        args.bots_hopping = bots
        sidecars = start_sidecars(server, args, port, bot_lines, stop_sidecars) if kind == 'horizon' else ([], [])
        profiling = start_profile(server, kind, args)
        # Last periodic cache sample before measurement; not an exact boundary snapshot.
        cache_before = chunk_cache_stats(server.since(0)) if kind == 'horizon' else None
        measure_start = time.time()
        measure_lines = server.count()
        bot_start = len(bot_lines)
        rss, details = [], []
        sampler = TickSampler(server)
        _, last_cpu = tree_usage(server.process.pid)
        last_time = time.time()
        first_cpu, first_time = last_cpu, last_time
        first_detail = tree_detail(server.process.pid, args.region_profile)
        next_sample = last_time + 1
        next_query = time.time()
        next_save = time.time() + (args.save_every or 0)
        saves = []
        # A save in flight: (timer started just before the command, its deadline, first new line).
        pending_save = None
        # A `tick query` in flight, polled like the save: waiting it out blocked
        # the loop for up to five seconds, stalling both the sampler and the
        # save poll.
        while time.time() - measure_start < args.seconds:
            # Poll pending work finely instead of waiting it out, so the
            # one-second resource sampler keeps running through it.
            time.sleep(0.05 if pending_save or sampler.pending else 1)
            now = time.time()
            if now >= next_sample:
                r, c = tree_usage(server.process.pid)
                rss.append(r)
                last_cpu, last_time = c, now
                next_sample = now + 1
                if (d := tree_detail(server.process.pid, args.region_profile)) is not None:
                    details.append(d)
            if pending_save is not None:
                started, deadline, begin = pending_save
                # `save-all flush` returns after every queued chunk write is on disk. End
                # the duration at the line's arrival, not at this poll: the loop may have
                # been sampling (or a tick query may have just been answered) since.
                if (saved_at := server.line_time(begin, 'Saved the game')) is not None:
                    saves.append(round(saved_at - started, 3))
                    pending_save = None
                    next_save = now + args.save_every
                elif time.monotonic() >= deadline:
                    saves.append(None)
                    pending_save = None
                    next_save = now + args.save_every
            elif args.save_every and now >= next_save:
                # Start the timer here, immediately before the command: the
                # duration is the save's, not the sampling work before it.
                started = time.monotonic()
                begin = server.count()
                server.console('save-all flush')
                pending_save = (started, started + 60, begin)
            if sampler.pending is not None:
                sampler.poll()
            elif now >= next_query:
                sampler.begin()
                next_query = now + 5
        bot_end = len(bot_lines)
        # Freeze the log before memory queries, disconnects and optional linger.
        if args.regions_on:
            lines = server.since(measure_lines)
            result['region_windows'] = region_windows(lines, skip_partial=True)
            result['regions_profile'] = [line for line in lines if REGION_WINDOW.search(line)][-6:]
        if kind == 'horizon':
            # What holds the server's memory as the window ends (memory.rs): the columns by part, the
            # generation caches and the process, from the game's own census on its control endpoint.
            result['memory'] = horizon_memory(directory)
        # Only a snapshot taken while the bots are still connected is loaded memory: the sampling
        # loop's tick queries can run past the end of the bot run, and the bots can also disconnect
        # while the snapshot request itself is in progress, so check again after it returns.
        memory_loaded = engine_memory(directory) if kind == 'horizon' and bot_process.poll() is None else None
        if memory_loaded is not None and bot_process.poll() is not None:
            memory_loaded = None
        if memory_loaded is not None:
            memory_loaded['guest_stacks'] = stack_rss(server.process.pid)
        stop_sidecars.set()
        for proc in sidecars[1]:
            proc.terminate()
        # The bots end on their own at `total`; a run that gated on their chunks ends them here instead.
        try:
            bot_process.stdin.write('stop\n')
            bot_process.stdin.flush()
        except (BrokenPipeError, ValueError, OSError):
            pass
        bot_process.wait(timeout=total + 120)
        if args.linger:
            # The bots are gone: what the server gives back while nobody is on.
            linger_rss, linger_anon = [], []
            for _ in range(args.linger):
                time.sleep(1)
                linger_rss.append(tree_usage(server.process.pid)[0])
                if (d := tree_detail(server.process.pid)) is not None:
                    linger_anon.append(d['anon'])
            result['after_disconnect'] = {
                'seconds': args.linger,
                'rss_mb_end': round(linger_rss[-1] / 1e6, 1),
                'rss_mb_min': round(min(linger_rss) / 1e6, 1),
                'anon_mb_end': round(linger_anon[-1] / 1e6, 1) if linger_anon else None,
                'memory': engine_memory(directory) if kind == 'horizon' else None,
            }
        time.sleep(0.5)
        errors_read.join(timeout=5)
        if bot_process.returncode and bot_errors:
            # Why horizon-bots stopped, or which bots failed.
            result['bots_stderr'] = list(bot_errors)
        measured, window, rest = [], [], []
        for index, line in enumerate(list(bot_lines)):
            try:
                sample = json.loads(line)
            except ValueError:
                sample = None
            if isinstance(sample, dict) and 't' in sample:
                measured.append(sample)
                if bot_start <= index < bot_end:
                    window.append(sample)
            elif isinstance(sample, dict) and set(sample) == {'spawn'}:
                # The first bot's spawn position (horizon-bots prints it for perf_bench --server-bots).
                continue
            else:
                rest.append(line)
        summary_text = ''.join(rest)
        summary = json.loads(summary_text) if summary_text.strip() else {}
        report.write_text(json.dumps(summary, indent=2) + '\n')
        mean = lambda xs: round(statistics.fmean(xs), 2) if xs else None
        per_bot = summary.get('per_bot', [])
        by_behaviour = {}
        for b in per_bot:
            by_behaviour.setdefault(b['behaviour'], []).append(b)
        result.update({
            **tick_report(sampler.samples, args.regions_on),
            'rss_mb': {'mean': mean([r / 1e6 for r in rss]), 'max': round(max(rss) / 1e6, 1) if rss else None},
            # Total CPU time over total elapsed time, so samples spanning a
            # pending save (or a tick query) weigh by their span, not equally.
            'cpu_percent': round((last_cpu - first_cpu) / (last_time - first_time) * 100, 2) if last_time > first_time else None,
            **({'anon_mb': {'mean': mean([d['anon'] / 1e6 for d in details]),
                            'max': round(max(d['anon'] for d in details) / 1e6, 1)},
                # The sum of the processes' lifetime peaks (VmHWM), not the tree's peak at any one
                # moment: each process's peak can fall at a different time.
                'peak_rss_sum_mb': round(details[-1]['peak'] / 1e6, 1),
                'workers': {'min': min(d['workers'] for d in details), 'max': max(d['workers'] for d in details),
                            'mean': mean([d['workers'] for d in details])},
                # Busy share of the worker threads, over the intervals whose worker accounting is
                # complete (see worker_utilization).
                'worker_utilization': worker_utilization([first_detail, *details]) if first_detail and 'at' in first_detail else None} if details else {}),
            'seconds_to_98pct_unique': seconds_to_98pct_unique(measured, bots),
            'memory_loaded': memory_loaded,
            'chunks_per_second': mean([l['chunks_per_second'] for l in window]),
            # Over the measured window: different chunks reaching the bots, chunks they had dropped and got
            # again (walking back), ticks the bots stood still waiting for their own chunk, and moves the server
            # refused.
            **({k + '_per_second': round((window[-1][k] - window[0][k]) / max(len(window) - 1, 1), 2)
                for k in ('unique', 'forgotten', 'waited_ticks', 'pulled_back')} if len(window) > 1 else {}),
            'chunks_total': summary.get('chunks'),
            **block_changes(window, summary),
            # Per bot over the whole run: every chunk received, the different ones, and those sent again
            # while the bot still held them.
            'chunks_per_bot': {k: mean([b['chunks'] for b in v]) for k, v in by_behaviour.items()},
            'unique_chunks_per_bot': {k: mean([b['unique_chunks'] for b in v]) for k, v in by_behaviour.items()},
            'resent': summary.get('resent'),
            'pulled_back': summary.get('pulled_back'),
            'pulls': summary.get('pulls'),
            'respawns': summary.get('respawns'),
            'moved_too_quickly': sum('moved too quickly!' in l for l in server.since(0)),
            'anticheat_flags': flag_count(directory),
            'moved_wrongly': sum('moved wrongly!' in l for l in server.since(0)),
            'bots_joined': summary.get('joined'),
            # Wire bytes the bots received over the whole run (after compression), and sent.
            'bots_bytes_in': summary.get('bytes_in'),
            'bots_bytes_out': summary.get('bytes_out'),
            'chunk_cache_before': cache_before,
            # Last periodic sample at report time, possibly from teardown or linger.
            'chunk_cache': chunk_cache_stats(server.since(0)) if kind == 'horizon' else None,
            # From the bot's first packet to its spawn position, in ms.
            'join_ms': summary.get('join_time'),
            'bots_failed': [b for b in summary.get('per_bot', []) if b.get('error')],
            'tick_queries': len(sampler.samples),
            **({'save_all_seconds': saves} if args.save_every else {}),
            **save_stats(server.since(0)),
        })
        if kind == 'horizon' and args.regions != 'off':
            result.update(region_cost(result, window, extra_players=bool(args.churn or args.slow)))
        if args.region_profile and first_detail:
            result['region_threads'] = region_thread_usage([first_detail, *details])
        result['regions'] = args.regions_on
        if found := problems(server.since(0)):
            result['problems'] = found
        if profiling:
            finish_profile(server, directory, result)
        # A game that stopped was started again by the supervisor: what was measured after it is an empty
        # server, not this run.
        if stopped := stopped_lines(server.since(0)):
            result['error'] = 'the game stopped during the run: ' + ' / '.join(stopped[:2])
    except Exception as e:  # a failed run is reported, and the next one still runs
        result['error'] = str(e)
    finally:
        if server.stop():
            result['killed'] = True
        if args.world:
            shutil.rmtree(directory / 'world', ignore_errors=True)
    return result


# How far apart two servers' chunks a second (sent, and new) may be and still count as the same work: 10 %,
# or a chunk a second when there are few.
EQUAL_WORK = 0.10


def work(runs):
    """Each pass and bot count that ran on more than one server: every server's chunks sent and new chunks a
    second as a share of the busiest one's, the ticks a second its bots stood waiting for their own chunk,
    and whether the work was equal (within EQUAL_WORK on both)."""
    groups = {}
    for r in runs:
        if 'error' not in r:
            groups.setdefault((r['behaviour'], r['bots'], r.get('round', 0)), []).append(r)
    rows = []
    for (behaviour, bots, round_), group in groups.items():
        if len(group) < 2:
            continue
        row = {'behaviour': behaviour, 'bots': bots, 'round': round_, 'servers': {}, 'equal': True}
        for key in ('chunks_per_second', 'unique_per_second'):
            top = max(r.get(key) or 0 for r in group)
            for r in group:
                value = r.get(key) or 0
                share = round(value / top, 3) if top else 1.0
                row['servers'].setdefault(r['server'], {})[key] = {'value': value, 'share': share}
                if top - value > max(EQUAL_WORK * top, 1.0):
                    row['equal'] = False
        for r in group:
            row['servers'][r['server']]['waited_ticks_per_second'] = r.get('waited_ticks_per_second')
        rows.append(row)
    return rows


def region_cost(run, window, *, extra_players=False):
    """Normalize process and worker CPU separately. An overloaded server may tick slower than 20 Hz."""
    result = {'online_min': min((s['online'] for s in window), default=None),
              'ready_min': min((s['ready'] for s in window), default=None)}
    # Sidecar clients contribute CPU but their online time isn't in the main bots' samples.
    if extra_players:
        return result
    bots = run['bots']
    if not bots or result['online_min'] != bots or run['bots_failed'] or run['bots_joined'] != bots:
        return result
    if run['cpu_percent'] is not None:
        result['cpu_ms_per_player_second'] = round(run['cpu_percent'] * 10 / bots, 4)
    windows = run.get('region_windows') or {}
    cpu = windows.get('worker_cpu')
    if cpu and cpu['ticks'] == windows.get('region_ticks', {}).get('ticks'):
        result['worker_cpu_ms_per_player_server_tick'] = round(
            cpu['ms_per_tick'] * cpu['ticks'] / windows['ticks'] / bots, 5)
    return result


def region_pairs(runs):
    """Compare the two Horizon runs in each alternate round only when both did comparable work."""
    pairs = {}
    for run in runs:
        if run['server'] in ('horizon-regions-on', 'horizon-regions-off'):
            key = (run['behaviour'], run['bots'], run['round'])
            pairs.setdefault(key, {})[run['server']] = run
    rows = []
    for (behaviour, bots, round_), pair in pairs.items():
        if len(pair) != 2:
            continue
        off, on = pair['horizon-regions-off'], pair['horizon-regions-on']
        row = {'behaviour': behaviour, 'bots': bots, 'round': round_}
        rows.append(row)
        if any('error' in r or r.get('problems') for r in (off, on)):
            row['excluded'] = 'run errors or server problems'
        elif not bots or any(r.get('cpu_ms_per_player_second') is None for r in (off, on)):
            row['excluded'] = 'missing CPU or incomplete player population'
        elif not (on.get('region_windows') or {}).get('region_ticks'):
            row['excluded'] = 'no complete resident region sample'
        elif any(r.get(k) is None for r in (on, off) for k in ('chunks_per_second', 'unique_per_second')):
            row['excluded'] = 'missing chunk samples'
        elif not work([off, on])[0]['equal']:
            row['excluded'] = 'unequal chunk throughput'
        else:
            # Only process-wide costs cover the same work with and without region workers.
            for key, before, after in [('cpu', off['cpu_percent'], on['cpu_percent']),
                                       ('rss', off['rss_mb']['mean'], on['rss_mb']['mean'])]:
                if before and after is not None:
                    row[key + '_change_pct'] = round(100 * (after / before - 1), 2)
    return rows


def sides(kind, regions, round_):
    """The runs one server makes in a round: one, or with `--regions alternate` the two of Horizon (None: the
    setting doesn't apply). Regions off goes first in even rounds, on first in odd ones."""
    if kind != 'horizon' or regions != 'alternate':
        return [None]
    return [False, True] if round_ % 2 == 0 else [True, False]


def regions_summary(runs):
    """One line per run that loaded a world or ticked by regions: copy and load time, split ticks and landings."""
    lines = []
    for r in runs:
        if 'error' in r or not (r.get('load_seconds') is not None or r.get('region_windows') or r.get('problems')):
            continue
        parts = [f'{r["server"]} {r["behaviour"]} {r["bots"]} round {r.get("round", 0)}:']
        if r.get('load_seconds') is not None:
            parts.append(f'copy {r.get("world_copy_seconds")} s, bots held their chunks after {r["load_seconds"]} s')
        windows = r.get('region_windows')
        if windows:
            why = ', '.join(f'{k} {v}' for k, v in windows['reasons'].items()) or 'none'
            parts.append(f'split ticks {windows["split_ticks"]}/{windows["ticks"]} ({windows["split_share"]:.0%}); '
                         f'landed for: {why}')
            for kind in ('splits', 'merges'):
                events = windows.get(kind)
                if events:
                    parts.append(f'{kind} {events["count"]}')
                    if events['timed']:
                        parts.append(f'p99 {events["p99_ms"]} max {events["max_ms"]} ms')
            own = windows.get('region_ticks')
            if own:
                parts.append(f'region ticks {own["ticks"]}: avg {own["average"]} p95 {own["p95"]} p99 {own["p99"]} '
                             f'max {own["max"]} ms (worst window)')
            if cpu := windows.get('worker_cpu'):
                top = sorted(cpu['phases_ms'].items(), key=lambda pair: -pair[1])[:3]
                parts.append(f'worker CPU {cpu["ms_per_tick"]} ms/tick (' +
                             ', '.join(f'{k} {v}' for k, v in top) + ')')
            if detail := windows.get('worker_detail'):
                parts.append(f'missed {detail["missed"]}/{detail["scheduled"]}, '
                             f'mean start lag {detail["start_lag_ms"]} ms')
        if r.get('problems'):
            parts.append('PROBLEMS ' + json.dumps(r['problems']))
        lines.append(' '.join(parts))
    return lines


def versions(kinds):
    """The Paper build and the Fabric loader and Lithium versions that ran, for the report."""
    out = {}
    if 'paper' in kinds:
        out['paper_build'] = paper_jar()[1]
    if 'fabric' in kinds:
        out.update(fabric_mods()[1])
    return out


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--servers', default='horizon,vanilla', help='horizon, vanilla, paper, fabric (Lithium), pumpkin')
    parser.add_argument('--bots', default='1,10,25,50')
    parser.add_argument('--behaviour', default='walk,explore', help='one pass per behaviour (comma-separated)')
    parser.add_argument('--join-every', type=float, default=1.0)
    parser.add_argument('--chat-every', type=int, default=0,
                        help='every bot says a line in chat every N ticks (Horizon bots); 0, the default, never')
    parser.add_argument('--capture', type=Path, help='capture first bot play packets for protocol replay (overwritten each run)')
    parser.add_argument('--warmup', type=int, default=60)
    parser.add_argument('--view-distance', type=int, default=int(PROPERTIES['view-distance']),
                        help='server.properties view-distance (every server)')
    parser.add_argument('--save-every', type=int, default=0,
                        help='run `save-all flush` every N seconds of the measure window and report how long each takes; '
                             'the Horizon save-palette counters in the report also need HORIZON_SAVE_STATS=1 in the environment')
    parser.add_argument('--seconds', type=int, default=300)
    parser.add_argument('--seed', type=int, default=12345)
    parser.add_argument('--explore-speed', type=float, default=0,
                        help='blocks a second the explore bots fly (default: the bots\' 22, as fast as chunks '
                             'come); a speed both servers keep up with makes the explore pass equal work')
    parser.add_argument('--gamerule', default='',
                        help="more game rules for both servers, 'name=value,...' (locator_bar=false: Horizon has "
                             "no locator bar yet)")
    parser.add_argument('--entities', default='', metavar='ITEMS,CARTS,MOBS',
                        help='fill the level with this many dropped items, minecarts and chickens once the bots are in')
    parser.add_argument('--churn', default='', metavar='N,SECONDS',
                        help='horizon only: N more bots that leave and rejoin (as new players) every SECONDS')
    parser.add_argument('--slow', type=int, default=0, metavar='N',
                        help='horizon only: N more bots that connect and never read what they are sent')
    parser.add_argument('--hop', type=int, default=0, metavar='SECONDS',
                        help='horizon only: every SECONDS half the bots go to the End and back')
    parser.add_argument('--spread', type=int, default=0, metavar='N',
                        help='once the bots are in, teleport them to random points (from --seed) in an N × N square '
                             'centred on the spawn: a server whose players are spread out')
    parser.add_argument('--heap', default='4g', help='the Java heap, -Xms and -Xmx (vanilla, Paper, Fabric)')
    parser.add_argument('--out', type=Path, default=None, help='the report (JSON)')
    parser.add_argument('--nice', type=int, default=0, help='run the servers under nice -n N')
    parser.add_argument('--dab', action='store_true',
                        help="turn Horizon's mob AI throttling on (server.toml [entities] dab); Horizon only")
    parser.add_argument('--farm', type=int, default=0,
                        help='summon this many mobs ~100 blocks from the spawn, away from the bots (the DAB fixture)')
    parser.add_argument('--anticheat', action='store_true',
                        help="turn Horizon's anticheat on (server.toml [anticheat]); its flags are counted")
    parser.add_argument('--grid', type=int, default=os.environ.get('HORIZON_BENCH_GRID', '0'), metavar='BLOCKS',
                        help='teleport bots to a grid this many blocks apart after warmup, then settle for 45 s')
    parser.add_argument('--grid-group', type=int, default=1, metavar='N', help='bots per grid location')
    parser.add_argument('--region-profile', action='store_true',
                        help='record detailed region phase CPU/wall clocks and deadline counters with --regions')
    parser.add_argument('--regions', nargs='?', const='on', default='off', choices=['on', 'off', 'alternate'],
                        help="tick the world by regions (server.toml [regions] enabled); Horizon only. 'alternate' "
                             'runs regions off and on, one after the other (the other way round every second '
                             '--repeat round). Use --grid 1024 to separate players')
    parser.add_argument('--world', type=Path, default=None, metavar='DIR',
                        help='a world folder (it holds level.dat): every run gets a fresh copy of it, deleted after the '
                             'run; the original is never written. Horizon only')
    parser.add_argument('--clone-players', action='store_true',
                        help="with --world: Bot0..BotN-1 get the saved data of the world's N most recently active "
                             'players (tools/world_players.py), to start where those players were')
    parser.add_argument('--wait-ready', action='store_true',
                        help='start the warm-up only once every bot holds the chunks round it (always with --world)')
    parser.add_argument('--ready-timeout', type=int, default=900,
                        help='seconds the bots get to hold their chunks (their join time not counted); the run '
                             'fails when they do not')
    parser.add_argument('--difficulty', choices=['peaceful', 'easy', 'normal', 'hard'],
                        help='server difficulty (default easy)')
    parser.add_argument('--simulation-distance', type=int, default=0,
                        help='server simulation distance (defaults to the view distance)')
    parser.add_argument('--view', type=int, default=0,
                        help='view distance of the server and the bots (default 10, or '
                             'HORIZON_BENCH_VIEW)')
    parser.add_argument('--max-view-distance', type=int, default=0, metavar='CHUNKS',
                        help='horizon only: server.toml max_view_distance, which the bots ask for too: the saved '
                             'chunks past the view distance (use --world with a pregenerated world)')
    parser.add_argument('--ground', action='store_true',
                        help='a flat survival world, the bots walking on its ground and saying so in every move '
                             "(what the anticheat's ground check judges)")
    parser.add_argument('--bots-via', default='', help="a command prefix to run the bots elsewhere ('ssh host')")
    parser.add_argument('--bots-bin', default='', help='horizon-bots (on the --bots-via machine)')
    parser.add_argument('--connect', default='127.0.0.1', help='the address the bots reach the server at')
    parser.add_argument('--pumpkin', type=Path, default=None, help='the Pumpkin binary (--servers pumpkin)')
    parser.add_argument('--profile', nargs='?', const='', default=None, metavar='ARGS',
                        help="record Horizon's measure window with horizon-report (ARGS: its flags, as "
                             "--profile=--no-samples) and attach the run's record to the capture")
    parser.add_argument('--linger', type=int, default=0, metavar='SECONDS',
                        help='after the bots leave, measure the memory the server gives back for this long')
    parser.add_argument('--repeat', type=int, default=1,
                        help='rounds: every server and bot count once per round, the servers alternated')
    args = parser.parse_args(argv)
    if args.grid < 0 or args.grid_group < 1 or (args.grid_group != 1 and not args.grid):
        parser.error('--grid needs positive spacing with --grid-group, and at least one bot per group')
    if args.grid and args.spread:
        parser.error('choose either --grid or --spread')
    if args.region_profile and args.regions == 'off':
        parser.error('--region-profile needs --regions on or alternate')
    if args.spread < 0:
        parser.error('--spread is the side of the square in blocks, 0 (off) or more')
    if args.linger < 0:
        parser.error('--linger is seconds to measure after the bots leave, 0 (off) or more')
    if args.max_view_distance and not 2 <= args.max_view_distance <= 127:
        parser.error('--max-view-distance is 2 to 127: what a client can ask for')
    if args.clone_players and not args.world:
        parser.error('--clone-players needs --world')
    return args


def main():
    args = parse_args()
    args.pumpkin_files = None
    out = lab.LOCAL / 'server-bench'
    out.mkdir(parents=True, exist_ok=True)
    runs = []
    for round_ in range(args.repeat):
        for behaviour in args.behaviour.split(','):
            for bots in [int(b) for b in args.bots.split(',')]:
                for kind in args.servers.split(','):
                    for regions in sides(kind, args.regions, round_):
                        label = kind if regions is None else f'{kind} regions {"on" if regions else "off"}'
                        print(f'{label}, {bots} {behaviour} bots...', flush=True)
                        result = run_once(kind, bots, behaviour, args, out, regions)
                        result['round'] = round_
                        runs.append(result)
                        print(json.dumps(result), flush=True)
    report = {
        'kind': 'horizon-server-benchmark',
        'date': datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds'),
        'machine': {'system': platform.system(), 'machine': platform.machine(), 'cpus': os.cpu_count()},
        'commit': subprocess.run(['git', 'rev-parse', 'HEAD'], cwd=ROOT, capture_output=True, text=True).stdout.strip(),
        'java': subprocess.run(['java', '--version'], capture_output=True, text=True).stdout.splitlines()[:1],
        'versions': versions(args.servers.split(',')),
        'settings': {**{k: v for k, v in vars(args).items() if k != 'pumpkin_files'}, 'out': str(args.out), 'world': str(args.world) if args.world else None,
                     'pumpkin': str(args.pumpkin) if args.pumpkin else None,
                     'capture': str(args.capture) if args.capture else None, 'properties': PROPERTIES},
        'runs': runs,
        'work': work(runs),
        **({'region_pairs': region_pairs(runs)} if args.regions == 'alternate' else {}),
    }
    path = args.out or out / 'report.json'
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(report, indent=2) + '\n')
    print(f'\n{"server":20} {"pass":8} {"bots":>4} {"start s":>8} {"scope":6} {"MSPT":>6} {"P95":>6} {"P99":>6} {"RSS MB":>7} '
          f'{"CPU %":>6} {"chunks/s":>8} {"/bot":>6} {"resent":>6} {"pulled":>6} {"joined":>6} {"join ms":>7}')
    for r in runs:
        if 'error' in r:
            print(f'{r["server"]:20} {r["behaviour"]:8} {r["bots"]:>4}  failed: {r["error"].splitlines()[0]}')
            continue
        # A mixed pass: every bot's.
        per_bot = r['chunks_per_bot'].get(r['behaviour']) or round((r['chunks_total'] or 0) / max(r['bots'], 1))
        scope = 'global' if r.get('mspt_scope') == 'global_server_thread' else 'server'
        print(f'{r["server"]:20} {r["behaviour"]:8} {r["bots"]:>4} {r["start_seconds"]:>8} {scope:6} {r["mspt"]["average"]!s:>6} '
              f'{r["mspt"]["p95"]!s:>6} {r["mspt"]["p99"]!s:>6} {r["rss_mb"]["mean"]!s:>7} {r["cpu_percent"]!s:>6} '
              f'{r["chunks_per_second"]!s:>8} {per_bot!s:>6} {r["resent"]!s:>6} {r["pulled_back"]!s:>6} '
              f'{r["bots_joined"]!s:>6} {(r.get("join_ms") or {}).get("p50_ms")!s:>7}')
    if reason := next((r['tps_unavailable_reason'] for r in runs if 'tps_unavailable_reason' in r), None):
        print(f'\n{reason} MSPT, P95 and P99 for regions-on runs describe that thread.')
    measured = [r for r in runs if (r.get('memory') or {}).get('columns')]
    if measured:
        print('\nColumns as the window ended (the game\'s census, MiB): total, blocks, light, biomes, sections, '
              'light arrays; terrain storage if reported:')
        for r in measured:
            c = r['memory']['columns']
            print(f'{r["server"]:8} {r["behaviour"]:8} {r["bots"]:>4}  {c["total_mb"]:>8} {c["blocks_mb"]:>8} '
                  f'{c["light_mb"]:>7} {c["biomes_mb"]:>6} {c["sections"]:>8} {c["light_arrays"]:>8}  '
                  f'{json.dumps(r["memory"].get("terrain_storage"))}')
    summary = regions_summary(runs)
    if summary:
        print('\nLoading and regions (split ticks count server-thread work, splits and merges count individual events):')
        print('\n'.join(summary))
    for pair in report.get('region_pairs', []):
        print('Regions on vs off:', json.dumps(pair))
    detailed = [r for r in runs if 'anon_mb' in r]
    if detailed:
        print(f'\n{"server":8} {"pass":8} {"bots":>4} {"anon MB":>8} {"peak sum MB":>13} {"workers":>9} {"busy":>5} '
              f'{"98% uniq s":>10} {"after MB":>8}')
        for r in detailed:
            w = r['workers']
            after = (r.get('after_disconnect') or {}).get('rss_mb_end')
            print(f'{r["server"]:8} {r["behaviour"]:8} {r["bots"]:>4} {r["anon_mb"]["mean"]!s:>8} '
                  f'{r["peak_rss_sum_mb"]!s:>13} {w["min"]:>4}-{w["max"]:<4} {r["worker_utilization"]!s:>5} '
                  f'{r["seconds_to_98pct_unique"]!s:>10} {after!s:>8}')
    built = [r for r in runs if 'block_changes' in r]
    if built:
        print('\nBlock changes a second (as the server told the bots; chests opened, chat lines, /msg in the run):')
        for r in built:
            print(f'{r["server"]:8} {r["behaviour"]:8} {r["bots"]:>4}  {r.get("block_changes_per_second")}  '
                  f'({r["chests_opened"]}, {r["chat_lines"]}, {r["msgs"]})')
    if report['work']:
        print(f'\nWork, against the busiest server (chunks a second sent, new; ticks a second bots waited):')
        for row in report['work']:
            cells = '  '.join(
                f'{server} {w["chunks_per_second"]["value"]} ({w["chunks_per_second"]["share"]:.0%}), '
                f'{w["unique_per_second"]["value"]} ({w["unique_per_second"]["share"]:.0%}), '
                f'{w["waited_ticks_per_second"]}' for server, w in row['servers'].items())
            print(f'{row["behaviour"]:8} {row["bots"]:>4}  {"equal" if row["equal"] else "NOT EQUAL"}  {cells}')
    print(f'\nWrote {path}')


if __name__ == '__main__':
    sys.exit(main())
