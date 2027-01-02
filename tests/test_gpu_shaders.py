"""The compiled shaders of the GPU chunk loader are made of the sources beside them."""
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


class GpuShaders(unittest.TestCase):
    def test_compiled_shaders_are_up_to_date(self):
        done = subprocess.run([sys.executable, "tools/gpu_shaders.py", "--check"], cwd=ROOT, capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stderr)


if __name__ == "__main__":
    unittest.main()
