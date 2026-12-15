#!/usr/bin/env python3
"""Upgrade a world saved by an older Minecraft version to the 26.3 DataVersion.

Horizon reads chunks only at the current DataVersion and has not ported the
DataFixerUpper chain. This runs vanilla's own upgrader (`server.jar --forceUpgrade
--eraseCache`) on a copy of the world, so every fix vanilla applies (chunk, entity, POI,
level.dat, player and data/*.dat files) is applied exactly. The original is kept.

  upgrade_world.py SOURCE_WORLD DEST_WORLD
"""
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

try:
    from . import lab
except ImportError:
    import lab

ROOT = Path(__file__).resolve().parent.parent
SERVER = lab.GAME / 'jars' / 'server.jar'


def is_native_store_dir(store):
    """Whether a chunks.horizon folder holds native records. An empty one holds none: it may
    be an Anvil dimension named like a store that has not saved yet."""
    if not store.is_dir():
        return True
    entries = list(store.iterdir())
    if any(entry.name == 'commit.sec' or entry.suffix.lower() == '.sr' for entry in entries):
        return True
    return bool(entries) and not any(entry.is_dir() for entry in entries)


def uses_native_storage(source):
    if (source / 'level.horizon.dat').exists() or any(
        (root / 'chunks.horizon').exists()
        for root in (source, source / 'DIM-1', source / 'DIM1')
    ):
        return True
    for store in (source / 'dimensions').rglob('chunks.horizon'):
        parents = store.relative_to(source).parts[:-1]
        if len(parents) < 3 or any(
            name == 'chunks.horizon.backup'
            or name.startswith('.chunk-convert-staging-') for name in parents[3:]
        ):
            continue
        if is_native_store_dir(store):
            return True
    return False


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    source, dest = Path(sys.argv[1]), Path(sys.argv[2])
    journal = source / '.chunk-convert-world'
    if journal.exists() or journal.is_symlink():
        sys.exit(f'{source} has an unfinished chunk storage conversion; finish it before running vanilla')
    if uses_native_storage(source):
        sys.exit(f'{source} uses native Horizon chunk storage; vanilla cannot upgrade it')
    if not (source / 'level.dat').is_file():
        sys.exit(f'{source} is not a world (no level.dat)')
    if dest.exists():
        sys.exit(f'{dest} exists already')
    with tempfile.TemporaryDirectory(prefix='hzupgrade') as scratch:
        scratch = Path(scratch)
        (scratch / 'eula.txt').write_text('eula=true\n')
        (scratch / 'server.properties').write_text(
            f'level-name=world\nonline-mode=false\nserver-port={lab.free_port()}\n')
        shutil.copytree(source, scratch / 'world')
        # The server upgrades at startup, then keeps running as a normal server: stop it
        # once it reports "Done".
        server = subprocess.Popen(
            ['java', '-jar', str(SERVER), '--nogui', '--forceUpgrade', '--eraseCache'],
            cwd=scratch, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        for line in server.stdout:
            sys.stdout.write(line)
            if 'Done (' in line:
                server.stdin.write('stop\n')
                server.stdin.flush()
        if server.wait():
            sys.exit('vanilla upgrade failed')
        shutil.move(str(scratch / 'world'), str(dest))
    print(f'upgraded world written to {dest}')


if __name__ == '__main__':
    main()
