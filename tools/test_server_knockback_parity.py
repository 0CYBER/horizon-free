#!/usr/bin/env python3
"""Knockback on a dedicated server, against vanilla's, seen by vanilla clients.

A vanilla dedicated server and Horizon's (`horizon-client --dedicated --nogui`) each serve a copy of one flat
world vanilla generated first, in survival on Normal, with Alice and Bob as operators. KnockbackClient, two
players made of vanilla's protocol code, joins them both and runs one script on each:

- Alice hits a cow and a zombie: a plain hit, a sprinting hit, Knockback II, a critical hit, and a plain hit on
  a mob in the air. The game is frozen around the hit (`/tick freeze`) and stepped a tick at a time: the mob's
  Motion just after the hit and its Pos and Motion over the next 20 ticks are compared exactly. The mobs are
  slowed to a stop (Slowness 128) so that their walking adds nothing;
- Alice hits Bob: a plain hit, sprinting, Knockback II, a critical hit, Bob behind a raised shield, Bob in
  netherite (knockback resistance), two plain hits a second apart, two sprinting hits a second apart (the
  first stops Alice's sprint), a mace smash, and a weak hit then a stronger one inside Bob's hurt cooldown.
  Bob's own ClientboundSetEntityMotionPacket (the knockback his client applies, Player.causeExtraKnockback),
  Alice's motion packets and her sprint flag as the server sets it are compared exactly;
- Bob, in creative, hits an end crystal (his own push, and Alice's, in survival nine blocks away: she is hurt and
  pushed by a blast Bob set off, or only hurt in Blast Protection armour);
- TNT goes off and a wind charge bursts beside a boat and a saddled horse Bob drives: his client is sent the vehicle's push
  (ServerExplosion.hurtEntities, `getControllingPassengerOrSelf`) and none of his own, as a passenger isn't pushed
  (`Entity.isPushedByExplosions`);
- a zombie hits Bob, twice: the knockback reaches Bob's client once his server-side copy has
  travelled a tick (the mob's hit, then ServerPlayer's travel, then ServerEntity.sendChanges). It is night, so
  that no zombie burns (a burning mob is in its hurt cooldown);
- a snowball, an egg and an arrow fly into Bob, the arrow off his middle: a snowball pushes him without damage, an
  egg does nothing, and a projectile pushes along its flight. With a raised shield, an arrow that starts in front of
  him and lands behind his shoulder gets past it (the shield goes by where the projectile is when it hits);
- Bob hits Alice just after her first airborne position. The motion packet must carry the jump's upward
  velocity, before the server's next travel tick reduces it.

The script waits on the server, not on the wall: `ticks N` is N ticks of its game clock (with a `sync` round trip
before and after, so each client holds what the server sent), `tickstep` is one `/tick step` that has run, `frozen`
a frozen game that has stopped, `hit` a hit that has landed (a frozen server still ticks its players, so a hit
lands in Alice's next tick), and `blast` a right click whose blast has moved a given entity (test_bed_explosion_parity).
A server that stalls under load gets the same ticks as an idle one.

Each case is compared on its own. KNOWN lists the cases Horizon still gets wrong and why; one that matches
again is reported, and should leave the list.
"""
from contextlib import contextmanager
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import time

try:
    from . import fast_bins, lab, test_rust_parity as base
    from .paired_captures import Captures, capture_all, stop_server
    from .test_dedicated_server_parity import Server, free_port, game_time, wait_ticks
    from .test_locator_bar_parity import ClientOutput, generate_world, ops_json
except ImportError:
    import fast_bins
    import lab
    import test_rust_parity as base
    from paired_captures import Captures, capture_all, stop_server
    from test_dedicated_server_parity import Server, free_port, game_time, wait_ticks
    from test_locator_bar_parity import ClientOutput, generate_world, ops_json

NAME = 'server-knockback-parity'
PLAYERS = ('Alice', 'Bob')
PROPERTIES = {
    'server-ip': '127.0.0.1',
    'online-mode': 'false',
    'white-list': 'false',
    'level-seed': '12345',
    'level-type': 'minecraft\\:flat',
    'generate-structures': 'false',
    'gamemode': 'survival',
    'difficulty': 'normal',
    'view-distance': '4',
    'simulation-distance': '4',
    'spawn-protection': '0',
    'max-players': '5',
    'pause-when-empty-seconds': '-1',
}
# Cases Horizon still gets wrong, and why.
KNOWN = {
}

A = (0.5, -60.0, 0.5)  # Alice, facing east (yaw -90)
V = (2.5, -60.0, 0.5)  # the mob or Bob, two blocks east
SWORD = 'minecraft:wooden_sword'
KNOCKBACK_SWORD = 'minecraft:wooden_sword[enchantments={"minecraft:knockback":2}]'


