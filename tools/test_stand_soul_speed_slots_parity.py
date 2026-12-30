#!/usr/bin/env python3
"""Run the data pack with Soul Speed on every armor slot in a world of its own."""
from pathlib import Path
import subprocess
import sys


if __name__ == '__main__':
    from command_exec_groups.stand_soul_speed_slots import GROUP

    root = Path(__file__).resolve().parents[1]
    raise SystemExit(subprocess.run([
        sys.executable, str(root / 'tools/test_command_exec_parity.py'),
        '--only', GROUP, '--work-dir', str(root / '.local/stand-soul-speed-slots-parity'),
        *sys.argv[1:],
    ], cwd=root).returncode)
