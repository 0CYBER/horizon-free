"""Run matched survival-bot workloads on a local headless Horizon build.

Each invocation retains its worlds, raw tick samples, RSS, logs and bot
reports in a new scratch directory. It binds only to loopback.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
from pathlib import Path
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lab  # noqa: E402

ARMS = {
    "off": "enabled = false\n",
    "alert": 'enabled = true\ntrack = "unstackable"\nmode = "alert"\n',
    "quarantine": (
        'enabled = true\ntrack = "valuables"\nmode = "quarantine"\n'
        '[antidupe.velocity]\nenabled = true\n'
    ),
}
PLOT_Y = 120
KIT = (
    "dirt 64", "oak_log 64", "stick 64", "purple_shulker_box",
    "diamond 16", "diamond_pickaxe", "golden_apple 32", "cobblestone 64",
)


def port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def percentile(values, q):
    return sorted(values)[min(int(len(values) * q), len(values) - 1)]


def save_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def request(control, line):
    address = json.loads(control.read_text())
    with socket.create_connection(("127.0.0.1", address["port"]), timeout=20) as connection:
        with connection.makefile("rwb") as reader:
            for text in (f'auth {address["token"]}', line):
                reader.write((text + "\n").encode())
                reader.flush()
                result = json.loads(reader.readline())
                if "error" in result:
                    raise RuntimeError(result["error"])
    return result


def console(control, command):
    return request(control, "console " + command)["output"]


def properties(game, server_port, count, seed, config):
    values = {
        "server-ip": "127.0.0.1",
        "server-port": server_port,
        "level-name": "world",
        "level-type": r"minecraft\:flat",
        "level-seed": seed,
        "generate-structures": "false",
        "gamemode": "survival",
        "force-gamemode": "true",
        "online-mode": "false",
        "white-list": "false",
        "enforce-whitelist": "false",
        "enforce-secure-profile": "false",
        "max-players": count + 1,
        "view-distance": 4,
        "simulation-distance": 4,
        "spawn-protection": 0,
        "pause-when-empty-seconds": -1,
        "sync-chunk-writes": "true",
    }
    (game / "server.properties").write_text("".join(f"{k}={v}\n" for k, v in values.items()))
    (game / "server.toml").write_text("[antidupe]\n" + config)
    (game / "eula.txt").write_text("eula=true\n")


@contextmanager
def server(args, game, log):
    root = Path(tempfile.mkdtemp(prefix="runtime-", dir=game))
    control = root / "control.json"
    scratch = {}
    for key in (
        "HORIZON_HOME", "HORIZON_LAUNCHER_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME",
        "HORIZON_LAUNCHER_TRASH", "HORIZON_LAUNCHER_CLIPBOARD", "HORIZON_LAUNCHER_DESKTOP",
    ):
        child = root / key.lower()
        child.mkdir()
        scratch[key] = child
    env = lab.game_env(**scratch)
    command = [
        args.engine, "--resources", args.resources, "--control-socket", control,
        "--game-dir", game, "--dedicated", "--nogui", "--universe", game,
    ]
    with log.open("wb") as output:
        began = time.monotonic()
        process = subprocess.Popen(
            command, cwd=game, env=env, stdin=subprocess.PIPE, stdout=output, stderr=output,
        )
        try:
            deadline = began + 600
            while True:
                if process.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError(f"server did not start. See {log}")
                try:
                    request(control, "server-status")
                    break
                except (OSError, ValueError):
                    pass
                except RuntimeError as error:
                    if str(error) != "the dedicated server is still starting":
                        raise
                time.sleep(0.2)
            yield process, control, time.monotonic() - began
        finally:
            if process.poll() is None:
                try:
                    console(control, "stop")
                    process.wait(timeout=120)
                except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired):
                    process.kill()
                    process.wait()
            process.stdin.close()


def plot(index):
    return (index % 5 * 8, PLOT_Y, index // 5 * 8)


def arena(args, root):
    game = root / "baseline"
    game.mkdir()
    properties(game, port(), args.bots, args.seed, ARMS["off"])
    with server(args, game, game / "server.log") as (_, control, _):
        max_x = 8 * min(4, args.bots - 1) + 3
        max_z = plot(args.bots - 1)[2] + 3
        for command in (
            "gamerule respawn_radius 0", "gamerule keep_inventory true",
            "gamerule spawn_mobs false", "gamerule mob_griefing false",
            f"forceload add -3 -3 {max_x} {max_z}",
        ):
            console(control, command)
        for i in range(args.bots):
            x, y, z = plot(i)
            deadline = time.monotonic() + 90
            while True:
                output = console(control, f"fill {x-3} {y-1} {z-3} {x+3} {y-1} {z+3} stone")
                if "That position is not loaded" not in output or time.monotonic() >= deadline:
                    break
                time.sleep(0.5)
            if not any("filled" in line.lower() for line in output):
                raise RuntimeError(f"could not lay floor for plot {i}: {output}")
            output = console(control, f"setblock {x+1} {y} {z} chest")
            if not any("changed" in line.lower() or "placed" in line.lower() for line in output):
                raise RuntimeError(f"could not place chest for plot {i}: {output}")
        console(control, f"setworldspawn 0 {PLOT_Y} 0")
    return game / "world"


def stage(control, names, staged):
    pending = sorted(name for name in names if name not in staged and re.fullmatch(r"Bot[0-9]+", name))

    def prepare(name):
        x, y, z = plot(int(name[3:]))
        for i, item in enumerate(KIT):
            console(control, f"item replace entity {name} hotbar.{i} with {item}")
        console(control, f"effect give {name} hunger 600 4 true")
        console(control, f"spawnpoint {name} {x} {y} {z}")
        console(control, f"tp {name} {x+0.5} {y} {z+0.5} 0 0")
        return name

    if pending:
        with ThreadPoolExecutor(max_workers=6) as workers:
            staged.update(workers.map(prepare, pending))


def rss_bytes(process):
    for line in Path(f"/proc/{process.pid}/status").read_text().splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1]) * 1024
    raise RuntimeError(f"server {process.pid} has no resident set")


def bytes_on_disk(root):
    wal = root / "wal.log"
    history = root / "history"
    return {
        "wal": wal.stat().st_size if wal.is_file() else 0,
        "history": sum(p.stat().st_size for p in history.iterdir() if p.is_file())
        if history.is_dir() else 0,
    }


def status(control, enabled):
    output = console(control, "antidupe status")
    counts = {
        label: int(value)
        for line in output if "alerts:" in line
        for label, value in re.findall(r"([A-Za-z]+)=([0-9]+)", line)
    }
    if bool(counts) != enabled:
        raise RuntimeError(f"unexpected anti-dupe status {output}")
    return {"text": output, "counts": counts, "total": sum(counts.values())}


def arm(args, root, world, name):
    print(f"{name}: starting", flush=True)
    game = root / name
    game.mkdir()
    shutil.copytree(world, game / "world")
    ledger = game / "world" / "horizon-antidupe"
    server_port = port()
    properties(game, server_port, args.bots, args.seed, ARMS[name])
    report = game / "bot-report.json"
    ticks, rss, storage, statuses, checkpoint = [], [], [], [], None
    with server(args, game, game / "server.log") as (process, control, startup):
        command = [
            args.client, "--server", f"127.0.0.1:{server_port}", "--bots", str(args.bots),
            "--behaviour", "survive", "--survive-at", f"0,{PLOT_Y},0", "--view-distance", "4",
            "--join-every", "0.08", "--seconds", str(args.seconds + 12),
            "--seed", str(args.seed), "--report", report,
        ]
        staged = set()
        with (game / "bots.log").open("wb") as log:
            bots = subprocess.Popen(command, cwd=game, stdout=log, stderr=log)
            try:
                deadline = time.monotonic() + 90
                while len(staged) < args.bots:
                    names = [p["name"] for p in request(control, "server-status")["players"]]
                    stage(control, names, staged)
                    if time.monotonic() > deadline or bots.poll() is not None:
                        raise RuntimeError(f"only {len(staged)} bots joined. See {log.name}")
                    time.sleep(0.2)
                start = time.monotonic()
                cursor = request(control, "server-tick-times")["end"]
                print(f"{name}: {len(staged)} bots staged", flush=True)
                next_disk = next_status = 0
                killed = False
                while bots.poll() is None:
                    elapsed = time.monotonic() - start
                    sample = request(control, "server-tick-times")
                    end, ring = sample["end"], sample["nanos"]
                    if end - cursor > len(ring):
                        raise RuntimeError(f"lost tick samples in {name}: {cursor}..{end}")
                    ticks.extend(ring[i % len(ring)] for i in range(cursor, end))
                    cursor = end
                    rss.append(rss_bytes(process))
                    if elapsed >= next_disk:
                        storage.append({"seconds": elapsed, **bytes_on_disk(ledger)})
                        next_disk += 10
                    if elapsed >= next_status:
                        statuses.append(status(control, name != "off"))
                        next_status += 60
                    if not killed and elapsed >= args.seconds / 3:
                        console(control, "kill Bot0")
                        killed = True
                    if checkpoint is None and elapsed >= args.seconds * 2 / 3:
                        before = time.monotonic()
                        output = console(control, "save-all flush")
                        checkpoint = {"seconds": time.monotonic() - before, "output": output}
                    time.sleep(1)
                bots.wait()
                duration = time.monotonic() - start
                summary = json.loads(report.read_text())
                if bots.returncode or summary["joined"] != args.bots or duration < args.seconds - 3:
                    raise RuntimeError(f"workload incomplete for {name}. See {log.name}")
            finally:
                if bots.poll() is None:
                    bots.kill()
                    bots.wait()
        final_status = status(control, name != "off")
        storage.append({"seconds": duration, **bytes_on_disk(ledger)})
    shutdown_size = bytes_on_disk(ledger)
    with server(args, game, game / "restart.log") as (_, control, restart):
        # Rejoin a saved player so the restart exercises both persisted chunks and a player file.
        with (game / "restart-bot.log").open("wb") as log:
            subprocess.run([
                args.client, "--server", f"127.0.0.1:{server_port}", "--bots", "1",
                "--behaviour", "idle", "--seconds", "4", "--height", "0", "--ground",
            ], stdout=log, stderr=log, check=True, timeout=40, cwd=game)
        clean = status(control, name != "off")
    dirty = None
    if name == "quarantine":
        with server(args, game, game / "before-kill.log") as (process, _, _):
            process.kill()
            process.wait()
        with server(args, game, game / "unclean-restart.log") as (_, control, seconds):
            dirty = {"startup_seconds": seconds, "status": status(control, True)}
    raw = {"ticks_ns": ticks, "rss_bytes": rss, "storage": storage, "statuses": statuses}
    save_json(game / "samples.json", raw)
    result = {
        "arm": name, "bots": args.bots, "seconds": duration, "start_seconds": startup,
        "ticks": len(ticks), "mspt": {
            "p50": percentile(ticks, .5) / 1e6, "p99": percentile(ticks, .99) / 1e6,
            "max": max(ticks) / 1e6,
        },
        "rss_bytes": {"p50": percentile(rss, .5), "peak": max(rss)},
        "peak_storage_bytes": {kind: max(row[kind] for row in storage) for kind in shutdown_size},
        "shutdown_storage_bytes": shutdown_size, "checkpoint_command": checkpoint,
        "provenance": final_status, "clean_restart": {"startup_seconds": restart, "status": clean},
        "unclean_restart": dirty, "survival": summary["survival"],
    }
    save_json(game / "result.json", result)
    print(json.dumps(result), flush=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("engine", "client", "resources", "scratch"):
        parser.add_argument(f"--{flag}", type=Path, required=True)
    parser.add_argument("--bots", type=int, default=25)
    parser.add_argument("--seconds", type=int, default=180)
    parser.add_argument("--seed", type=int, default=12345)
    parser.add_argument("--arm", choices=ARMS, action="append")
    args = parser.parse_args()
    if not 1 <= args.bots <= 100 or args.seconds < 5:
        parser.error("use 1 to 100 bots and at least five seconds")
    for flag in ("engine", "client", "resources", "scratch"):
        setattr(args, flag, getattr(args, flag).resolve(strict=True))
    root = Path(tempfile.mkdtemp(prefix="antidupe-survival-", dir=args.scratch))
    print(root, flush=True)
    world = arena(args, root)
    results = []
    for name in args.arm or ARMS:
        results.append(arm(args, root, world, name))
        save_json(root / "result.json", results)


def interrupted(_signal, _frame):
    raise KeyboardInterrupt


if __name__ == "__main__":
    for sig in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupted)
    main()
