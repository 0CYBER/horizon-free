#!/usr/bin/env python3
"""A dedicated server saves connected players on save-all/stop/SIGTERM and keeps safe data after a panic.

`MinecraftServer.runServer` catches what the tick throws and still stops the server. Horizon's
`stop_after_crash` does the same, but a panic can interrupt a guest's turn (the turn's state is
half done, and is written back into the player's record as the panic leaves the turn) or a
network tick that has the hub out (which puts it back as the panic leaves).
`HORIZON_CRASH_FIXTURE` makes the tick panic at one of those points. Each run below joins a real
Horizon client, who carries five diamonds, beside a chest of seven and a dropped stack of three.
Once joined, the player is given more diamonds, a different number each run, and only then is the
fixture armed (`HORIZON_CRASH_FIXTURE_AFTER`): the file the crash's stop writes is told apart from
the one before it. The server panics, and the run checks, from the files the server leaves:

- Connected player: save-all writes five diamonds while the player stays joined;
  stop writes the newer inventory of twelve diamonds.
- `guest`: the panic comes in the joined player's turn, with the hub in the game. The turn has
  written its state back, so the crash's save writes that player with the world (what moves
  between the two is `lan_actions/tests/crash_teardown_tests.rs`'s to check).
- `hub`: the panic comes in the network tick, which has the hub out, with a player in. The hub is
  back for the stop, which saves the player with the world.
- `guest*2`: a double fault. The panic comes again in the teardown, as the shutdown's; the players
  and then the world are saved all the same.

After each, the server exits with 1 (not an abort), the log says nothing about a player keeping
their last file, the player's file holds what they carried by then, the chest and the dropped stack
seven and three diamonds, and a block placed before the panic is still there on the next start.

Each fixture panics once, as a crash does, unless it names a count.
"""
import hashlib
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import uuid
import time
from pathlib import Path

try:
    from . import fast_bins, lab
    from .integration_env import run_game
    from .test_dedicated_server_parity import Server, write_server_dir, free_port
except ImportError:
    import fast_bins
    import lab
    from integration_env import run_game
    from test_dedicated_server_parity import Server, write_server_dir, free_port

PLAYER = 'Tester'


def binary():
    metadata = subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1'], cwd=lab.ROOT, text=True)
    import json
    return lab.binary(Path(json.loads(metadata)['target_directory']) / 'fast', 'horizon-client')


def start(directory, fixture=None, armed_by=None):
    if fixture:
        os.environ['HORIZON_CRASH_FIXTURE'] = fixture
    if armed_by:
        os.environ['HORIZON_CRASH_FIXTURE_AFTER'] = str(armed_by)
    try:
        server = Server([binary(), '--resources', lab.RESOURCES, '--dedicated', '--nogui'], directory, f'server-{(fixture or "clean").replace("*", "-x")}')
    finally:
        os.environ.pop('HORIZON_CRASH_FIXTURE', None)
        os.environ.pop('HORIZON_CRASH_FIXTURE_AFTER', None)
    server.wait_for(r'Done \(', timeout=600)
    return server


def join(port, out):
    """A real client in a thread: it joins, chats and leaves, or loses its server."""
    report = out / 'report.json'
    client_log = out / f'client-{uuid.uuid4().hex}.log'
    client_log.touch(exist_ok=False)

    def run():
        try:
            with client_log.open('w') as log:
                run_game([str(c) for c in [binary(), '--headless', '--resources', lab.RESOURCES, '--render-distance', 2, '--server',
                                           f'127.0.0.1:{port}', '--name', PLAYER]],
                         cwd=out, env=lab.game_env(HORIZON_NET_REPORT=report), stdout=log,
                         stderr=subprocess.STDOUT, timeout=120)
        except subprocess.TimeoutExpired:
            pass
    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    return thread, client_log


