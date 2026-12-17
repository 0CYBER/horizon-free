#!/usr/bin/env python3
"""Run the template-blocking data packs in a world of their own."""
from pathlib import Path
import subprocess
import sys


if __name__ == '__main__':
    from command_exec_groups.template_sources import GROUP

    root = Path(__file__).resolve().parents[1]
    raise SystemExit(subprocess.run([
        sys.executable, str(root / 'tools/test_command_exec_parity.py'),
        '--only', GROUP, '--work-dir', str(root / '.local/template-sources-parity'),
        *sys.argv[1:],
    ], cwd=root).returncode)