def stand(name, at, yaw, ticks=3):
    """Client ticks on the ground at `at` (one position a tick, as vanilla's client sends)."""
    return [f'pos {name} {at[0]} {at[1]} {at[2]} {yaw} 0 1'] * ticks


def falling(height):
    """Alice off the ground and going down, so that her next hit is critical (or a mace smash)."""
    return [f'pos Alice {A[0]} {A[1] + h} {A[2]} -90 0 0' for h in (height, height - 0.3)]


def mob_case(kind, weapon=SWORD, sprint=False, crit=False, air=False):
    mob = f'@e[type=minecraft:{kind},limit=1]'
    summon = [f'cmd Alice summon minecraft:{kind} {V[0]} {V[1] + (1.5 if air else 0)} {V[2]} {{Rotation:[0f,0f]}}',
              f'cmd Alice effect give {mob} minecraft:slowness 100000 127 true']
    lines = ['cmd Alice kill @e[type=!player]', 'cmd Alice gamemode creative', 'cmd Bob gamemode creative',
             f'cmd Alice item replace entity @s weapon.mainhand with {weapon}', 'cmd Alice tp Bob 2.5 -60 12.5',
             *stand('Alice', A, -90), 'ticks 24']
    # In the air: frozen before its first tick, so it has not landed.
    lines += ['cmd Alice tick freeze', 'frozen', *summon] if air else [*summon, 'ticks 30', 'cmd Alice tick freeze', 'frozen']
    lines += [f'cmd Alice data get entity {mob} Pos']
    if sprint:
        lines.append('sprint Alice on')
    if crit:
        lines += falling(0.8)
    lines += [f'hit {kind}', f'cmd Alice data get entity {mob} Motion']
    # Speed up the round trips only after the hit has landed. The world is frozen
    # for the entire trace, and the next live tick runs at the normal rate.
    lines.append('cmd Alice tick rate 100')
    for _ in range(20):
        lines += ['tickstep', f'cmd Alice data get entity {mob} Pos', f'cmd Alice data get entity {mob} Motion']
    lines += ['cmd Alice tick rate 20', 'cmd Alice tick unfreeze', 'cmd Alice kill @e[type=!player]']
    if sprint:
        lines.append('sprint Alice off')
    lines += [*stand('Alice', A, -90), 'cmd Alice gamemode survival', 'cmd Bob gamemode survival',
              f'cmd Alice tp Bob {V[0]} {V[1]} {V[2]} 90 0']
    return lines


# A shield that blocks half of a melee hit: its own push (blockedByItem) comes before the hit's (hurtServer).
SHIELD = 'minecraft:shield'
HALF_SHIELD = ('minecraft:shield[blocks_attacks={block_delay_seconds:0.25,'
               'damage_reductions:[{base:0,factor:0.5}]}]')


def pvp_case(weapon=SWORD, sprint=False, crit=False, shield=False, armour=False, twice=False, mace=False,
             cooldown=False, shield_item=SHIELD):
    lines = [f'cmd Alice item replace entity @s weapon.mainhand with {weapon}', 'cmd Bob clear @s',
             'cmd Bob effect give @s minecraft:resistance 1000 4 true',
             'cmd Bob effect give @s minecraft:instant_health 1 5 true', *stand('Alice', A, -90), *stand('Bob', V, 90)]
    if armour:
        lines += [f'cmd Bob item replace entity @s armor.{slot} with minecraft:netherite_{piece}'
                  for slot, piece in (('head', 'helmet'), ('chest', 'chestplate'), ('legs', 'leggings'),
                                      ('feet', 'boots'))]
    if shield:
        # A shield blocks from five ticks after it is raised. Two ticks first: a stack swapped in the tick of an earlier
        # shield's use still counts as being used, and the server drops the `use`.
        lines += [f'cmd Bob item replace entity @s weapon.mainhand with {shield_item}', 'ticks 2', 'use Bob']
    lines += ['ticks 30', *stand('Bob', V, 90, ticks=1)]
    if sprint:
        lines.append('sprint Alice on')
    if crit:
        lines += falling(0.8)
    if mace:
        lines += falling(3.0) + falling(1.5)
    if cooldown:
        # A swing at the air first: the hit is weak, and the stronger one four ticks later lands inside Bob's hurt
        # cooldown (LivingEntity.hurtServer: it hurts by the difference, with no knockback and no motion packet).
        lines += ['ticks 4', 'punch Alice', 'attack Alice Bob']
    # The gap between those two hits is an upper bound on the server's ticks, so a stalled server (which gets
    # fewer in a wall's 0.2 s) still lands the second inside the cooldown; the rest is to have the server's ticks.
    lines += ['sleep 0.2' if cooldown else 'ticks 4', 'attack Alice Bob', 'ticks 6']
    if twice:
        lines += [*stand('Bob', V, 90, ticks=20), 'ticks 30', 'attack Alice Bob', 'ticks 6']
    if sprint:
        lines.append('sprint Alice off')
    lines += stand('Alice', A, -90)
    if shield or armour:
        lines.append('cmd Bob clear @s')
    return lines


