import contextlib
import gzip
import io
import json
import math
import struct
import tempfile
import unittest
from unittest import mock
from pathlib import Path

from tools import redstone_diff as rd


def tag(t, name, payload):
    n = name.encode()
    return bytes([t]) + struct.pack('>H', len(n)) + n + payload


def string(v):
    b = v.encode()
    return struct.pack('>H', len(b)) + b


def compound(*tags):
    return b''.join(tags) + b'\0'


def ints(t, values):
    fmt = {1: 'b', 3: 'i'}[t]
    return bytes([t]) + struct.pack('>i', len(values)) + b''.join(struct.pack('>' + fmt, v) for v in values)


def compounds(items):
    return bytes([10]) + struct.pack('>i', len(items)) + b''.join(items)


def structure():
    """A 1x2x2 structure: air, a hopper with one item, dust on top of stone, and a palette with properties."""
    palette = compounds([
        compound(tag(8, 'Name', string('minecraft:air'))),
        compound(tag(8, 'Name', string('minecraft:stone'))),
        compound(tag(8, 'Name', string('minecraft:redstone_wire')),
                 tag(10, 'Properties', compound(tag(8, 'power', string('0')), tag(8, 'east', string('none'))))),
        compound(tag(8, 'Name', string('minecraft:hopper'))),
    ])
    item = compound(tag(8, 'id', string('minecraft:stone')), tag(1, 'Slot', b'\x00'), tag(3, 'count', struct.pack('>i', 1)))
    hopper_nbt = compound(tag(8, 'id', string('minecraft:hopper')), tag(9, 'Items', compounds([item])),
                          tag(3, 'TransferCooldown', struct.pack('>i', 0)))
    blocks = compounds([
        compound(tag(9, 'pos', ints(3, [0, 1, 0])), tag(3, 'state', struct.pack('>i', 2))),
        compound(tag(9, 'pos', ints(3, [0, 0, 0])), tag(3, 'state', struct.pack('>i', 1))),
        compound(tag(9, 'pos', ints(3, [0, 0, 1])), tag(3, 'state', struct.pack('>i', 3)), tag(10, 'nbt', hopper_nbt)),
        compound(tag(9, 'pos', ints(3, [0, 1, 1])), tag(3, 'state', struct.pack('>i', 0))),
    ])
    root = tag(10, '', compound(tag(3, 'DataVersion', struct.pack('>i', rd.data_version())),
                                tag(9, 'size', ints(3, [1, 2, 2])), tag(9, 'palette', palette),
                                tag(9, 'blocks', blocks), tag(9, 'entities', bytes([10]) + struct.pack('>i', 0))))
    return gzip.compress(root)


def schem(entities=0, version=None, chest_tags=b'', root_name=''):
    """A Sponge v2 schematic, 2x1x1: a lever on the floor east of a chest holding one item."""
    palette = compound(tag(3, 'minecraft:air', struct.pack('>i', 0)), tag(3, 'minecraft:chest[facing=north,type=single,waterlogged=false]', struct.pack('>i', 1)),
                       tag(3, 'minecraft:lever[face=floor,facing=north,powered=false]', struct.pack('>i', 2)))
    item = compound(tag(8, 'id', string('minecraft:stone')), tag(1, 'Slot', b'\x00'), tag(3, 'count', struct.pack('>i', 1)))
    chest = compound(tag(11, 'Pos', struct.pack('>iiii', 3, 0, 0, 0)), tag(8, 'Id', string('minecraft:chest')),
                     tag(9, 'Items', compounds([item])), chest_tags)
    version = rd.data_version() if version is None else version
    root = tag(10, root_name, compound(tag(3, 'Version', struct.pack('>i', 2)), tag(3, 'DataVersion', struct.pack('>i', version)),
                                tag(2, 'Width', struct.pack('>h', 2)),
                                tag(2, 'Height', struct.pack('>h', 1)), tag(2, 'Length', struct.pack('>h', 1)),
                                tag(10, 'Palette', palette), tag(7, 'BlockData', struct.pack('>i', 2) + bytes([1, 2])),
                                tag(9, 'BlockEntities', compounds([chest])),
                                tag(9, 'Entities', compounds([compound(tag(8, 'Id', string('minecraft:item_frame')))] * entities))
                                if entities else b''))
    return gzip.compress(root)


class BuildFileTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)

    def manifest(self, inputs, entities=0, version=None, **extra):
        (self.dir / 'and.schem').write_bytes(schem(entities, version))
        f = self.dir / 'and.json'
        f.write_text(json.dumps({'structure': 'and.schem', 'inputs': inputs, **extra}))
        return f

    def run_build(self, f, ticks=None):
        """from_build, and what it printed to stderr."""
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            m = rd.from_build(f, ticks, None)
        return m, err.getvalue()

    def test_a_structure_places_bottom_up_with_block_entities_and_no_air(self):
        f = self.dir / 'cell.nbt'
        f.write_bytes(structure())
        m = rd.from_build(f, 10, 'stone')
        ox, oy, oz = rd.ORIGIN
        self.assertEqual(m['name'], 'cell')
        self.assertEqual(m['setup'], [
            f'fill {ox} {oy - 1} {oz} {ox} {oy - 1} {oz + 1} stone',
            f'setblock {ox} {oy} {oz} minecraft:stone',
            f'setblock {ox} {oy} {oz + 1} minecraft:hopper{{"Items":[{{"id":"minecraft:stone","Slot":0b,"count":1}}],'
            f'"TransferCooldown":0}}',
            f'setblock {ox} {oy + 1} {oz} minecraft:redstone_wire[east=none,power=0]',
        ])
        b = rd.BUILD_MARGIN
        self.assertEqual(m['box'], [ox - b, oy - 1 - b, oz - b, ox + b, oy + 1 + b, oz + 1 + b])
        self.assertEqual(m['events'], {})

    def test_a_manifest_runs_a_schematic_with_clicks_and_commands(self):
        (self.dir / 'and.schem').write_bytes(schem())
        f = self.dir / 'and.json'
        f.write_text(json.dumps({'build': 'and-gate', 'structure': 'and.schem', 'measure_ticks': 30,
                                 'inputs': [{'tick': 2, 'action': 'lever', 'pos': [1, 0, 0], 'state': 'on'},
                                            {'tick': 5, 'action': 'command', 'command': 'setblock 0 1 0 stone'}],
                                 'outputs': []}))
        m, err = self.run_build(f)
        self.assertIn('not applied by this tool: outputs', err)
        ox, oy, oz = rd.ORIGIN
        self.assertEqual(m['name'], 'and-gate')
        self.assertEqual(m['ticks'], 30)
        self.assertEqual(m['setup'], [
            f'setblock {ox} {oy} {oz} minecraft:chest[facing=north,type=single,waterlogged=false]'
            '{"Items":[{"id":"minecraft:stone","Slot":0b,"count":1}]}',
            f'setblock {ox + 1} {oy} {oz} minecraft:lever[face=floor,facing=north,powered=false]',
        ])
        click = m['events'][2][0]
        self.assertEqual((click['use'], click['back']), ([ox + 1, oy, oz], m['centre']))
        feet = [math.floor(v) for v in click['stand']]
        eye = [click['stand'][0], click['stand'][1] + 1.62, click['stand'][2]]
        self.assertTrue(all(tuple(feet[k] - (ox, oy, oz)[k] + (0, h, 0)[k] for k in range(3)) not in rd.structure_cells(self.dir / 'and.schem')
                            for h in (0, 1)))
        self.assertLessEqual(math.dist(eye, [ox + 1.5, oy + 0.5, oz + 0.5]), 4)
        self.assertEqual(m['events'][5], [f'setblock {ox} {oy + 1} {oz} stone'])

    def test_a_manifest_preserves_quoted_command_block_payloads(self):
        command = """minecraft:command_block{Command:"execute if data storage fixture:test {key:'a  b'} run say matched"}"""
        block = 'minecraft:command_block{Command:"say alpha  beta"}'
        ox, oy, oz = rd.ORIGIN
        cases = [
            (f'setblock 0 0 0 {command}', f'setblock {ox} {oy} {oz} {command}'),
            (f'fill -1 0 0 1 0 1 {block}', f'fill {ox - 1} {oy} {oz} {ox + 1} {oy} {oz + 1} {block}'),
            (f'/setblock -1 0 2 {block}  ', f'setblock {ox - 1} {oy} {oz + 2} {block}  '),
            (f'fill 0 0 0 -1 2 3  {block}', f'fill {ox} {oy} {oz} {ox - 1} {oy + 2} {oz + 3}  {block}'),
            (f'clone 0 0 0 1 1 1 -2 0 3 filtered {block}',
             f'clone {ox} {oy} {oz} {ox + 1} {oy + 1} {oz + 1} {ox - 2} {oy} {oz + 3} filtered {block}'),
            ('say alpha  beta', 'say alpha  beta'),
        ]
        m, _ = self.run_build(self.manifest([
            {'tick': tick, 'action': 'command', 'command': line}
            for tick, (line, _) in enumerate(cases, 1)
        ]))
        for tick, (line, expected) in enumerate(cases, 1):
            with self.subTest(line=line):
                self.assertEqual(m['events'][tick], [expected])

    def test_a_schematic_block_entity_keeps_its_tag_types(self):
        custom = compound(tag(11, 'ids', struct.pack('>iii', 2, 1, 2)), tag(12, 'big', struct.pack('>iq', 1, 5)),
                          tag(7, 'raw', struct.pack('>i', 1) + b'\xc8'), tag(2, 'short', struct.pack('>h', 7)))
        (self.dir / 'typed.schem').write_bytes(schem(chest_tags=tag(4, 'LootTableSeed', struct.pack('>q', 9)) + tag(10, 'custom', custom)))
        self.assertEqual(rd.structure_cells(self.dir / 'typed.schem')[(0, 0, 0)][1],
                         '{"Items":[{"id":"minecraft:stone","Slot":0b,"count":1}],"LootTableSeed":9L,'
                         '"custom":{"ids":[I;1,2],"big":[L;5],"raw":[B;-56],"short":7s}}')

    def test_a_legacy_schematic_keeps_four_byte_utf8_in_typed_block_entities(self):
        # Older schematic writers stored supplementary characters as four-byte UTF-8.
        cat = '\U0001f408'
        chest = tag(8, cat, string('kitten ' + cat)) + tag(1, 'open', b'\x01')
        path = self.dir / 'legacy.schem'
        path.write_bytes(schem(chest_tags=chest, root_name=cat))
        self.assertEqual(rd.structure_cells(path)[(0, 0, 0)][1],
                         '{"Items":[{"id":"minecraft:stone","Slot":0b,"count":1}],'
                         r'"\ud83d\udc08":"kitten \ud83d\udc08","open":1b}')

    def test_a_lever_state_after_a_command_is_read_from_the_click_not_predicted(self):
        # Saved off; the command turns it on. The saved state would call "off" already true and let "on" through.
        power = {'tick': 1, 'action': 'command', 'command': 'setblock 1 0 0 lever[face=floor,facing=north,powered=true]'}
        m, _ = self.run_build(self.manifest([power, {'tick': 2, 'action': 'lever', 'pos': [1, 0, 0], 'state': 'off'},
                                             {'tick': 3, 'action': 'lever', 'pos': [1, 0, 0], 'state': 'off'}]))
        first, second = rd.clicks(m)
        rd.left(first, 'minecraft:lever[face=floor,facing=north,powered=false]', 'vanilla')
        with self.assertRaisesRegex(SystemExit, 'vanilla: the click on .* left minecraft:lever.*powered=true.*"off"'):
            rd.left(second, 'minecraft:lever[face=floor,facing=north,powered=true]', 'vanilla')

    def test_a_horizon_click_that_leaves_the_other_state_stops(self):
        ctl = mock.Mock()
        ctl.json.side_effect = [{'blocks': [[0, 0, 0, f'minecraft:lever[face=floor,facing=north,powered={p}]']]} for p in ('true', 'false')]
        with mock.patch.object(rd.time, 'sleep'), self.assertRaisesRegex(SystemExit, 'horizon: the click on 0 0 0 left'):
            rd.click(ctl, {'use': [0, 0, 0], 'stand': [0.5, 1, 1.5], 'back': [0, 10, 0], 'want': 'on'})

    def test_a_lever_input_whose_click_would_undo_its_state_stops(self):
        # Saved off: the first click turns it on, so a second "on" would turn it off.
        f = self.manifest([{'tick': 2, 'action': 'lever', 'pos': [1, 0, 0], 'state': 'on'},
                           {'tick': 4, 'action': 'lever', 'pos': [1, 0, 0], 'state': 'on'}])
        with self.assertRaisesRegex(SystemExit, 'already on at tick 4'):
            self.run_build(f)

    def test_unknown_input_fields_and_inputs_past_the_last_tick_are_reported(self):
        f = self.manifest([{'tick': 2, 'action': 'lever', 'pos': [1, 0, 0], 'hold': 3},
                           {'tick': 50, 'action': 'lever', 'pos': [1, 0, 0]}], measure_ticks=20)
        m, err = self.run_build(f)
        self.assertIn('input 0: not applied by this tool: hold', err)
        self.assertIn('input 1 at tick 50 never runs', err)
        self.assertEqual(self.run_build(f, ticks=0)[0]['ticks'], 0)

    def test_schematic_entities_are_reported(self):
        _, err = self.run_build(self.manifest([], entities=2))
        self.assertIn('has 2 entities; they are not placed', err)

    def test_a_build_saved_at_another_data_version_is_flagged(self):
        self.assertEqual(self.run_build(self.manifest([]))[1], '')
        self.assertIn('was saved at DataVersion 3953', self.run_build(self.manifest([], version=3953))[1])

    def test_a_bad_build_file_is_a_message_not_a_traceback(self):
        (self.dir / 'plain.schem').write_bytes(b'not gzip')
        (self.dir / 'none.json').write_text('{"inputs": []}')
        for name, message in (('plain.schem', 'not gzipped'), ('none.json', 'names its structure')):
            with self.assertRaisesRegex(SystemExit, message):
                self.run_build(self.dir / name)

    def test_a_tall_build_is_placed_lower(self):
        cells = {(0, 0, 0): ('minecraft:stone', ''), (0, 90, 0): ('minecraft:stone', '')}
        with mock.patch.object(rd, 'structure_cells', return_value=cells):
            m, _ = self.run_build(self.dir / 'tall.nbt')
        self.assertEqual(m['box'][4], 319)
        self.assertEqual(m['origin'][1], 319 - rd.BUILD_MARGIN - 90)

    def test_the_stand_point_needs_a_line_of_sight(self):
        wall = {(0, 0, 1): ('minecraft:stone', '')}
        self.assertTrue(rd.clear_ray({}, (0.5, 0.5, 2.5), (0, 0, 0)))
        self.assertFalse(rd.clear_ray(wall, (0.5, 0.5, 2.5), (0, 0, 0)))

    def test_a_click_on_a_pressed_button_is_not_waited_for(self):
        ctl = mock.Mock()
        ctl.json.return_value = {'blocks': [[0, 0, 0, 'minecraft:stone_button[face=floor,facing=north,powered=true]']]}
        with mock.patch.object(rd.time, 'sleep'):
            rd.click(ctl, {'use': [0, 0, 0], 'stand': [0.5, 1, 1.5], 'back': [0, 10, 0]})
        self.assertIn(mock.call('interact', 0, 0, 0), ctl.run.call_args_list)
        self.assertEqual(ctl.json.call_count, 1)

    def test_a_block_that_did_not_place_is_reported(self):
        m, _ = self.run_build(self.manifest([]))
        ox, oy, oz = rd.ORIGIN
        frame = {'blocks': {(ox, oy, oz): 'minecraft:chest[facing=north,type=single,waterlogged=false]'}}
        self.assertEqual(rd.unplaced(m, frame), [((ox + 1, oy, oz), 'minecraft:lever', 'minecraft:air')])

    def test_narrowing_a_build_keeps_its_commands_and_the_clicks_on_switches_left(self):
        m, _ = self.run_build(self.manifest([{'tick': 2, 'action': 'lever', 'pos': [1, 0, 0]},
                                             {'tick': 5, 'action': 'command', 'command': 'setblock 0 1 0 stone'}]))
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(rd.narrow(m, (1, 0, 0, 0), [])['events'], m['events'])
            self.assertEqual(rd.narrow(m, (0, 0, 0, 0), [])['events'], {5: m['events'][5]})

    def test_commands_move_fill_and_clone_and_refuse_other_coordinates(self):
        self.assertEqual(rd.move('fill 0 0 0 1 1 1 stone', (10, 20, 30)), 'fill 10 20 30 11 21 31 stone')
        self.assertEqual(rd.move('clone 0 0 0 1 0 0 0 2 0', (10, 20, 30)), 'clone 10 20 30 11 20 30 10 22 30')
        self.assertEqual(rd.move('say hi', (10, 20, 30)), 'say hi')
        with self.assertRaises(SystemExit):
            rd.move('data merge block 0 0 0 {Lock:"x"}', (10, 20, 30))

    def test_moving_a_command_still_refuses_incomplete_or_non_integer_offsets(self):
        for line in ('setblock 0 ~ 0 stone', 'setblock 0 ^1 0 stone', 'setblock 0 0.5 0 stone',
                     'fill 0 0 0 1 2 stone', 'clone 0 0 0 1 1 1 2 2'):
            with self.subTest(line=line), self.assertRaisesRegex(SystemExit, 'whole-number offsets'):
                rd.move(line, (10, 20, 30))

    def test_commands_with_bare_relative_coordinates_are_refused(self):
        for line in ('summon minecraft:pig ~ ~ ~', 'execute positioned ^ ^ ^1 run say hi', 'tp @s ~ ~5 ~'):
            with self.assertRaises(SystemExit, msg=line):
                rd.move(line, (10, 20, 30))
        self.assertEqual(rd.move('say ~ hi ^', (10, 20, 30)), 'say ~ hi ^')

    def test_snbt_signs_bytes_marks_longs_and_refuses_infinity(self):
        self.assertEqual(rd.snbt_of((10, {'a': (7, [200, 1]), 'seed': (4, 1 << 40)})), '{"a":[B;-56,1],"seed":1099511627776L}')
        with self.assertRaises(SystemExit):
            rd.snbt_of((5, float('inf')))

    def test_a_click_must_land_on_its_switch(self):
        (self.dir / 'and.schem').write_bytes(schem())
        f = self.dir / 'bad.json'
        f.write_text(json.dumps({'structure': 'and.schem', 'inputs': [{'tick': 0, 'action': 'button', 'pos': [0, 0, 0]}]}))
        with self.assertRaises(SystemExit):
            rd.from_build(f, None, None)


if __name__ == '__main__':
    unittest.main()
