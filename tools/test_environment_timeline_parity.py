#!/usr/bin/env python3
"""Compare timelines: every EasingType over 0-1 and beyond, and attribute tracks (the vanilla
day, moon and early game timelines plus synthetic ones) parsed by AttributeTrack's codec,
validated against their period and sampled at many ticks."""
import json
import random
import struct

try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab, oracle_harness as harness

EASINGS = ['constant', 'linear', 'in_back', 'in_bounce', 'in_circ', 'in_cubic', 'in_elastic', 'in_expo', 'in_quad',
           'in_quart', 'in_quint', 'in_sine', 'in_out_back', 'in_out_bounce', 'in_out_circ', 'in_out_cubic',
           'in_out_elastic', 'in_out_expo', 'in_out_quad', 'in_out_quart', 'in_out_quint', 'in_out_sine', 'out_back',
           'out_bounce', 'out_circ', 'out_cubic', 'out_elastic', 'out_expo', 'out_quad', 'out_quart', 'out_quint',
           'out_sine']
BEZIERS = [[0.362, 0.241, 0.638, 0.759], [0.25, 0.1, 0.25, 1.0], [0, 0, 1, 1], [0.9, -0.5, 0.1, 1.5], [1, 0, 0, 1]]
BAD_EASINGS = ['"in_out_nope"', '{"cubic_bezier": [1.5, 0, 0, 1]}', '{"cubic_bezier": [0, 0, 1]}', '3']

# Bases for each attribute a track can change.
BASES = {'float': [1.0, 0.25], 'wide': [1.0, 15.0, 0.25, -3.0], 'rgb': ['#c0d8ff', '#000000', [1.5, 0.2, 0.9]],
         'argb': ['#ccffffff', '#00000000'], 'bool': [True, False],
         'other': [{'loop': 'minecraft:ambient.cave'},
                   {'loop': {'sound_id': 'minecraft:ambient.basalt_deltas.loop', 'range': 16},
                    'mood': {'sound': 'minecraft:ambient.cave', 'tick_delay': 6000, 'block_search_extent': 8,
                             'offset': 2.0},
                    'additions': {'sound': 'minecraft:ambient.basalt_deltas.additions', 'tick_chance': 0.0111}},
                   {}]}
KINDS = {
    'minecraft:visual/sky_light_factor': 'float', 'minecraft:gameplay/sky_light_level': 'float',
    'minecraft:visual/star_brightness': 'float', 'minecraft:visual/sun_angle': 'wide',
    'minecraft:visual/moon_angle': 'wide', 'minecraft:visual/star_angle': 'wide',
    'minecraft:gameplay/cat_waking_up_gift_chance': 'float', 'minecraft:gameplay/turtle_egg_hatch_chance': 'float',
    'minecraft:gameplay/surface_slime_spawn_chance': 'float', 'minecraft:visual/cloud_height': 'wide',
    'minecraft:visual/fog_color': 'rgb', 'minecraft:visual/sky_color': 'rgb', 'minecraft:visual/sky_light_color': 'rgb',
    'minecraft:visual/cloud_color': 'argb', 'minecraft:visual/sunrise_sunset_color': 'argb',
    'minecraft:audio/firefly_bush_sounds': 'bool', 'minecraft:audio/ambient_sounds': 'other',
    'minecraft:gameplay/bees_stay_in_hive': 'bool',
    'minecraft:gameplay/creaking_active': 'bool', 'minecraft:gameplay/monsters_burn': 'bool',
    'minecraft:gameplay/can_pillager_patrol_spawn': 'bool',
}


def f32(x):
    """A decimal that names exactly one float, so both sides read the same value."""
    return struct.unpack('f', struct.pack('f', x))[0]


def track_line(attribute, period, track, base, ticks):
    return '\t'.join(['track', attribute, str(period) if period else '-', json.dumps(track), json.dumps(base),
                      ','.join(map(str, ticks))])


def ticks_for(track, period, rng):
    keys = [int(k['ticks']) for k in track.get('keyframes', [])
            if isinstance(k, dict) and type(k.get('ticks')) in (int, float)]
    out = {-1, 0, 1, 10 ** 12 + 7, -(10 ** 12) - 3}
    for k in keys:
        out |= {k - 1, k, k + 1}
    span = (period or max(keys + [100])) * 2
    out |= {rng.randrange(-span, span) for _ in range(40)}
    return sorted(out)


def snbt(value, number):
    """JSON as SNBT, every number written by `number` (a proxy that read the JSON with Gson
    sends each one as a double)."""
    if isinstance(value, bool):
        return '1b' if value else '0b'
    if isinstance(value, (int, float)):
        return number(value)
    if isinstance(value, str):
        return json.dumps(value)
    if isinstance(value, list):
        return '[' + ','.join(snbt(v, number) for v in value) + ']'
    return '{' + ','.join(f'{json.dumps(k)}:{snbt(v, number)}' for k, v in value.items()) + '}'