def pvp_takeoff_case():
    """Use the first joined guest as the victim so her move is handled before Bob's attack."""
    return ['cmd Alice difficulty peaceful', 'cmd Alice clear @s',
            'cmd Alice effect give @s minecraft:resistance 1000 4 true',
            f'cmd Bob item replace entity @s weapon.mainhand with {SWORD}',
            f'cmd Alice tp Alice {V[0]} {V[1]} {V[2]} 90 0',
            f'cmd Alice tp Bob {A[0]} {A[1]} {A[2]} -90 0',
            *stand('Alice', V, 90), *stand('Bob', A, -90), 'ticks 30', 'takeoff-hit']


def mob_hits_case(kind):
    """A mob's own attack on Bob, twice: his motion packet. Alice is in creative, so the mob goes for Bob; each mob
    is killed once its hit has come (`await`), and Bob stands back where he was before the next. (A mob with no
    attack_knockback of its own: one with some, like a ravager, adds it along its own yaw, which its AI turns.)"""
    mob = f'@e[type=minecraft:{kind},limit=1]'
    hit = ['mark Bob', f'cmd Alice summon minecraft:{kind} {V[0] + 1} {V[1]} {V[2]} {{Rotation:[90f,0f]}}',
           f'cmd Alice effect give {mob} minecraft:slowness 100000 127 true', 'await Bob', f'cmd Alice kill {mob}']
    return ['cmd Bob clear @s', 'cmd Bob effect give @s minecraft:resistance 1000 4 true', 'cmd Alice gamemode creative',
            *stand('Bob', V, 90), *hit, 'ticks 40', *stand('Bob', V, 90), *hit, 'ticks 20',
            'cmd Alice kill @e[type=!player]', 'cmd Alice gamemode survival']


def projectile_case(kind, start, motion, shield=False):
    """A projectile summoned at `start` from Bob's feet, flying at `motion`: his motion packet, if it pushes him. With
    `shield` he holds one up, facing west or south (see `zombie_half_shield_case`)."""
    at = ' '.join(str(V[i] + start[i]) for i in range(3))
    fly = ','.join(f'{v}d' for v in motion)
    raise_shield = ['cmd Bob item replace entity @s weapon.mainhand with minecraft:shield', 'ticks 2', 'use Bob',
                    'ticks 30', *stand('Bob', V, 90, ticks=1)] if shield else []
    return ['cmd Bob clear @s', 'cmd Bob effect give @s minecraft:resistance 1000 4 true',
            'cmd Alice gamemode creative', *stand('Bob', V, 90), *raise_shield,
            f'cmd Alice summon minecraft:{kind} {at} {{Motion:[{fly}]}}', 'ticks 20', *stand('Bob', V, 90),
            'cmd Bob clear @s', 'cmd Alice kill @e[type=!player]', 'cmd Alice gamemode survival']


def zombie_half_shield_case():
    """A zombie in front of Bob, who holds a raised half-blocking shield, hits him once.

    The zombie stands south-west of Bob, 45 degrees from his view whether it is the west of his position packets
    (yaw 90) or the south the `use` packet turns him to (`handleUseItem`'s absSnapRotationTo(0, 0)): which of the two
    counts at the tick of the hit is down to timing, and one block east (behind him, or at exactly 90 degrees) made the
    shield block in some runs of vanilla and not in others (#8164)."""
    mob = '@e[type=minecraft:zombie,limit=1]'
    return ['cmd Bob clear @s', 'cmd Alice gamemode creative', *stand('Bob', V, 90),
            f'cmd Bob item replace entity @s weapon.mainhand with {HALF_SHIELD}', 'ticks 2', 'use Bob', 'ticks 30',
            *stand('Bob', V, 90, ticks=1), 'mark Bob',
            f'cmd Alice summon minecraft:zombie {V[0] - 1} {V[1]} {V[2] + 1} {{Rotation:[-135f,0f]}}',
            f'cmd Alice effect give {mob} minecraft:slowness 100000 127 true', 'await Bob', f'cmd Alice kill {mob}',
            'ticks 20', *stand('Bob', V, 90), 'cmd Bob clear @s', 'cmd Alice kill @e[type=!player]',
            'cmd Alice gamemode survival']


