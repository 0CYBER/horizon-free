#!/usr/bin/env python3
"""Run the `execute summon` commands in a world of their own."""
from pathlib import Path
import subprocess
import sys


if __name__ == '__main__':
    from command_exec_groups.execute_summon import GROUP

    root = Path(__file__).resolve().parents[1]
    raise SystemExit(subprocess.run([
        sys.executable, str(root / 'tools/test_command_exec_parity.py'),
        '--only', GROUP, '--work-dir', str(root / '.local/execute-summon-parity'),
        *sys.argv[1:],
    ], cwd=root).returncode)
