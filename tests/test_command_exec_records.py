"""Record-counting predicate for tools/test_command_exec_parity.py."""
import unittest

from tools.test_command_exec_parity import records


class CommandExecRecordsTests(unittest.TestCase):
    def test_random_tick_records_only_when_requested(self):
        self.assertFalse(records({'op': 'random_tick', 'pos': [0, 64, 0]}))
        self.assertFalse(records({'op': 'random_tick', 'pos': [0, 64, 0], 'record': False}))
        self.assertTrue(records({'op': 'random_tick', 'pos': [0, 64, 0], 'record': True}))
        self.assertTrue(records({'op': 'random_tick', 'pos': [0, 64, 0], 'n': 4, 'seed': 42, 'record': True}))

    def test_tick_and_cmd_keep_existing_record_defaults(self):
        self.assertFalse(records({'op': 'tick', 'n': 1}))
        self.assertFalse(records({'op': 'tick', 'n': 1, 'record': False}))
        self.assertTrue(records({'op': 'tick', 'n': 1, 'record': True}))
        self.assertTrue(records({'op': 'cmd', 'cmd': '/say hi'}))
        self.assertTrue(records({'op': 'cmd', 'cmd': '/say hi', 'record': True}))
        self.assertFalse(records({'op': 'cmd', 'cmd': '/say hi', 'record': False}))
        self.assertTrue(records({'op': 'falling'}))
        self.assertFalse(records({'op': 'sync_randoms', 'uniquifier': 1, 'entity_id': 1, 'level_seed': 1}))


if __name__ == '__main__':
    unittest.main()
