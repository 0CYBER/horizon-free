"""Synthetic, clientbound-only fixtures; no saved game or network needed."""
import io
from pathlib import Path
import struct
import tempfile
import threading
import unittest

from tools import net_capture, test_credits_respawn_parity as credits, wire_fixture


def position(teleport=1, relatives=0):
    return bytes([teleport]) + struct.pack('>6d2fI', 4.5, 100, -3.5, 0, 0, 0, 0, 0, relatives)


class WireFixtureTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.names = net_capture.load_names()

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.path = Path(scratch.name) / 'capture.jsonl'

    def write(self, records):
        out = io.StringIO()
        writer = wire_fixture.Writer(out)
        sessions = {}
        for conn, name, data in records:
            if conn not in sessions:
                session = net_capture.Session(conn, out, self.names, threading.Lock(), False, writer)
                session.state = dict(clientbound='play', serverbound='play')
                sessions[conn] = session
            direction = 'serverbound' if name == 'client_tick_end' else 'clientbound'
            packet_id = self.names['play', direction].index(name)
            sessions[conn].record(direction, packet_id, data)
        for session in sessions.values():
            writer.write(session.stream.seal())
        writer.write({'connections': len(sessions)})
        self.path.write_text(out.getvalue())
        return out.getvalue()

    def capture(self, records):
        self.write(records)
        return net_capture.load_sealed(self.path)

    def test_interleaving_independent_and_first_change_on_second_connection(self):
        a = (1, 'bundle_delimiter', b'')
        b = (2, 'player_position', position())
        c = (1, 'ping', b'1234')
        d = (2, 'custom_payload', b'private' * 1000)
        baseline = self.capture([a, b, c, d, a])
        repeated = self.capture([b, d, a, c, a])
        self.assertEqual(baseline, repeated)
        self.assertNotIn(b'private'.hex(), self.path.read_text())
        changed = self.capture([a, b, c, (2, 'custom_payload', d[2][:-1] + b'!'), a])
        self.assertEqual(wire_fixture.compare(baseline, changed),
                         'connection 2 index 1: custom_payload payload differs')
        self.assertIn('connection 2 index 1: custom_payload != end',
                      wire_fixture.compare(baseline, self.capture([a, b, c, a])))
        self.assertIn('connection 2 index 0: player_position != custom_payload',
                      wire_fixture.compare(baseline, self.capture([a, d, c, b, a])))

    def test_client_tick_window_and_exact_position_masks(self):
        def session(first, teleport, flags):
            return self.capture([(1, 'login', b'not captured'), (1, 'ping', first),
                                 (1, 'client_tick_end', b''), (1, 'player_position', position(teleport, flags)),
                                 (1, 'client_tick_end', b''), (1, 'ping', first)])
        a = session(b'1234', 1, 0)
        b = session(b'4321', 2, 0)
        self.assertEqual(wire_fixture.compare(a, b), 'connection 1 index 0: ping.id differs')
        self.assertIn('index 1: player_position.teleport', wire_fixture.compare(a, b, 1, 2))
        masks = ['player_position.teleport']
        self.assertIsNone(wire_fixture.compare(a, b, 1, 2, masks))
        self.assertIn('player_position.relatives', wire_fixture.compare(a, session(b'1234', 2, 256), 1, 2, masks))
        self.assertIn('index 2: ping.id', wire_fixture.compare(a, b, 1, None, masks))
        with self.assertRaisesRegex(ValueError, 'unknown field mask'):
            wire_fixture.compare(a, a, masks=['player_position.typo'])
        with self.assertRaisesRegex(ValueError, 'no packets'):
            wire_fixture.compare(a, a, start=3)

    def test_missing_seal_dropped_packet_and_partial_record_are_not_equal_prefixes(self):
        original = self.write([(1, 'ping', b'1234'), (1, 'player_position', position())])
        lines = original.splitlines(keepends=True)
        for text, error in [(original[:-2], 'truncated'), (''.join(lines[:-1]), 'missing final seal'),
                            (''.join(lines[:1] + lines[2:]), 'connection 1 index 0'),
                            (''.join(lines[:2] + lines[3:]), 'connection 1 index 1'),
                            (original.replace('"dropped":0', '"dropped":2'), 'dropped=2'),
                            (original.replace('"bytes":65', '"bytes":64'), 'incorrect seal'),
                            (original + lines[1], 'after final seal')]:
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                self.path.write_text(text)
                net_capture.load_sealed(self.path)

    def test_unmatched_delimiters_cannot_close_across_connections(self):
        with self.assertRaisesRegex(ValueError, 'connection 1 index 1: unbalanced bundle'):
            self.capture([(1, 'ping', b'1234'), (1, 'bundle_delimiter', b''), (2, 'bundle_delimiter', b'')])

    def test_credits_order_flags_and_late_portal_sound_are_strict(self):
        def response(bits=0, extra=()):
            rows = [(1, 'game_event', b'\x04' + bytes(4)), (1, 'player_abilities', bytes(9)),
                    (1, 'respawn', b'\x00\x13minecraft:overworld\x01'), (1, 'player_position', position(3, bits)),
                    (1, 'game_event', b'\x0d' + bytes(4)), (1, 'container_set_content', b'')]
            return credits.credits(self.capture([*rows, *extra])[1])
        base = response()
        with self.assertRaisesRegex(AssertionError, 'index 3.*player_position.*256'):
            credits.compare('world', base, response(256))
        with self.assertRaisesRegex(AssertionError, 'index 2.*respawn'):
            credits.compare('world', base, [*base[:2], ('ping',), *base[2:]])
        sound = (1, 'level_event', struct.pack('>iqi?', 1032, 0, 0, False))
        with self.assertRaisesRegex(AssertionError, 'portal_sound'):
            credits.compare('world', base, response(extra=[sound]))
