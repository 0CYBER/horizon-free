#!/usr/bin/env python3
"""Spectator transitions through real vanilla and Horizon servers.

Vanilla `ServerPlayer.setGameMode` (26.3, ServerPlayer.java:1907-1927): an
actual change *to* spectator calls `removeEntitiesOnShoulder` (the parrot
respawns unless it sat on the shoulder for under 20 ticks), and leaving
spectator calls `EnchantmentHelper.runLocationChangedEffects` at once.
Three outcomes are pinned end to end, each from a settled state in which
no move, landing or equipment change can run the effects instead:

- Frost Walker: boots worn, disk thawed, player standing still in the
  same cell on the ground; spectator -> survival freezes nothing,
  because a flying spectator is not on the ground at the exit run
  inside `setGameMode` and Frost Walker's requirements say so. The
  grounded-at-exit positive case (disk freezes at once) needs
  on-ground state this client cannot report in spectator; the daily
  Rust tests pin it on the local player by setting that state
  directly, and the exit run itself is the single vanilla call above.
- Soul Speed: modifier on over soul sand, off with the boots off
  and still off in spectator over soul sand; leaving spectator
  turns it back on in the same cell.
- Shoulder parrot: a tame parrot that has sat on Alice's shoulder past
  the 20-tick wait is back in the world after switching to spectator.

The under-20-ticks shoulder branch is not reachable deterministically
with this harness's per-step waits (each step is 30 ticks, so the sat
age at the switch always passes 20); the daily Rust tests pin it by
directly setting game time. Entering spectator also stops
location-based effects in vanilla (`stopLocationBasedEffects`); the
Soul Speed scenario reaches its off state by taking the boots off
in survival, which both servers agree on, so the entry stop itself
is not pinned here.
"""
import json
import struct

try:
    from . import test_locator_bar_parity as net
except ImportError:
    import test_locator_bar_parity as net

THAW = 'fill -5 80 -5 7 80 5 minecraft:water replace minecraft:frosted_ice strict'
PARROT_BOX = '@e[type=minecraft:parrot,x=30,y=78,z=-12,dx=30,dy=17,dz=24]'


def cmd(command):
    return 'cmd Alice ' + command


def boots(level, enchantment):
    return f'minecraft:leather_boots[minecraft:enchantments={{"minecraft:{enchantment}":{level}}}]'


def owner_ints():
    uuid = net.lab.offline_uuid('Alice')
    return ','.join(str(v) for v in struct.unpack('>iiii', uuid.bytes))


SCRIPT = [('setup', ['chat on', cmd('gamerule spawn_mobs false'),
                     cmd('gamerule random_tick_speed 0'),
                     cmd('fill -6 79 -6 8 79 6 minecraft:stone'),
                     cmd('fill -6 81 -6 8 87 6 minecraft:air'),
                     cmd('fill -5 80 -5 7 80 5 minecraft:water'),
                     cmd('setblock 0 80 0 minecraft:stone'),
                     cmd('tp @s 0.5 82 0.5')])]
EXPECTED = []


def thaw_check(name, count):
    SCRIPT.append((name, [cmd(THAW)]))
    EXPECTED.append(f'{name} ice {count}')


def execute_check(name, condition, result):
    SCRIPT.append((name, [cmd(f'execute {condition}')]))
    EXPECTED.append(f'{name} {result}')


def soul_check(name, result):
    # The modifier's runtime id is not the data file's id string, so
    # read the attribute value instead: base 0.1, Soul Speed I +0.0405.
    SCRIPT.append((name, [cmd('attribute @s minecraft:movement_speed get')]))
    EXPECTED.append(f'{name} {result}')


def step(name, *actions):
    SCRIPT.append((name, list(actions)))


# Frost Walker: landing freezes the disk and standing still does not
# rerun it. The spectator exit runs the location effects at once too,
# but airborne at that instant the on-ground requirement still
# freezes nothing: the forced exit run must not bypass the
# requirements. (Grounded at the exit instant is the daily Rust
# tests' local-player case; a dedicated-server spectator's ground
# state is client-reported and differs between the servers.)
step('frost-equip', cmd(f'item replace entity @s armor.feet with {boots(2, "frost_walker")}'))
# Land on the pillar: a block change runs the location effects in
# both servers (the equip run over the air layer froze nothing).
step('frost-arrive', 'fallmove Alice 0.5 81 0.5 true')
thaw_check('frost-equip-check', 44)
thaw_check('frost-idle-check', 0)
step('frost-spectator', cmd('gamemode spectator'))
step('frost-rise', 'fallmove Alice 1.5 85 0.5 false')
step('frost-survival', cmd('gamemode survival'))
thaw_check('frost-exit-check', 0)

# Soul Speed: on over soul sand, off with the boots off, and on
# again only at a spectator exit in that same cell. The creative
# exit in between takes the boots-change trigger off the final
# exit, leaving the spectator-exit run as the only reason the
# modifier comes back.
step('soul-setup', cmd('fill 18 79 -4 30 79 4 minecraft:soul_sand'),
     cmd('fill 18 80 -4 30 85 4 minecraft:air'), cmd('tp @s 20.5 80 0.5'))