def offline_uuid(name):
    """`UUIDUtil.createOfflinePlayerUUID`."""
    digest = bytearray(hashlib.md5(f'OfflinePlayer:{name}'.encode()).digest())
    digest[6] = digest[6] & 0x0F | 0x30
    digest[8] = digest[8] & 0x3F | 0x80
    return str(uuid.UUID(bytes=bytes(digest)))


def player_files(directory):
    """The joined player's files (data, advancements, stats), by content. The server's own profile is
    not theirs: its files are written by every save."""
    folder = directory / 'world' / 'players'
    me = offline_uuid(PLAYER)
    return {str(p.relative_to(folder)): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(folder.rglob(f'*{me}*')) if p.is_file()}


def diamonds(items):
    return sum(item['count'] for item in items if item['id'] == 'minecraft:diamond')


def on_disk(directory, y):
    """The diamonds a run left on disk: in the player's file, in the chest at (1, 200 + y, 0) and in
    the item entities at that height."""
    try:
        from . import anvil_dump
    except ImportError:
        import anvil_dump
    world = directory / 'world'
    overworld = world / 'dimensions' / 'minecraft' / 'overworld'
    player = anvil_dump.plain(anvil_dump.read_dat(world / 'players' / 'data' / f'{offline_uuid(PLAYER)}.dat'), full=True)
    chunk = anvil_dump.plain(anvil_dump.region_chunks(overworld / 'region' / 'r.0.0.mca')[(0, 0)], full=True)
    chest = [e for e in chunk.get('block_entities', []) if (e['x'], e['y'], e['z']) == (1, 200 + y, 0)]
    entities = anvil_dump.plain(anvil_dump.region_chunks(overworld / 'entities' / 'r.0.0.mca'), full=True)
    dropped = [e['Item'] for c in entities.values() for e in c.get('Entities', [])
               if e['id'] == 'minecraft:item' and int(e['Pos'][1]) == 200 + y]
    return (diamonds(player.get('Inventory', [])), diamonds(i for e in chest for i in e.get('Items', [])),
            diamonds(dropped))


def crash(directory, fixture, port, out, trigger):
    armed_by = out / 'armed'
    armed_by.unlink(missing_ok=True)
    server = start(directory, fixture, armed_by)
    y = 200 + trigger['y']
    try:
        server.console('forceload add 0 0')
        # The chunk loads a moment after the forceload.
        for _ in range(100):
            server.console(f'setblock 0 {y} 0 minecraft:gold_block')
            time.sleep(0.5)
            if any('Changed the block' in l for l in server.lines):
                break
        else:
            raise AssertionError('the block was never placed:\n' + '\n'.join(server.lines[-20:]))
        server.console(f'setblock 1 {y} 0 minecraft:chest')
        server.console(f'item replace block 1 {y} 0 container.0 with minecraft:diamond 7')
        server.console(f'summon minecraft:item 2 {y} 0 {{Item:{{id:"minecraft:diamond",count:3}},NoGravity:1b,PickupDelay:32767s}}')
        server.console(f'say PLACED-{y}')
        server.wait_for(rf'\[Server\] PLACED-{y}')
        client, client_log = join(port, out)
        try:
            server.wait_for(rf'{PLAYER} joined the game', timeout=300)
        except AssertionError as error:
            try:
                tail = client_log.read_text(encoding='utf-8', errors='replace')[-3000:]
            except OSError:
                tail = 'no client log'
            raise AssertionError(f'{error}\nclient.log:\n{tail}') from None
        server.console(f'give {PLAYER} minecraft:diamond {trigger["give"]}')
        server.console(f'say GIVEN-{y}')
        server.wait_for(rf'\[Server\] GIVEN-{y}')
        armed_by.touch()
        deadline = time.time() + 120
        while server.process.poll() is None and time.time() < deadline:
            time.sleep(0.2)
        # An abort (a panic while panicking) exits otherwise.
        code = server.process.poll()
        assert code == 1, f'the server exited with {code}, not 1, after the panic'
        client.join(timeout=10)
    finally:
        server.stop()
    return '\n'.join(server.lines)