def blast_case(blast, row, bystander=None):
    """A blast two blocks east of Bob in creative, which hurts him not: an end crystal he hits himself, or primed TNT
    about to go off. The push his client is sent (the explosion packet's playerKnockback, ServerExplosion.hitPlayers)
    and his motion packet. Each case has a floor of its own (`row` blocks south), as a blast digs a crater.

    With `bystander`, Alice stands in survival nine blocks north of the crystal Bob hits: she is hurt (`/data get
    entity @s Health`, her regeneration off so that no tick adds to it) by a blast she did not set off. `bare`, she is
    pushed too: her motion packet carries the push as the blast left it, before her next travel. `armoured`, she wears
    Blast Protection IV netherite, whose explosion knockback resistance cancels the push."""
    at, z = (V[0], V[1], V[2] + row), V[2] + row
    summon = {'crystal': f'cmd Alice summon minecraft:end_crystal {at[0] + 2} {at[1]} {z} {{ShowBottom:0b}}',
              'tnt': f'cmd Alice summon minecraft:tnt {at[0] + 2} {at[1]} {z} {{fuse:20s}}'}[blast]
    lines = ['cmd Alice kill @e[type=!player]', 'cmd Bob gamemode creative',
             f'cmd Alice tp Bob {at[0]} {at[1]} {at[2]} -90 0', *stand('Bob', at, -90)]
    watcher = (at[0] + 2, at[1], z - 9)
    if bystander:
        lines += ['cmd Alice gamerule natural_health_regeneration false',
                  f'cmd Alice tp Alice {watcher[0]} {watcher[1]} {watcher[2]} 0 0', *stand('Alice', watcher, 0)]
    if bystander == 'armoured':
        lines += [f'cmd Alice item replace entity @s armor.{slot} with minecraft:netherite_{piece}'
                  '[enchantments={"minecraft:blast_protection":4}]'
                  for slot, piece in (('head', 'helmet'), ('chest', 'chestplate'), ('legs', 'leggings'),
                                      ('feet', 'boots'))]
    lines += ['ticks 20', summon, 'ticks 5']
    lines += ['attack Bob end_crystal', 'ticks 10'] if blast == 'crystal' else ['ticks 30']
    if bystander:
        lines += ['cmd Alice data get entity @s Health', 'cmd Alice effect give @s minecraft:instant_health 1 5 true',
                  'cmd Alice gamerule natural_health_regeneration true',
                  *[f'cmd Alice item replace entity @s armor.{slot} with minecraft:air'
                    for slot in ('head', 'chest', 'legs', 'feet')],
                  f'cmd Alice tp Alice {A[0]} {A[1]} {A[2]} -90 0', *stand('Alice', A, -90)]
    return lines + [*stand('Bob', at, -90), 'cmd Bob gamemode survival', 'cmd Alice kill @e[type=!player]',
                    f'cmd Alice tp Bob {V[0]} {V[1]} {V[2]} 90 0', *stand('Bob', V, 90)]


HORSE = ',NoAI:1b,Tame:1b,equipment:{saddle:{id:"minecraft:saddle"}}'


def driven_case(vehicle, nbt, row, blast='tnt'):
    """TNT about to go off two blocks east of a vehicle Bob drives, in creative, or a wind charge bursting on the floor
    a block and a half east: every push his client is sent.
    Invulnerable, as the blast would break a boat this near; the horse has no AI, so it stands still until he rides it."""
    at, z = (V[0], V[1], V[2] + row), V[2] + row
    ridden = f'@e[type=minecraft:{vehicle},limit=1]'
    summon = {'tnt': f'minecraft:tnt {at[0] + 2} {at[1]} {z} {{fuse:20s}}',
              'wind': f'minecraft:wind_charge {at[0] + 1.5} {at[1] + 0.5} {z} {{Motion:[0.0d,-1.0d,0.0d]}}'}[blast]
    return ['cmd Alice kill @e[type=!player]', 'cmd Bob gamemode creative',
            f'cmd Alice tp Bob {at[0]} {at[1]} {at[2]} -90 0', *stand('Bob', at, -90), 'ticks 20',
            f'cmd Alice summon minecraft:{vehicle} {at[0]} {at[1]} {z} {{Invulnerable:1b{nbt}}}', 'ticks 5',
            f'cmd Bob ride @s mount {ridden}', 'ticks 10',
            f'cmd Alice summon {summon}', 'ticks 30',
            'cmd Bob ride @s dismount', 'cmd Bob gamemode survival', 'cmd Alice kill @e[type=!player]',
            f'cmd Alice tp Bob {V[0]} {V[1]} {V[2]} 90 0', *stand('Bob', V, 90)]


