#!/usr/bin/env python3
"""Run the trusted view-center fixture in one isolated logic client.

Build cargo-horizon-mod from this checkout and use that executable. From the root, run
    cargo build --locked -p cargo-horizon-mod
    cargo-horizon-mod wasm-std <game-dir>/horizon-wasm-std.wasm
Copy tests/view-center-mod to a fresh target/view-center-mod in the checkout
(as in tools/lan_e2e.py). From that copy, run
    cargo-horizon-mod build --wasm
Pass the resulting target/horizon-mod/view_center_fixture.hmod to --mod.
The driver does not build, download, start a LAN server or open a window.
"""
import argparse
import math
from pathlib import Path
import time
import zipfile

try:
    from .test_agent_session import Suite, require, save
except ImportError:
    from test_agent_session import Suite, require, save


def exercise(run, package):
    std = run.game.resolve(strict=True).with_name('horizon-wasm-std.wasm')
    require(std.is_file(), f'missing shared Wasm standard library: {std}')
    with zipfile.ZipFile(package) as archive:
        require('mod.wasm' in archive.namelist(), 'expected a compiled Wasm package')

    cmd = run.command

    def loaded(chunk):
        return cmd('block', str(chunk[0] * 16 + 8), '64', str(chunk[1] * 16 + 8))['loaded']

    def check_stream(center, other):
        until = time.monotonic() + 90
        while not loaded(center) or loaded(other):
            require(time.monotonic() < until, f'expected {center} loaded and {other} unloaded')
            cmd('wait', '5')
        return cmd('state')['player']['position']

    with run.cli('wasm', 'logic', '--dev-mod', package.resolve(strict=True),
                 '--require-mod', 'view_center_fixture@0.1.0') as info:
        mod = next(m for m in info['mods'] if m['id'] == 'view_center_fixture')
        require(mod['enabled'] and mod['code'] and mod['version'] == '0.1.0',
                f'wrong fixture: {mod}')
        cmd('wait', '12')
        x, _, z = cmd('state')['player']['block_pos']
        home = (x // 16, z // 16)
        far = (home[0] + 40, home[1])
        start = check_stream(home, far)
        proof = dict(mod=mod, home=home, far=far, start=start, transitions=[])
        # The server hook intercepts "view". A reply alone does not prove
        # that chunk tracking moved independently of the player.
        for value, center, other in [(f'{far[0]} {far[1]}', far, home), ('off', home, far)]:
            since = str(cmd('events')['last'])
            cmd('chat', f'view {value}')
            reply = f'view centre {value}'
            cmd('wait-for', 'chat', reply, '--since', since, '--timeout', '15')
            event = next(e for e in cmd('events', '--since', since)['events']
                         if e['event'] == 'chat' and reply in e['text'])
            position = check_stream(center, other)
            require(math.dist(position, start) < 0.5, f'player moved from {start} to {position}')
            proof['transitions'].append(dict(event=event, loaded=center, unloaded=other,
                                             position=position))
        save(run.out / 'view-center.json', proof)


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--bin-dir', type=Path, required=True)
    parser.add_argument('--resources', type=Path, required=True)
    parser.add_argument('--mod', type=Path, required=True, help='trusted view_center_fixture.hmod')
    parser.add_argument('--game', type=Path, help='override horizon-client')
    parser.add_argument('--out', type=Path)
    args = parser.parse_args()
    exercise(Suite(args), args.mod)
    print('PASS: Wasm moved chunk tracking away and back without moving the player')


if __name__ == '__main__':
    main()
