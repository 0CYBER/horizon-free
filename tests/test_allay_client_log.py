"""Client diagnostics survive a scene failure before the first phase acknowledgment."""
from pathlib import Path
import sys
import tempfile
import unittest

from tools.test_allay_jukebox_source_parity import dance_client


class AllayClientLog(unittest.TestCase):
    def test_startup_error_survives_scene_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / 'client.log'
            command = [sys.executable, '-c', "import sys; sys.exit('startup error')"]
            with self.assertRaisesRegex(RuntimeError, 'scene failed'):
                with dance_client(command, log, 'test') as (client, _):
                    # Simulate the server wait failing after the client exits, before expect().
                    client.wait(timeout=10)
                    raise RuntimeError('scene failed')
            self.assertEqual(log.read_text(), 'startup error\n')
