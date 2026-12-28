#!/usr/bin/env python3
"""A player wind-charge throw's sound, on a dedicated server, against vanilla's, seen by a vanilla client.

Alice, a creative operator flying at a known spot, throws a wind charge straight up
(ServerboundUseItemPacket). Vanilla's `WindChargeItem.use` plays the throw with
`level.playSound(null, player.getX/Y/Z, WIND_CHARGE_THROW, NEUTRAL, 0.5, pitch)`: at her feet, on the
NEUTRAL source. The locator client records the ClientboundSoundPacket she receives (`sounds on`); the
event, source, position and volume are compared with vanilla's, and the pitch only by its range
(`0.4 / (nextFloat * 0.4 + 0.8)` is in (1/3, 1/2]; the seed is the level's, so it is not compared).
Whether Horizon's server broadcasts a guest's throw to the thrower herself, as vanilla does, is what
this decides.
"""
import json
import sys

try:
    from . import test_locator_bar_parity as locator
except ImportError:
    import test_locator_bar_parity as locator

NAME = 'wind-charge-throw-sound-parity'
SCRIPT = [
    ('setup', ['sounds on', 'fly Alice on', 'cmd Alice tp @s 0.5 100 0.5 0 0',
               'cmd Alice give @s minecraft:wind_charge']),
    ('throw', ['use Alice -90']),
]
EXPECTED = ['step=throw event=minecraft:entity.wind_charge.throw source=NEUTRAL at=[0.5, 100.0, 0.5] '
            'volume=0.5 pitch-in-range']


def shown(lines):
    """Alice's wind-charge-throw sound packets, pitch kept only by whether it lies in vanilla's range."""
    out = []
    for line in lines:
        parts = line.split(' ', 3)
        if len(parts) < 4 or parts[2] != 'sound-wire':
            continue
        packet = json.loads(parts[3])
        if packet.get('event') != 'minecraft:entity.wind_charge.throw':
            continue
        pitch = packet.get('pitch')
        in_range = isinstance(pitch, (int, float)) and 1 / 3 < pitch <= 0.5
        out.append(f"{parts[1]} event={packet['event']} source={packet.get('source_name')} "
                   f"at={packet.get('position')} volume={packet.get('volume')} "
                   f"{'pitch-in-range' if in_range else f'pitch={pitch}'}")
    return out


def check(vanilla, vanilla_all):
    if vanilla != EXPECTED:
        return f'vanilla did not play the throw at the thrower\'s feet on NEUTRAL: {vanilla!r}'
    return None


def main():
    lines = locator.one_player(NAME, SCRIPT, shown, check, 'A player wind-charge throw on a dedicated '
                               'server: the throw sound a vanilla client receives (event, source, '
                               'position at the thrower\'s feet, volume) matches vanilla\'s.',
                               step_seconds=1.0, share=True)
    print(f'wind charge throw sound: {len(lines)} lines identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