def floats(value):
    """The same JSON with every integer written as a decimal (`24000.0`)."""
    if isinstance(value, bool) or not isinstance(value, (int, float, list, dict)):
        return value
    if isinstance(value, (int, float)):
        return float(value)
    if isinstance(value, list):
        return [floats(v) for v in value]
    return {k: floats(v) for k, v in value.items()}


def timeline_lines(timelines):
    """Whole timelines through Timeline's codec: `Codec.INT` fields given decimals, out-of-range
    and non-numbers, from a data pack's JSON and from the NBT a server or proxy sends."""
    clock = {'clock': 'minecraft:overworld'}
    cloud = {'minecraft:visual/cloud_height': {'keyframes': [{'ticks': 0, 'value': 1.0},
                                                             {'ticks': 12000, 'value': 2.0}]}}
    period = [24000, 24000.0, 24000.7, 1.0, 0.5, 0, -24000.0, 4294967297, 4294967296, 2147483648.0,
              1e10, '24000', True]
    marker = [6000, 6000.0, 23999.9, 24000.5, -0.5, 1e3, {'ticks': 6000.0}, {'ticks': 23999.9},
              {'ticks': 24000.5}, {'ticks': 6000.0, 'show_in_commands': True}, {'ticks': '6000'}, True]
    keyframe = [100.0, 23999.5, 24000.2, 24000.9, 24001.0, -0.5, 1e4, '100']
    docs = [{**clock, 'period_ticks': p} for p in period]
    docs += [{**clock, 'period_ticks': 24000, 'time_markers': {'minecraft:noon': m}} for m in marker]
    docs += [{**clock, 'time_markers': {'minecraft:noon': m}} for m in marker]
    for ticks in keyframe:
        track = {'minecraft:visual/cloud_height': {'keyframes': [{'ticks': ticks, 'value': 1.0}]}}
        docs += [{**clock, 'period_ticks': p, 'tracks': track} for p in (24000, 24000.0)]
        docs.append({**clock, 'tracks': track})
    docs.append({**clock, 'period_ticks': 24000.0, 'tracks': cloud})
    vanilla = [json.loads((timelines / f'{name}.json').read_text()) for name in ('day', 'moon', 'early_game')]
    docs += vanilla + [floats(doc) for doc in vanilla]
    lines = [f'timeline\t{json.dumps(doc)}' for doc in docs]
    numbers = [lambda n: f'{float(n)!r}d', lambda n: f'{float(n)!r}f', lambda n: f'{int(n)}L',
               lambda n: f'{int(n)}s' if isinstance(n, int) and -32768 <= n < 32768 else f'{n!r}',
               lambda n: f'{n!r}' if isinstance(n, int) else f'{n!r}d']
    for doc in vanilla:
        lines += [f'timeline_nbt\t{snbt(doc, number)}' for number in numbers]
    # Past the int range a received double holds at the edge (`Double.intValue`) where a
    # data pack's decimal keeps its low bits; the client reads both as JSON, so that edge
    # is left out.
    for p in (24000.0, 24000.7, 0.5, -1.0, 2147483647.0):
        lines.append(f'timeline_nbt\t{snbt({**clock, "period_ticks": p, "tracks": cloud}, lambda n: f"{float(n)!r}d")}')
    return lines


