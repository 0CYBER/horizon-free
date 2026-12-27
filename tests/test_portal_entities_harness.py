"""Portal observations over a real console pipe without game data."""
import sys
import tempfile
import unittest
from pathlib import Path

from tools.test_portal_entities_parity import NETHER, OVERWORLD, World


class PortalConsole(unittest.TestCase):
    def world(self, script):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        world = World([sys.executable, '-u', '-c', script], Path(directory.name), 'portal')
        self.addCleanup(world.server.process.stdout.close)
        self.addCleanup(world.server.process.stdin.close)
        self.addCleanup(world.server.stop)
        return world

    def test_answers_stay_with_their_tag_and_tick(self):
        # A duplicate in the same level, another in the next, a silent miss,
        # and a husk in the Nether. On the next tick only the first entity remains.
        world = self.world("""
import re
import sys
replies = {
    ('minecraft:overworld', 't0'): [[1, 2], []],
    ('minecraft:the_nether', 't0'): [[3], [4]],
    ('minecraft:the_nether', 'h1'): [[9], []],
}
for command in sys.stdin:
    if command.startswith('say '):
        print('[Server]', command[4:].strip())
    elif command.startswith('execute '):
        key = command.split()[2], re.search('tag=(..)', command)[1]
        if key not in replies:
            continue
        print('unrelated output')
        for health in replies[key].pop(0):
            print(f'Entity has the following entity data: {{Health: {health}.0f}}')
    else:
        break
""")
        tags = ['t0', 'h0', 't1', 'h1']
        first = world.read(tags)
        self.assertEqual((first['t0']['level'], first['t0']['Health']), (OVERWORLD, 1))
        self.assertEqual((first['h0'], first['t1']), (None, None))
        self.assertEqual((first['h1']['level'], first['h1']['Health']), (NETHER, 9))
        second = world.read(tags)
        self.assertEqual((second['t0']['level'], second['t0']['Health']), (NETHER, 4))
        self.assertEqual((second['h0'], second['t1'], second['h1']), (None, None, None))

    def test_missing_boundary_cannot_move_a_reply_to_another_level(self):
        world = self.world("""
for _ in range(3):
    input()
print('Entity has the following entity data: {Health: 7.0f}')
print('[Server]', input().removeprefix('say '))
""")
        with self.assertRaisesRegex(AssertionError, 'missing .*tag=t0'):
            world.read(['t0'])