def carry_diamonds(directory):
    """The player joins, takes five diamonds and leaves with the server's stop."""
    try:
        from . import lan_e2e
    except ImportError:
        import lan_e2e
    port = free_port()
    write_server_dir(directory, port)
    server = start(directory)
    client = lan_e2e.Game('carry', lab.binary(binary().parent, 'horizon-ctl'), lab.RESOURCES)
    try:
        client.raw('launch', '--headless', '--game', binary())
        client.raw('connect', f'127.0.0.1:{port}', PLAYER)
        client.raw('wait-for', 'loaded', '--timeout', 300)
        server.wait_for(rf'{PLAYER} joined the game')
        server.console(f'give {PLAYER} minecraft:diamond 5')
        server.console('say GIVEN')
        server.wait_for(r'\[Server\] GIVEN')
        server.stop()
    finally:
        client.close()
        server.stop()
    return port


def connected_saves(build):
    """Save-all and stop persist a player who is still connected, before logout can save them."""
    try:
        from . import anvil_dump, lan_e2e
    except ImportError:
        import anvil_dump
        import lan_e2e
    directory = build / 'connected-server'
    port = free_port()
    write_server_dir(directory, port)
    server = start(directory)
    client = lan_e2e.Game('autosave', lab.binary(binary().parent, 'horizon-ctl'), lab.RESOURCES)
    file = directory / 'world' / 'players' / 'data' / f'{offline_uuid(PLAYER)}.dat'

    def diamonds():
        player = anvil_dump.plain(anvil_dump.read_dat(file), full=True)
        return sum(item['count'] for item in player['Inventory'] if item['id'] == 'minecraft:diamond')

    try:
        client.raw('launch', '--headless', '--game', binary())
        client.raw('connect', f'127.0.0.1:{port}', PLAYER)
        client.raw('wait-for', 'loaded', '--timeout', 300)
        server.wait_for(rf'{PLAYER} joined the game')
        assert not file.exists(), 'the player was already saved before save-all'
        server.console(f'give {PLAYER} minecraft:diamond 5')
        server.console('save-all flush')
        # Console commands execute in order: the marker follows the save barrier.
        server.console('say SAVED-CONNECTED-PLAYER')
        server.wait_for(r'\[Server\] SAVED-CONNECTED-PLAYER')
        assert not any(f'{PLAYER} left the game' in line for line in server.lines)
        assert diamonds() == 5, 'save-all did not persist the connected player inventory'
        server.console(f'give {PLAYER} minecraft:diamond 7')
        server.console('say STOP-WITH-CONNECTED-PLAYER')
        server.wait_for(r'\[Server\] STOP-WITH-CONNECTED-PLAYER')
        assert not any(f'{PLAYER} left the game' in line for line in server.lines)
        server.stop()
        assert diamonds() == 12, 'stop did not persist the newer connected player inventory'
    finally:
        client.close()
        server.stop()
    print('connected player save-all and stop: ok', flush=True)


