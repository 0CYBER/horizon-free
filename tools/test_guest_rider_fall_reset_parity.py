#!/usr/bin/env python3
"""A connected player that boards a vehicle while it falls ends its fall, unless it gets out at once.

`LivingEntity.rideTick` calls `resetFallDistance` for a rider: the fall distance goes back to 0, and
`ServerPlayer` awards `fall_from_height` for the distance fallen until then. `Player.rideTick` lets a sneaking
rider out before that, and it keeps its fall (#24871).

A real protocol client joins a vanilla 26.3 dedicated server and Horizon's as a survival player in the air. The
world is frozen and stepped by hand. For a boat and for a minecart, seated and sneaking, the client sends one
position a block lower, the console seats the player in the vehicle, and the world steps once. Before and after,
the console reads the player's fall distance, whether it rides, and which of three `fall_from_height`
advancements it has. The two servers must answer the same.

    python3 tools/test_guest_rider_fall_reset_parity.py
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess

import fast_bins
import lab
import test_locator_bar_parity as net
from test_dedicated_server_parity import Server
from test_disconnect_crafting_parity import generate
from test_guest_upward_fall_reset_parity import PLAYER, observe, pack, step
from test_machine_recipe_placement_parity import Commands

CASES = [(vehicle, sneaking) for vehicle in ('oak_boat', 'minecart') for sneaking in (False, True)]


def seen_now(commands):
    seen = observe(commands)
    del seen['Pos']
    seen['riding'] = 'Test passed' in commands.reply(f'execute as {PLAYER} on vehicle if entity @s')
    return seen


def run(side, command, client_command, out, world):
    directory = out / side
    port = net.server_dir(directory, world)
    server = Server(command, directory, side)
    commands = Commands(server, out / f'{side}-commands.json')
    client = None
    seen = {}
    with (out / f'{side}-client.log').open('w') as log:
        try:
            server.wait_for(r'Done \(')
            commands.reply('tick freeze')
            client = net.Client(client_command, port, out / f'{side}-wire.txt', log)
            for option in ['chat on', 'flat-chat on', 'state on', 'players on']:
                client.tell(option)
            client.tell('join ' + PLAYER)
            client.sync([PLAYER])
            for text in ['gamerule show_advancement_messages false', f'gamemode survival {PLAYER}']:
                commands.reply(text)
            for vehicle, sneaking in CASES:
                label = f"{vehicle} {'sneaking' if sneaking else 'seated'}"
                commands.reply(f'tp {PLAYER} 12.5 110 12.5 0 0')
                client.sync([PLAYER])
                # A move up ends what is left of the last case's fall.
                client.tell(f'fallmove {PLAYER} 12.5 110.5 12.5 false')
                client.sync([PLAYER])
                step(server)
                commands.reply(f'advancement revoke {PLAYER} everything')
                client.tell(f'fallmove {PLAYER} 12.5 109.5 12.5 false')
                client.sync([PLAYER])
                step(server)
                client.tell(f"shift {PLAYER} {'on' if sneaking else 'off'}")
                client.sync([PLAYER])
                seen[f'{label}: falling'] = seen_now(commands)
                commands.reply(f'summon minecraft:{vehicle} 12.5 109 12.5 {{NoGravity:1b,Tags:["ride"]}}')
                commands.reply(f'ride {PLAYER} mount @e[tag=ride,limit=1]')
                step(server)
                client.sync([PLAYER])
                seen[f'{label}: boarded'] = seen_now(commands)
                client.tell(f'shift {PLAYER} off')
                client.sync([PLAYER])
                commands.reply('kill @e[tag=ride]')
                step(server)
                client.sync([PLAYER])
            client.end()
            client = None
        finally:
            if client:
                client.kill()
            server.stop()
    return seen


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, help='prebuilt Horizon game (otherwise build fast)')
    parser.add_argument('--out', type=Path, default=lab.LOCAL / 'guest-rider-fall-reset-parity')
    args = parser.parse_args()
    lock, jars, libraries = net.base.verify_artifacts()
    out = args.out.resolve()
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    classes = out / 'classes'
    classes.mkdir()
    source = lab.ROOT / 'mods/horizon/src/test/java'
    cp = os.pathsep.join(map(str, [jars['server'], *libraries]))
    subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none', '-nowarn',
                    '-sourcepath', source, '-cp', cp, '-d', classes,
                    source / 'dev/horizonlab/parity/LocatorBarClient.java'], check=True)
    client = ['java', '-Xmx512m', '-cp', str(classes) + os.pathsep + cp, 'dev.horizonlab.parity.LocatorBarClient']
    vanilla = ['java', '-Xmx1g', '-Duser.timezone=UTC', '-cp', cp, 'net.minecraft.server.Main', 'nogui']
    if args.binary:
        binary = args.binary.resolve(strict=True)
    else:
        subprocess.run(fast_bins.command('horizon-client'), cwd=lab.ROOT, check=True)
        metadata = json.loads(subprocess.check_output(
            ['cargo', 'metadata', '--no-deps', '--format-version', '1'], cwd=lab.ROOT, text=True))
        binary = Path(metadata['target_directory']) / 'fast' / (
            'horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    horizon = [binary, '--resources', lab.RESOURCES.resolve(), '--dedicated', '--nogui']
    net.PLAYERS = [PLAYER]
    net.PROPERTIES.update({'force-gamemode': 'false'})
    world = generate(vanilla, out)
    pack(world)
    seen = {side: run(side, command, client, out, world)
            for side, command in [('vanilla', vanilla), ('horizon', horizon)]}
    lab.write_json(out / 'report.json', seen)
    # Admission: on vanilla every player was falling before it boarded, the seated ones' falls ended there and
    # the sneaking ones got out with theirs.
    none = {'any': False, 'short': False, 'five': False}
    for vehicle, sneaking in CASES:
        label = f"{vehicle} {'sneaking' if sneaking else 'seated'}"
        before, after = (seen['vanilla'][f'{label}: {when}'] for when in ('falling', 'boarded'))
        assert before == {'fall_distance': '1.0d', 'riding': False, 'advancements': none}, (label, before)
        assert after == {'fall_distance': '1.0d' if sneaking else '0.0d', 'riding': not sneaking,
                         'advancements': none if sneaking else {'any': True, 'short': True, 'five': False}}, (
            label, after)
    differences = [label for label in seen['vanilla'] if seen['vanilla'][label] != seen['horizon'][label]]
    for label in differences:
        print(f"difference, {label}: vanilla {seen['vanilla'][label]}, horizon {seen['horizon'][label]}",
              flush=True)
    print(f"{len(seen['vanilla']) - len(differences)}/{len(seen['vanilla'])} observations match", flush=True)
    if differences:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