step('soul-equip', cmd(f'item replace entity @s armor.feet with {boots(1, "soul_speed")}'))
soul_check('soul-equip-check', 'on')
step('soul-unequip', cmd('item replace entity @s armor.feet with air'))
soul_check('soul-off-check', 'off')
step('soul-spectator', cmd('gamemode spectator'))
step('soul-reequip', cmd(f'item replace entity @s armor.feet with {boots(1, "soul_speed")}'))
step('soul-creative', cmd('gamemode creative'))
step('soul-spectator-2', cmd('gamemode spectator'))
step('soul-survival', cmd('gamemode survival'))
soul_check('soul-exit-check', 'on')

# Shoulder parrot: lands on Alice, is gone from the world, and past the
# 20-tick wait a switch to spectator puts it back.
step('shoulder-setup', cmd('fill 38 79 -4 50 79 4 minecraft:stone'),
     cmd('fill 38 80 -4 50 85 4 minecraft:air'), cmd('tp @s 40.5 80 0.5'),
     cmd('kill @e[type=minecraft:parrot]'))
step('shoulder-summon',
     cmd(f'summon minecraft:parrot 40.5 81 0.5 {{Tame:1b,Owner:[I;{owner_ints()}],Sitting:0b}}'))
# `ShoulderRidingEntity.canSitOnShoulder` needs 100 ticks of ride
# cooldown behind the parrot before it may land at all. Alice steps
# back and forth meanwhile, so the following parrot crosses her
# bounds on its way after her (vanilla's goal flies it onto her
# shoulder directly).
step('shoulder-wait-1', 'fallmove Alice 42.5 80 0.5 true')
step('shoulder-wait-2', 'fallmove Alice 40.5 80 0.5 true')
step('shoulder-wait-3', 'fallmove Alice 42.5 80 0.5 true')
step('shoulder-wait-4', 'fallmove Alice 40.5 80 0.5 true')
step('shoulder-wait-5', 'fallmove Alice 42.5 80 0.5 true')
step('shoulder-wait-6', 'fallmove Alice 40.5 80 0.5 true')
step('shoulder-wait-7', 'fallmove Alice 42.5 80 0.5 true')
step('shoulder-wait-8', 'fallmove Alice 40.5 80 0.5 true')
# Put the parrot at Alice's feet: vanilla's goal flies it onto her
# shoulder from there at once, and Horizon's goal (which has no
# move-to-shoulder movement of its own) fires on the bounds contact.
# No-op when vanilla already landed it during the waits. Sent
# without waiting for feedback: a failed execute condition may
# never reply, which the client records as an error.
step('shoulder-touch', 'send-cmd Alice execute if entity @e[type=minecraft:parrot,limit=1] '
                        'run tp @e[type=minecraft:parrot,limit=1] 40.5 80 0.5')
execute_check('shoulder-landed-check', f'if entity {PARROT_BOX}', 'fail')
step('shoulder-idle')
step('shoulder-spectator', cmd('gamemode spectator'))
execute_check('shoulder-exit-check', f'if entity {PARROT_BOX}', 'pass')
step('shoulder-survival', cmd('gamemode survival'))


def unwrapped(value):
    """The feedback component itself, past a command error's wrapper."""
    candidates = [value]
    if isinstance(value, dict):
        candidates += [e for e in value.get('extra', []) if isinstance(e, dict)]
    return candidates


def shown(lines):
    out = []
    for line in lines:
        parts = line.split(' ', 3)
        if len(parts) < 4 or not parts[1].endswith('-check') or parts[2] != 'chat':
            continue
        step = parts[1].removeprefix('step=')
        try:
            value = json.loads(parts[3])
        except ValueError:
            continue
        for candidate in unwrapped(value):
            key = candidate.get('translate', '') if isinstance(candidate, dict) else ''
            if key == 'commands.fill.success':
                out.append(f'{step} ice {candidate["with"][0]}')
            elif key == 'commands.fill.failed':
                out.append(f'{step} ice 0')
            elif key.startswith('commands.execute.conditional.'):
                suffix = key.rsplit(".", 1)[1].removesuffix('_count')
                out.append(f'{step} {suffix}')
            elif key == 'commands.attribute.value.get.success':
                out.append(f'{step} {"on" if float(candidate["with"][2]) > 0.12 else "off"}')
    return out


def check(native, all_lines):
    if native != EXPECTED:
        return f'vanilla did not exercise the intended cases: {native!r}'
    return None


def main():
    lines = net.one_player('spectator-transition-parity', SCRIPT, shown, check, __doc__,
                           step_seconds=1.5, fast=True)
    print(f'spectator transitions: {len(lines)} results match vanilla')


if __name__ == '__main__':
    main()