CASES = {
    'cow-plain': mob_case('cow'),
    'cow-sprint': mob_case('cow', sprint=True),
    'cow-knockback-2': mob_case('cow', weapon=KNOCKBACK_SWORD),
    'cow-crit': mob_case('cow', crit=True),
    'cow-air': mob_case('cow', air=True),
    'zombie-plain': mob_case('zombie'),
    'zombie-sprint': mob_case('zombie', sprint=True),
    'zombie-knockback-2': mob_case('zombie', weapon=KNOCKBACK_SWORD),
    'zombie-crit': mob_case('zombie', crit=True),
    'zombie-air': mob_case('zombie', air=True),
    'pvp-plain': pvp_case(),
    'pvp-sprint': pvp_case(sprint=True),
    'pvp-knockback-2': pvp_case(weapon=KNOCKBACK_SWORD),
    'pvp-crit': pvp_case(crit=True),
    'pvp-shield': pvp_case(shield=True),
    'pvp-shield-partial': pvp_case(shield=True, shield_item=HALF_SHIELD),
    'zombie-shield-partial': zombie_half_shield_case(),
    'pvp-netherite': pvp_case(armour=True),
    'pvp-twice': pvp_case(twice=True),
    'pvp-sprint-twice': pvp_case(sprint=True, twice=True),
    'pvp-mace': pvp_case(weapon='minecraft:mace', mace=True),
    'pvp-cooldown': pvp_case(cooldown=True),
    'zombie-hits-bob': mob_hits_case('zombie'),
    'snowball-hits-bob': projectile_case('snowball', (3, 1, 0), (-1.0, 0.0, 0.0)),
    'egg-hits-bob': projectile_case('egg', (3, 1, 0), (-1.0, 0.0, 0.0)),
    'arrow-off-centre': projectile_case('arrow', (3, 1, 0.25), (-1.5, 0.0, 0.0)),
    'arrow-past-shield': projectile_case('arrow', (-0.5, 1, -1.5), (0.7, 0.0, 1.3), shield=True),
    'crystal-creative': blast_case('crystal', 16),
    'crystal-bystander': blast_case('crystal', 48, bystander='armoured'),
    'crystal-bystander-bare': blast_case('crystal', 64, bystander='bare'),
    'tnt-creative': blast_case('tnt', 32),
    'tnt-drives-boat': driven_case('oak_boat', '', 80),
    'tnt-drives-horse': driven_case('horse', HORSE, 96),
    'wind-drives-boat': driven_case('oak_boat', '', 112, blast='wind'),
    'wind-drives-horse': driven_case('horse', HORSE, 128, blast='wind'),
    'pvp-takeoff': pvp_takeoff_case(),
}
SETUP = ['cmd Alice gamerule spawn_mobs false', 'cmd Alice gamerule spawn_monsters false',
         'cmd Alice kill @e[type=!player]', 'cmd Alice gamerule advance_time false', 'cmd Alice time set midnight',
         f'cmd Alice tp Alice {A[0]} {A[1]} {A[2]} -90 0', f'cmd Alice tp Bob {V[0]} {V[1]} {V[2]} 90 0', 'ticks 40']


def age_of(text):
    """The number in a `/data get ... Age` reply (`60`, `4500s`)."""
    digits = ''.join(c for c in text.split(':')[-1] if c.isdigit())
    return int(digits) if digits else 0


def server_data(server, selector, path, timeout=120):
    """An entity's data, asked from the console (its reply stays in the server's log, out of the clients')."""
    deadline = time.time() + timeout
    start = len(server.lines)
    server.console(f'data get entity {selector} {path}')
    while time.time() < deadline:
        for line in server.lines[start:]:
            if 'has the following entity data' in line:
                return line.split('data: ', 1)[-1]
        if server.eof:
            raise AssertionError(f'{server.log_path}: server output ended while waiting for entity data')
        time.sleep(0.02)
    raise AssertionError(f'{server.log_path.name}: no entity data in {timeout} s')


TICK_STATUS = re.compile(r'The game is (frozen|running)')
# Seconds a client may take to acknowledge a `sync`: KnockbackClient gives up on a server reply after 30 s and
# acknowledges anyway, so a client that is silent for longer has stopped.
SYNC_TIMEOUT = 60


def left(deadline, what):
    """The seconds left before `deadline`, or the failure `what` once there are none."""
    remaining = deadline - time.time()
    if remaining <= 0:
        raise AssertionError(what)
    return remaining


def wait_step(server, before, deadline):
    """The step command replies before the tick. Each clock query waits for a new console reply."""
    failure = f'{server.log_path.name}: tick step stalled at {before}'
    while True:
        now = game_time(server, left(deadline, failure))
        if now == before + 1:
            return now
        if now != before:
            raise AssertionError(f'{server.log_path.name}: tick step advanced from {before} to {now}')


