#!/usr/bin/env python3
"""Clientbound End credits return order against the pinned dedicated server.

Two fresh players return through the first-exit credits: default world spawn
and a personal spawn in another dimension. Both servers use copies of one
vanilla-generated save. Inside PlayerList.respawn (restoreFrom's abilities
through initInventoryMenu's contents) every packet is compared in order.
Across the wider WIN_GAME to sync interval, check for extra respawns,
teleports, load events and portal sounds, including after the inventory.
The optional server tap compares *every* play packet against the proxy.

  cargo build --locked -p horizon-game -p horizon-client-lib --bin horizon-client --features horizon-client-lib/wire-fixture
  python3 tools/test_credits_respawn_parity.py --binary target/debug/horizon-client --check-tap
"""
import argparse
import itertools
import os
from pathlib import Path
import tempfile
import threading

if __package__:
    from . import net_capture, test_locator_bar_parity as net, wire_fixture
    from .wire_stream import Reader
else:
    import net_capture
    import test_locator_bar_parity as net
    import wire_fixture
    from wire_stream import Reader

PLAYER = 'Alice'
ROUTES = {'world': 'minecraft:overworld', 'personal': 'minecraft:the_nether'}
WIN_GAME, LOAD_START, PORTAL_SOUND = 4, 13, 1032


def event(row):
    return bytes.fromhex(row['data'])[0]


def dimension(row):
    reader = Reader(bytes.fromhex(row['data']))
    reader.varint()
    return reader.string()


def credits(rows):
    """No sorting, de-duplication, or skipped intervening packets in the response."""
    sequence = []
    inside = finished = False
    for row in rows:
        name = row['name']
        if name == 'game_event' and event(row) == WIN_GAME:
            sequence.append(('win_game',))
            continue
        if not sequence:
            continue
        if name == 'player_abilities' and not finished:
            inside = True
        if name == 'respawn':
            sequence.append((name, dimension(row), bytes.fromhex(row['data'])[-1]))
        elif name == 'player_position':
            position = wire_fixture.fields(name, bytes.fromhex(row['data']))
            sequence.append((name, int.from_bytes(position['relatives'], 'big')))
        elif name == 'game_event' and event(row) == LOAD_START:
            sequence.append(('level_chunks_load_start',))
        elif name == 'level_event' and int.from_bytes(bytes.fromhex(row['data'])[:4], 'big') == PORTAL_SOUND:
            sequence.append(('portal_sound',))
        elif inside:
            sequence.append((name,))
            if name == 'container_set_content':
                inside, finished = False, True
    return sequence


def compare(route, reference, actual):
    for index, (a, b) in enumerate(itertools.zip_longest(reference, actual)):
        if a != b:
            raise AssertionError(f'{route} connection 1 index {index}: vanilla {a}, Horizon {b}')
    for name in ('win_game', 'player_abilities', 'respawn', 'player_position', 'level_chunks_load_start',
                 'container_set_content'):
        if sum(item[0] == name for item in reference) != 1:
            raise AssertionError(f'{route}: expected exactly one {name}: {reference}')
    if ('portal_sound',) in reference or not any(p[:2] == ('respawn', ROUTES[route]) for p in reference):
        raise AssertionError(f'{route}: wrong destination or portal sound: {reference}')


def generate(java, build):
    directory = build / 'generate'
    net.server_dir(directory)
    server = net.Server(java, directory, 'generate')
    try:
        server.wait_for(r'Done \(')
        for command, ack in [('gamerule spawn_mobs false', 'spawn_mobs'),
                             ('gamerule respawn_radius 0', 'respawn_radius'),
                             ('setworldspawn 0 -60 0', 'world spawn'),
                             ('execute in minecraft:the_end run forceload add 8 8', 'force loaded'),
                             ('execute in minecraft:the_nether run forceload add 5 5', 'force loaded'),
                             ('execute in minecraft:the_end run setblock 8 120 8 end_portal', 'Changed'),
                             ('execute in minecraft:the_nether run setblock 5 139 5 stone', 'Changed'),
                             ('save-all flush', 'Saved the game')]:
            start = len(server.lines)
            server.console(command)
            server.console('say ready-' + str(start))
            server.wait_for(f'\\[Server\\] ready-{start}$', timeout=60)
            if not any(ack in line for line in server.lines[start:]):
                raise AssertionError(f'world setup failed: {command}')
    finally:
        server.stop()
    return directory / 'world'


