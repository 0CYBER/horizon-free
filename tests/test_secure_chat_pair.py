"""One failed capture must interrupt the other side and keep the original failure."""
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

from tools.test_secure_chat_parity import Server, capture_client, play_pair, status, stop_server


class SecureChatPair(unittest.TestCase):
    @unittest.skipIf(os.name == 'nt', 'the Windows runner starts one side at a time')
    def test_zero_exit_with_error_stops_the_first_client(self):
        started = threading.Event()
        stopped = []

        def play(label, scenario, pair):
            if label == 'horizon':
                self.assertTrue(started.wait(10))

                def client(port, scenario, out, pair, server):
                    subprocess.run([sys.executable, '-c',
                                    'import pathlib, sys; pathlib.Path(sys.argv[1]).write_text("error login failed")',
                                    out], check=True)

                with tempfile.TemporaryDirectory() as tmp:
                    return capture_client(label, scenario, Path(tmp) / 'server', 12345, client, pair, None)
            with subprocess.Popen([sys.executable, '-c', 'input()'], stdin=subprocess.PIPE) as client:
                try:
                    pair.track(client)
                    started.set()
                    stopped.append(client.wait(timeout=10))
                finally:
                    if client.poll() is None:
                        client.kill()

        with self.assertRaisesRegex(AssertionError, 'horizon-online: .*error login failed'):
            play_pair(play, [('vanilla', 'offline'), ('horizon', 'online')])
        self.assertEqual(len(stopped), 1)
        self.assertLess(stopped[0], 0)

    @unittest.skipIf(os.name == 'nt', 'the Windows runner starts one side at a time')
    def test_partner_exit_during_cleanup_preserves_original_failure(self):
        partner_done = threading.Event()

        def play(label, scenario, pair):
            if label == 'vanilla':
                self.assertTrue(pair.stopped.wait(5))
                partner_done.set()
                raise RuntimeError('partner stopped')
            pair.cancel(RuntimeError('original failure'))
            self.assertTrue(partner_done.wait(5))
            raise RuntimeError('cleanup failed')

        with self.assertRaisesRegex(RuntimeError, 'original failure'):
            play_pair(play, [('vanilla', 'offline'), ('horizon', 'online')])

    def test_failed_server_shutdown_is_a_capture_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp) / 'server'
            directory.mkdir()
            server = Server([sys.executable, '-c', 'input(); raise SystemExit(23)'], directory, 'chat')
            with server.process, self.assertRaisesRegex(AssertionError, r'chat.log: server shutdown failed .*23'):
                stop_server(server)

    def test_status_rejects_truncated_packet(self):
        for partial in (b'\x80', b'\x05\x00'):
            reader, writer = socket.socketpair()
            with self.subTest(partial=partial), reader, writer, \
                    patch('socket.create_connection', return_value=reader), \
                    patch('tools.test_secure_chat_parity.lab.version_info', return_value={'protocol_version': 1}):
                writer.sendall(partial)
                writer.shutdown(socket.SHUT_WR)
                with self.assertRaisesRegex(ConnectionError, 'closed during status'):
                    status(12345)