def frozen(server, timeout=60):
    """Waits until the server reports ticking frozen (`/tick query`) and its game clock stands still across four
    ticks' time, and returns that clock. Two equal clock reads alone can fall inside one live tick."""
    deadline = time.time() + timeout
    failure = f'{server.log_path.name}: ticking was not reported frozen with a still clock in {timeout} s'
    while True:
        start = len(server.lines)
        server.console('tick query')
        status = None
        while status is None:
            status = next((m.group(1) for line in server.lines[start:] if (m := TICK_STATUS.search(line))), None)
            if status is None:
                if server.eof:
                    raise AssertionError(f'{server.log_path}: server output ended while waiting for tick status')
                left(deadline, failure)
                time.sleep(0.02)
        if status == 'frozen':
            clock = game_time(server, left(deadline, failure))
            time.sleep(0.2)
            if game_time(server, left(deadline, failure)) == clock:
                return clock
        left(deadline, failure)
        time.sleep(0.05)


def server_dir(directory, world):
    if directory.exists():
        shutil.rmtree(directory)
    directory.mkdir(parents=True)
    port = free_port()
    props = dict(PROPERTIES, **{'server-port': str(port)})
    (directory / 'server.properties').write_text(''.join(f'{k}={v}\n' for k, v in props.items()),
                                                 encoding='iso-8859-1')
    (directory / 'eula.txt').write_text('eula=true\n')
    (directory / 'ops.json').write_text(ops_json())
    shutil.copytree(world, directory / 'world')
    (directory / 'world' / 'session.lock').unlink(missing_ok=True)
    return port


def run_pair(run, vanilla, horizon, client, build, world):
    """Only overlap the two independent world copies. The script on each stays sequential."""
    def capture(side, captures):
        label, command = side
        return run(label, command, client, build, world, captures)

    return capture_all([('vanilla', vanilla), ('horizon', horizon)], capture)


class ScriptOutput(ClientOutput):
    """An interrupted sync may already have consumed the queue's only EOF marker."""
    eof = False

    def _next(self, deadline, what):
        if self.eof:
            return None
        line = super()._next(deadline, what)
        self.eof = line is None
        return line


@contextmanager
def script_client(label, command, port, out, captures, timeout):
    """One KnockbackClient handles all players on this side. Watch it even during console waits."""
    directory = out.parent / label / 'client'
    directory.mkdir()
    with (out.parent / f'{label}-client.log').open('w') as log:
        client = subprocess.Popen([*map(str, command), '127.0.0.1', str(port), str(out)], cwd=directory,
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                  text=True, encoding='utf-8', errors='replace')
        output = None
        try:
            captures.track(client, f'{label} client', log.name)
            output = ScriptOutput(client, log, f'{label} (see {log.name})')
            yield client, output
            if (status := client.poll()) is not None:
                raise AssertionError(f'{label} client exited {status} before end (see {log.name})')
            captures.client(client, label, log.name, allow_success=True)
            client.stdin.write('end\n')
            client.stdin.flush()
            client.stdin.close()
            output.drain(timeout)
            if status := client.wait(timeout=10):
                raise AssertionError(f'{label} client exited {status} (see {log.name})')
        finally:
            failure = sys.exception()
            captures.expect_exit(client)
            try:
                if client.poll() is None:
                    client.kill()
                client.wait()
                if output is not None:
                    output.drain(2)
                client.stdout.close()
                client.stdin.close()
            except Exception as error:
                if failure is None:
                    raise
                failure.add_note(f'Client cleanup (see {log.name}): {error}')