def signal_saves(build):
    """SIGTERM stops the server as `stop` does (vanilla's shutdown hook): a connected player's
    inventory and ender chest changed since the last save are in their file afterwards."""
    try:
        from . import anvil_dump, lan_e2e
    except ImportError:
        import anvil_dump
        import lan_e2e
    directory = build / 'signal-server'
    port = free_port()
    write_server_dir(directory, port)
    server = start(directory)
    client = lan_e2e.Game('sigterm', lab.binary(binary().parent, 'horizon-ctl'), lab.RESOURCES)
    file = directory / 'world' / 'players' / 'data' / f'{offline_uuid(PLAYER)}.dat'
    try:
        client.raw('launch', '--headless', '--game', binary())
        client.raw('connect', f'127.0.0.1:{port}', PLAYER)
        client.raw('wait-for', 'loaded', '--timeout', 300)
        server.wait_for(rf'{PLAYER} joined the game')
        server.console(f'give {PLAYER} minecraft:diamond 9')
        server.console(f'item replace entity {PLAYER} enderchest.0 with minecraft:emerald 5')
        server.console('say GIVEN-BEFORE-SIGTERM')
        server.wait_for(r'\[Server\] GIVEN-BEFORE-SIGTERM')
        assert not file.exists(), 'the player was saved before the signal'
        server.process.send_signal(signal.SIGTERM)
        try:
            server.process.wait(timeout=120)
        except subprocess.TimeoutExpired:
            raise AssertionError('the server did not stop within 120 s of SIGTERM')
        server.reader.join(timeout=10)
        assert any('Saving players' in line for line in server.lines), \
            'SIGTERM ended the server without saving:\n' + '\n'.join(server.lines[-10:])
        assert file.exists(), 'SIGTERM ended the server without writing the player file'
        player = anvil_dump.plain(anvil_dump.read_dat(file), full=True)
        diamonds = sum(i['count'] for i in player['Inventory'] if i['id'] == 'minecraft:diamond')
        emeralds = sum(i['count'] for i in player.get('EnderItems', []) if i['id'] == 'minecraft:emerald')
        assert (diamonds, emeralds) == (9, 5), f'saved {diamonds} diamonds and {emeralds} ender chest emeralds, not 9 and 5'
    finally:
        client.close()
        server.stop()
    print('connected player saved on SIGTERM: ok', flush=True)


def main():
    subprocess.run(fast_bins.command('horizon-client', 'horizon-ctl'), cwd=lab.ROOT, check=True)
    build = lab.LOCAL / 'dedicated-crash-save'
    shutil.rmtree(build, ignore_errors=True)
    build.mkdir(parents=True)
    directory = build / 'server'
    out = build / 'client'
    out.mkdir()
    problems = []
    connected_saves(build)
    signal_saves(build)

    # A clean stop writes the player's file, with five diamonds.
    port = carry_diamonds(directory)
    if not player_files(directory):
        problems.append('the clean run wrote no player file')

    kept = ('The panic interrupted a player\'s turn: that player keeps the last saved file',
            'The panic interrupted the network tick')
    carried = 5
    for fixture, y, trigger in (
        ('guest', 0, {'y': 0, 'give': 1}),
        ('hub', 1, {'y': 1, 'give': 2}),
        ('guest*2', 2, {'y': 2, 'give': 3}),
    ):
        carried += trigger['give']
        point, _, twice = fixture.partition('*')
        log = crash(directory, fixture, port, out, trigger)
        if f'The server thread panicked: crash fixture at {point}' not in log:
            problems.append(f'{fixture}: no panic in the log')
        if twice and f'the server shutdown panicked: crash fixture at {point}' not in log:
            problems.append(f'{fixture}: no second panic in the shutdown')
        problems += [f'{fixture}: the log says {k!r}' for k in kept if k in log]
        # The stop that unwound logs no "Saving worlds": what the double fault saved is counted below.
        if not twice and 'Saving worlds' not in log:
            problems.append(f'{fixture}: the world was not saved')
        if (counted := on_disk(directory, y)) != (carried, 7, 3):
            problems.append(f'{fixture}: player, chest and dropped diamonds {counted}, not ({carried}, 7, 3)')
        # The next start finds the block placed before the panic.
        server = start(directory)
        try:
            server.console('forceload add 0 0')
            time.sleep(3)
            server.console(f'execute if block 0 {200 + y} 0 minecraft:gold_block run say FOUND-{point}{twice}')
            server.wait_for(rf'\[Server\] FOUND-{point}{twice}', timeout=60)
        except AssertionError:
            problems.append(f'{fixture}: the block placed before the panic is gone')
        finally:
            server.stop()
    for p in problems:
        print('FAIL', p)
    print('dedicated crash save:', 'ok' if not problems else 'FAILED')
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