def cases(build):
    rng = random.Random(26_3_11486)
    lines = []
    xs = [0.0, -0.0, 1.0, 0.5, 0.25, 0.75, 1e-6, 0.999999, -0.2, 1.2, 0.36363637, 0.72727275, 0.9090909]
    xs += [f32(rng.random()) for _ in range(60)]
    for easing in [json.dumps(e) for e in EASINGS] + [json.dumps({'cubic_bezier': b}) for b in BEZIERS] + BAD_EASINGS:
        lines += [f'ease\t{easing}\t{x!r}' for x in xs]

    timelines = lab.RESOURCES / 'data/minecraft/timeline'
    for name in ('day', 'moon', 'early_game'):
        data = json.loads((timelines / f'{name}.json').read_text())
        for attribute, track in data['tracks'].items():
            if attribute in KINDS:
                for base in BASES[KINDS[attribute]]:
                    period = data.get('period_ticks')
                    lines.append(track_line(attribute, period, track, base, ticks_for(track, period, rng)))

    float_keys = [{'ticks': 0, 'value': 0.0}, {'ticks': 300, 'value': 1.0}, {'ticks': 900, 'value': -2.5}]
    synthetic = [('minecraft:visual/cloud_height', {'keyframes': float_keys, 'ease': e}) for e in EASINGS]
    synthetic += [('minecraft:visual/cloud_height', {'keyframes': float_keys, 'ease': {'cubic_bezier': b}})
                  for b in BEZIERS]
    synthetic += [
        ('minecraft:visual/cloud_height', {'modifier': 'alpha_blend', 'keyframes': [
            {'ticks': 10, 'value': {'value': 100, 'alpha': 0.2}}, {'ticks': 500, 'value': 300}]}),
        ('minecraft:visual/cloud_height', {'modifier': 'add', 'ease': 'in_out_sine', 'keyframes': [
            {'ticks': 0, 'value': 5}, {'ticks': 0, 'value': 9}, {'ticks': 50, 'value': -5}]}),
        ('minecraft:visual/cloud_height', {'keyframes': [{'ticks': 77, 'value': 3.5}]}),
        ('minecraft:visual/fog_color', {'modifier': 'multiply', 'ease': {'cubic_bezier': BEZIERS[0]}, 'keyframes': [
            {'ticks': 100, 'value': '#ff8800'}, {'ticks': 700, 'value': [0.2, 0.4, 1.0]}]}),
        ('minecraft:visual/fog_color', {'modifier': 'blend_to_gray', 'keyframes': [
            {'ticks': 0, 'value': {'brightness': 0.1, 'factor': 0.0}},
            {'ticks': 600, 'value': {'brightness': 0.9, 'factor': 1.0}}]}),
        ('minecraft:visual/fog_color', {'modifier': 'alpha_blend', 'ease': 'out_bounce', 'keyframes': [
            {'ticks': 0, 'value': '#00ff0000'}, {'ticks': 400, 'value': '#ff0000ff'}]}),
        ('minecraft:visual/cloud_color', {'modifier': 'multiply', 'keyframes': [
            {'ticks': 0, 'value': '#80ffffff'}, {'ticks': 1000, 'value': '#ff102030'}]}),
        ('minecraft:audio/firefly_bush_sounds', {'modifier': 'xor', 'keyframes': [
            {'ticks': 0, 'value': True}, {'ticks': 100, 'value': False}, {'ticks': 900, 'value': True}]}),
        # `audio/ambient_sounds` is ofNotInterpolated: a timeline track steps between its
        # keyframed AmbientSounds values (string and inline-holder loops, mood, additions).
        ('minecraft:audio/ambient_sounds', {'keyframes': [
            {'ticks': 0, 'value': {'loop': 'minecraft:ambient.cave',
                                   'mood': {'sound': 'minecraft:ambient.cave', 'tick_delay': 6000,
                                            'block_search_extent': 8, 'offset': 2.0}}},
            {'ticks': 100, 'value': {'loop': {'sound_id': 'minecraft:ambient.basalt_deltas.loop', 'range': 16},
                                     'mood': {'sound': 'minecraft:ambient.basalt_deltas.mood', 'tick_delay': 6000,
                                              'block_search_extent': 8, 'offset': 2.0},
                                     'additions': {'sound': 'minecraft:ambient.basalt_deltas.additions',
                                                   'tick_chance': 0.0111}}},
            {'ticks': 200, 'value': {'loop': 'minecraft:ambient.crimson_forest.loop'}}]}),
        # Decimal keyframe ticks, read toward zero (`Codec.INT` over a JSON number).
        ('minecraft:visual/cloud_height', {'keyframes': [{'ticks': 100.7, 'value': 0.0}, {'ticks': 599.5, 'value': 1.0},
                                                         {'ticks': 900.0, 'value': -2.5}]}),
        ('minecraft:visual/cloud_height', {'keyframes': [{'ticks': 999.9, 'value': 4.0}]}),
        # Invalid tracks.
        ('minecraft:visual/cloud_height', {'keyframes': []}),
        ('minecraft:visual/cloud_height', {'keyframes': [{'ticks': 5, 'value': 1}, {'ticks': 2, 'value': 1}]}),
        ('minecraft:visual/cloud_height', {'keyframes': [{'ticks': 5, 'value': 1}] * 3}),
        ('minecraft:visual/cloud_height', {'keyframes': [{'ticks': 1, 'value': 1}, {'ticks': 5, 'value': 2},
                                                         {'ticks': 5, 'value': 3}, {'ticks': 5, 'value': 4}]}),
        ('minecraft:visual/cloud_height', {'keyframes': [{'ticks': -1, 'value': 1}]}),
        ('minecraft:visual/cloud_height', {'keyframes': [{'ticks': 1, 'value': 'x'}]}),
        ('minecraft:visual/cloud_height', {'modifier': 'blend_to_gray', 'keyframes': [{'ticks': 1, 'value': 1}]}),
        ('minecraft:visual/cloud_height', {'keyframes': [{'ticks': 1, 'value': 1}], 'ease': 'nope'}),
    ]
    for attribute, track in synthetic:
        for period in (None, 1000, 24000, 600):
            for base in BASES[KINDS.get(attribute, 'float')][:2]:
                lines.append(track_line(attribute, period, track, base, ticks_for(track, period, rng)))
    lines += timeline_lines(timelines)
    path = build / 'cases.txt'
    path.write_text('\n'.join(lines) + '\n')
    return path, len(lines)


if __name__ == '__main__':
    harness.differential(
        'environment-timeline-parity', 'VanillaEnvironmentTimelineOracle', 'environment_timeline_fixture', cases,
        'EasingType and Ease, AttributeTrack codec and validatePeriod, KeyframeTrack validation, '
        'KeyframeTrackSampler segments and sampling, argumentKeyframeLerp and the modifiers',
        sources=[lab.ROOT / 'crates/horizon-world/src/environment_attributes.rs',
                 lab.ROOT / 'crates/horizon-world/src/environment_timeline.rs',
                 lab.ROOT / 'crates/horizon-client/src/ambience.rs'])