def run_side(label, server_command, client_command, build, world, captures=None):
    # The bed explosion and item use harnesses still call one side directly.
    if captures is None:
        captures = Captures()
    directory = build / label
    port = server_dir(directory, world)
    out = build / f'{label}.txt'
    out.unlink(missing_ok=True)
    server = Server(server_command, directory, label)
    try:
        captures.track(server.process, f'{label} server', server.log_path)
        server.wait_for(r'Done \(')
        with script_client(label, client_command, port, out, captures, 60) as (client, output):
            def sync():
                """Every script line sent so far has run, and each client holds what its server sent before."""
                for name in PLAYERS:
                    client.stdin.write(f'sync {name}\n')
                client.stdin.flush()
                for name in PLAYERS:
                    output.expect(f'synced {name}', SYNC_TIMEOUT)

            def send(line):
                """A script line for the client, or one of ours: the waits are on the server's game clock, not the
                wall's, so a server that stalls under load still gets the ticks each case needs."""
                word = line.split()[0]
                if word == 'sleep':
                    time.sleep(float(line.split()[1]))
                elif word == 'ticks':
                    sync()
                    wait_ticks(server, int(line.split()[1]))
                    sync()
                elif word == 'frozen':
                    sync()
                    frozen(server)
                elif word == 'hit':
                    # Alice hits the mob. A frozen server still ticks its players, and the hit lands in Alice's
                    # next tick, not when the packet arrives: the mob's motion says when it has.
                    sync()
                    mob = f'@e[type=minecraft:{line.split()[1]},limit=1]'
                    before = server_data(server, mob, 'Motion')
                    client.stdin.write(f'attack Alice {line.split()[1]}\n')
                    client.stdin.flush()
                    while server_data(server, mob, 'Motion') == before:
                        time.sleep(0.05)
                    sync()
                elif word == 'blast':
                    # `blast X Y Z SELECTOR`: Alice right-clicks the block's top, and the wait ends once the blast
                    # has moved the selected entity. Like a hit, a frozen server may apply the click in Alice's
                    # next tick, not when the packet arrives.
                    sync()
                    x, y, z, selector = line.split()[1:5]
                    deadline = time.time() + 30
                    failure = f'{server.log_path.name}: the click on {x} {y} {z} did not move {selector} in 30 s'
                    try:
                        before = server_data(server, selector, 'Motion', timeout=left(deadline, failure))
                        client.stdin.write(f'useblock Alice {x} {y} {z}\n')
                        client.stdin.flush()
                        while True:
                            motion = server_data(server, selector, 'Motion', timeout=left(deadline, failure))
                            left(deadline, failure)  # a reply after the deadline is no success
                            if motion != before:
                                break
                            time.sleep(0.05)
                    except AssertionError as error:
                        raise AssertionError(f'{failure} ({error})') from None
                    sync()
                elif word == 'waitage':
                    # Hold until an entity's `Age` has reached N. A value that
                    # decays with the entity's own ticks (a blast's push on an
                    # item) then belongs to a known age on both servers, whose
                    # game clocks need not advance together between commands.
                    # The console's own round trip can be two ticks, so the wait
                    # is `>=` and the age is carried beside the value it pins.
                    sync()
                    selector, age = line.split()[1], int(line.split()[2])
                    deadline = time.time() + 120
                    while age_of(server_data(server, selector, 'Age')) < age:
                        if time.time() > deadline:
                            raise AssertionError(f'{server.log_path.name}: {selector} never reached Age {age}')
                        time.sleep(0.05)
                    sync()
                elif word == 'tickstep':
                    # `/tick step 1` answers at once and the tick runs after: the clock says when it has.
                    sync()
                    before = game_time(server)
                    client.stdin.write('cmd Alice tick step 1\n')
                    client.stdin.flush()
                    wait_step(server, before, time.time() + 60)
                    sync()
                elif word == 'takeoff-hit':
                    sync()
                    server.console('tick rate 2')
                    sync()
                    wait_ticks(server, 1)
                    game_time(server)
                    client.stdin.write(f'mark Alice\npos Alice {V[0]} {V[1] + 0.42} {V[2]} 90 0 0\n')
                    client.stdin.flush()
                    # Leave the position packet a head start on its own connection, inside the longer tick.
                    time.sleep(0.035)
                    client.stdin.write('attack Bob Alice\nawait Alice\n')
                    client.stdin.flush()
                    sync()
                    server.console('tick rate 20')
                    sync()
                else:
                    client.stdin.write(line + '\n')
                    client.stdin.flush()

            for name in PLAYERS:
                send(f'join {name}')
                server.wait_for(rf'{name} joined the game', timeout=120)
                wait_ticks(server, 40)
            for line in SETUP:
                send(line)
            for case, lines in CASES.items():
                send(f'step {case}')
                for line in lines:
                    send(line)
                send('ticks 10')
    finally:
        stop_server(server, captures)
    if not out.exists():
        raise AssertionError(f'{label}: the client wrote no transcript (see {build}/{label}-client.log)')
    return out.read_text(encoding='utf-8').splitlines()


DATA = re.compile(r'^chat \S+ has the following entity data: \[(.*)\]$')
HEALTH = re.compile(r'^chat \S+ has the following entity data: (-?[0-9.]+)f$')