def run(command, client_command, build, world, side, route, tap=False):
    label = f'{side}-{route}'
    directory = build / label
    port = net.server_dir(directory, world)
    capture = directory / 'fixture.jsonl'
    tap_dir = directory / 'outgoing'
    if tap:
        tap_dir.mkdir()
        os.environ['HORIZON_WIRE_FIXTURE'] = str(tap_dir)
    try:
        server = net.Server(command, directory, label)
    finally:
        if tap:
            del os.environ['HORIZON_WIRE_FIXTURE']
    won, landed, loading = threading.Event(), threading.Event(), threading.Event()
    disconnected = threading.Event()
    transitions = []

    def observe(name, row):
        if name in ('respawn', 'game_event', 'player_position', 'level_event', 'disconnect'):
            transitions.append((name, event(row) if name == 'game_event' else None))
        if name == 'disconnect':
            disconnected.set()
        elif name == 'game_event' and event(row) == WIN_GAME:
            won.set()
        elif won.is_set():
            if name == 'player_position':
                landed.set()
            if name == 'game_event' and event(row) == LOAD_START:
                loading.set()

    try:
        server.wait_for(r'Done \(')
        proxy = net.free_port()
        with net_capture.sealed_proxy(proxy, port, capture, observe), (directory / 'client.log').open('w') as log:
            client = net.Client(client_command, proxy, directory / 'session.txt', log)
            try:
                client.tell(f'join {PLAYER}')
                client.sync([PLAYER])
                if route == 'personal':
                    client.tell(f'send-cmd {PLAYER} execute in minecraft:the_nether run spawnpoint @s 5 140 5')
                    client.sync([PLAYER])
                client.tell(f'send-cmd {PLAYER} execute in minecraft:the_end run tp @s 8.5 120 8.5 0 0')
                if not won.wait(60):
                    raise AssertionError(f'{label}: did not reach credits: {transitions}')
                client.tell(f'respawn {PLAYER}')
                if not landed.wait(60) or not loading.wait(15):
                    raise AssertionError(f'{label}: no return position or loading event: {transitions}')
                client.sync([PLAYER])
                # Let the server drain its queue through Disconnect rather
                # than cutting off a still arriving chunk batch.
                server.console(f'kick {PLAYER} fixture complete')
                if not disconnected.wait(15):
                    raise AssertionError(f'{label}: missing final disconnect')
                client.end()
            finally:
                client.kill()
        server.wait_for(r'left the game|lost connection', timeout=30)
    finally:
        server.stop()
    streams = net_capture.load_sealed(capture)
    if tap:
        difference = wire_fixture.compare(streams, net_capture.load_sealed(tap_dir))
        if difference:
            raise AssertionError(f'{label} server tap vs proxy: {difference}')
        print(f'{label}: outgoing chain matches proxy ({len(streams[1])} packets)', flush=True)
    sequence = credits(streams[1])
    print(f'{label}: {sequence}', flush=True)
    return sequence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path)
    parser.add_argument('--check-tap', action='store_true', help='also validate a wire-fixture build against the proxy')
    args = parser.parse_args()
    if args.check_tap and not args.binary:
        parser.error('--check-tap requires --binary built with horizon-client-lib/wire-fixture')
    net.PLAYERS = [PLAYER]
    net.PROPERTIES.update({'server-ip': '127.0.0.1', 'view-distance': '2', 'simulation-distance': '2'})
    with tempfile.TemporaryDirectory(prefix='hz-credits-') as scratch:
        _, build, java, native, client = net.sides(scratch, args.binary.resolve() if args.binary else None)
        world = generate(java, build)
        results = {}
        for route in ROUTES:
            reference = run(java, client, build, world, 'vanilla', route)
            actual = run(native, client, build, world, 'horizon', route, args.check_tap)
            results[route] = reference, actual
        for route, pair in results.items():
            compare(route, *pair)
    print('End credits return: both routes match vanilla')


if __name__ == '__main__':
    main()