def compared(lines):
    """Per case, what is compared: the mob's Pos and Motion (to 1e-9), Alice's health when a case reads it, and each
    player's motion packets, the impulse an explosion adds for them and their sprint flag."""
    cases = {}
    for line in lines:
        who, step, text = line.split(' ', 2)
        step = step.removeprefix('step=')
        if step not in CASES:
            continue
        kept = cases.setdefault(step, [])
        data = DATA.match(text)
        if who == 'Alice' and data:
            kept.append('data ' + ' '.join(f'{float(v.rstrip("d")):.9f}' for v in data.group(1).split(', ')))
        elif who == 'Alice' and (health := HEALTH.match(text)):
            kept.append('health ' + health.group(1))
        elif text.startswith(('motion self', 'sprinting', 'explode push')):
            kept.append(f'{who} {text}')
        elif text.startswith('error') or text.startswith('disconnected'):
            kept.append(f'{who} {text}')
    return cases


def main():
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / NAME
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    oracle = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/KnockbackClient.java'
    classes = build / 'classes'
    shutil.rmtree(classes, ignore_errors=True)
    classes.mkdir()
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none', '-nowarn', '-sourcepath',
                    lab.ROOT / 'mods/horizon/src/test/java', '-cp', dependencies, '-d', classes, oracle],
                   cwd=lab.ROOT, check=True, capture_output=True)
    subprocess.run(fast_bins.command('horizon-client'), cwd=lab.ROOT,
                   check=True, capture_output=True)
    import json
    metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1'],
                                                  cwd=lab.ROOT, text=True))
    binary = Path(metadata['target_directory']) / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    vanilla_server = ['java', '-Xmx2g', '-Duser.timezone=UTC', '-cp', dependencies, 'net.minecraft.server.Main', 'nogui']
    horizon_server = [binary, '--resources', lab.RESOURCES, '--dedicated', '--nogui']
    client = ['java', '-Xmx1g', '-cp', str(classes) + os.pathsep + dependencies, 'dev.horizonlab.parity.KnockbackClient']

    world = generate_world(vanilla_server, build, share=True)
    native, rust = run_pair(run_side, vanilla_server, horizon_server, client, build, world)
    vanilla = compared(native)
    takeoff = [line for line in vanilla.get('pvp-takeoff', []) if line.startswith('Alice motion self ')]
    if len(takeoff) != 1 or not 0.4 < float(takeoff[0].split()[4]) < 0.43:
        raise AssertionError(f'pvp-takeoff: vanilla did not hit after the jump and before travel: {takeoff}')
    pushed = [line for line in vanilla.get('crystal-bystander-bare', []) if line.startswith('Alice motion self ')]
    if not any(max(abs(float(line.split()[axis])) for axis in (3, 5)) > 0.1 for line in pushed):
        raise AssertionError(f'crystal-bystander-bare: the blast did not push Alice sideways in vanilla: {pushed}')
    for case, vehicle in ((f'{blast}-drives-{name}', vehicle) for blast in ('tnt', 'wind')
                          for name, vehicle in (('boat', 'oak_boat'), ('horse', 'horse'))):
        if not any(line.startswith(f'Bob explode push {vehicle} ') for line in vanilla.get(case, [])):
            raise AssertionError(f'{case}: vanilla did not send Bob the push: {vanilla.get(case)}')
    horizon = compared(rust)
    differ, fixed = [], []
    for case in CASES:
        want, got = vanilla.get(case, []), horizon.get(case, [])
        if case not in vanilla or any(' error ' in f' {l} ' or 'disconnected' in l for l in want):
            raise AssertionError(f'{case}: vanilla recorded nothing or failed: {want}')
        if want == got:
            if case in KNOWN:
                fixed.append(case)
            continue
        if case in KNOWN:
            continue
        import difflib
        differ.append(f'{case}:\n' + '\n'.join(difflib.unified_diff(want, got, 'vanilla', 'horizon', n=1, lineterm='')))
    if fixed:
        print('matching vanilla now, take them out of KNOWN: ' + ', '.join(fixed))
    if differ:
        raise AssertionError(f'{len(differ)} cases differ (see {build}/vanilla.txt and horizon.txt):\n'
                             + '\n'.join(differ)[:8000])
    lab.write_json(report, dict(
        schema=1, minecraft=lock['minecraft']['version'], platform=platform.platform(),
        java=subprocess.check_output(['java', '--version'], text=True).splitlines()[0],
        cases=len(CASES), known=sorted(KNOWN), output_sha256=lab.digest(build / 'horizon.txt', 'sha256'),
        scope='Knockback on a dedicated server, as two vanilla-codec players get it: a player hitting a cow and '
              'a zombie (plain, sprinting, Knockback II, critical, in the air; the mob\'s motion and path over 20 '
              'ticks), a player hitting a player (the same, a raised shield, netherite, two hits, a mace smash; '
              'the victim\'s motion packet and the attacker\'s sprint), a zombie hurting a player and a snowball, an egg and '
              'arrows flying into one.'))
    print(f'server knockback: {len(CASES) - len(KNOWN)} of {len(CASES)} cases identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
