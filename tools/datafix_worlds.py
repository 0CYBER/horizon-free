#!/usr/bin/env python3
"""Make sample worlds with older vanilla servers, for the DataFixer harness.

For each listed version, the official server jar (cached under
.local/datafix/servers/VERSION/server.jar, in the private writable root) generates a default world around spawn,
gets a scene of block entities, entities and items in that version's own save
format (tools/datafix_scene.py), and a bot player joins (with its inventory filled)
so that player data exists. The saved world is kept in datafix/worlds/VERSION in the private writable root
(default .local/datafix; override with HORIZON_DATAFIX_ROOT).

  datafix_worlds.py [--force] [VERSION...]      (default: every version below)
"""
import argparse
import hashlib
import json
import os
import queue
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
import zipfile
import zlib
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from functools import cache
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Include the lazy imports used only by older scenes and the spawn decoder.
RECIPE_FILES = (
    'tools/datafix_worlds.py', 'tools/datafix_scene.py', 'tools/datafix_scene_12.py', 'tools/datafix_scene_old.py',
    'tools/anvil_dump.py', 'tools/modified_utf8.py', 'tools/lab.py', 'tools/datafix_paths.py', 'tools/file_lock.py',
    'research-lock.json',
)


def recipe():
    digest = hashlib.sha256()
    for name in RECIPE_FILES:
        digest.update(hashlib.sha256((ROOT / name).read_bytes()).digest())
    return digest.hexdigest()


# Pin the sources before loading the scenes and runtime pins. An edit on disk
# won't update Python's imported modules, even between two builds in this process.
INITIAL_RECIPE = recipe()


def check_recipe():
    if recipe() != INITIAL_RECIPE:
        raise ValueError('datafix generator changed during this run, restart it')


_saved_path = sys.path[:]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import datafix_scene as scene  # noqa: E402
import datafix_scene_12 as scene12  # noqa: E402
import lab  # noqa: E402
import datafix_paths  # noqa: E402
import file_lock  # noqa: E402
sys.path[:] = _saved_path  # importing must not leave tools/ shadowing unittest discovery

writable_root = datafix_paths.writable_root

LOCAL = writable_root()
LEGACY = {'1.8.9', '1.9.4', '1.10.2', '1.11.2', '1.12.2', '1.13.2', '1.14.4', '1.15.2', '1.16.1', '1.16.5'}


def worlds_dir(name):
    return LOCAL / 'worlds-pre-1.17' if name.split('-')[0] in LEGACY else LOCAL / 'worlds'


VERSIONS = ['1.8.9', '1.9.4', '1.10.2', '1.11.2', '1.12.2', '1.13.2', '1.14.4', '1.15.2', '1.16.1', '1.16.5', '1.17.1', '1.18.1', '1.18.2', '1.19', '1.19.2', '1.19.3', '1.19.4', '1.20.1', '1.20.2', '1.20.4', '1.20.5', '1.20.6', '1.21.1',
            '1.21.3', '1.21.4', '1.21.5', '1.21.6', '1.21.8', '1.21.9', '1.21.10', '1.21.11', '26.1', '26.1.2', '26.2', '26.3', '26.4']
# Extra worlds of one version with another world type, for the level.dat generator settings:
# name -> (version, server.properties). They get no scene, only a joined player.
VARIANTS = {
    '1.13.2-flat': ('1.13.2', {'level-type': 'flat', 'generator-settings':
                               '3;minecraft:bedrock,2*minecraft:dirt,minecraft:grass_block;1;village,oceanmonument,mansion(distance=30)'}),
    '1.14.4-flat': ('1.14.4', {'level-type': 'flat', 'generator-settings':
                               '3;minecraft:bedrock,3*minecraft:stone,minecraft:grass_block;2;stronghold(distance=20 count=5),village(distance=12),'
                               'oceanmonument(spacing=10 separation=4)'}),
    '1.14.4-largebiomes': ('1.14.4', {'level-type': 'largebiomes'}),
    '1.14.4-amplified': ('1.14.4', {'level-type': 'amplified'}),
    '1.13.2-debug': ('1.13.2', {'level-type': 'debug_all_block_states'}),
    '1.14.4-buffet': ('1.14.4', {'level-type': 'buffet', 'generator-settings':
                                 '{"chunk_generator":{"type":"minecraft:surface"},"biome_source":{"type":"minecraft:fixed","options":'
                                 '{"biomes":["minecraft:desert"]}}}'}),
}
# The standalone generator also makes the flat save when asked for 1.12.2.
MADE_WITH = {'1.12.2-flat': '1.12.2'}
WORLDS = sorted([*VERSIONS, *VARIANTS, *MADE_WITH])
MANIFEST = 'https://piston-meta.mojang.com/mc/game/version_manifest_v2.json'
LOCK = json.loads((ROOT / 'research-lock.json').read_text())['java_runtimes']
BOT = 'Upgrader'
UUID_BASE = 0x6000
LEGACY_ORIGIN = scene12.BX, scene12.BZ


@contextmanager
def locked(key):
    directory = LOCAL / 'locks'
    directory.mkdir(parents=True, exist_ok=True)
    with (directory / (key + '.lock')).open('a') as handle:
        file_lock.lock(handle)
        yield


def publish(path, data):
    partial = path.with_name(path.name + '.partial')
    partial.write_bytes(data)
    partial.replace(path)


# Downloads come from URLs in Mojang's unpinned manifests, so every fetch is
# streamed with a timeout and a size cap enforced while reading, never after
# the whole body is in RAM. The timeout matches tools/lab.py's download.
DOWNLOAD_TIMEOUT = 120
# Version and runtime manifests are well under a megabyte; 16 MiB is headroom,
# not a target.
MANIFEST_LIMIT = 16 << 20
# Hard ceiling for a single file (server jar, runtime file) when the manifest
# gives no size, and the most a stated size may claim: the largest real file
# (a server jar or rt.jar) is under 100 MiB.
FILE_LIMIT = 512 << 20


def _limit(entry):
    """The byte cap for a manifest file entry: its stated size, bounded."""
    size = entry.get('size')
    if size is None:
        return FILE_LIMIT
    if isinstance(size, bool) or not isinstance(size, int) or not 0 <= size <= FILE_LIMIT:
        raise ValueError(f'invalid download size: {size!r}')
    return size


def _fetch(url, limit, sink):
    """Stream url to sink(chunk) in bounded chunks; return the body's sha1.

    Raises ValueError as soon as more than limit bytes arrive, so an oversize
    or endless body is refused during the read, not after it.
    """
    digest = hashlib.sha1()
    total = 0
    with urllib.request.urlopen(url, timeout=DOWNLOAD_TIMEOUT) as response:
        while chunk := response.read(1 << 16):
            total += len(chunk)
            if total > limit:
                raise ValueError(f'{url}: download exceeds {limit} bytes')
            digest.update(chunk)
            sink(chunk)
    return digest.hexdigest()


def _fetch_bytes(url, limit):
    body = bytearray()
    digest = _fetch(url, limit, body.extend)
    return bytes(body), digest


@cache
def manifest():
    data, _ = _fetch_bytes(MANIFEST, MANIFEST_LIMIT)
    return {entry['id']: entry for entry in json.loads(data)['versions']}


def download(path, entry):
    with locked('download-' + path.parent.name + '-' + path.name):
        if path.is_file() and lab.digest(path, 'sha1') == entry['sha1']:
            return
        path.parent.mkdir(parents=True, exist_ok=True)
        partial = path.with_name(path.name + '.partial')
        try:
            with partial.open('wb') as out:
                digest = _fetch(entry['url'], _limit(entry), out.write)
            if digest != entry['sha1']:
                sys.exit(f'{path}: checksum mismatch')
            partial.replace(path)
        finally:
            partial.unlink(missing_ok=True)


def version_meta(version):
    path = LOCAL / 'servers' / version / 'version.json'
    download(path, manifest()[version])
    return json.loads(path.read_text())


def server_jar(version):
    """The server jar, its DataVersion (None before 1.9: no DataVersion) and protocol."""
    path = LOCAL / 'servers' / version / 'server.jar'
    download(path, version_meta(version)['downloads']['server'])
    with zipfile.ZipFile(path) as jar:
        if 'version.json' in jar.namelist():
            info = json.loads(jar.read('version.json'))
            return path, info['world_version'], info['protocol_version']
    return path, OLD_VERSIONS[version][0], OLD_VERSIONS[version][1]


# DataVersion and protocol of servers whose jar has no version.json (before 1.14).
OLD_VERSIONS = {
    '1.13.2': (1631, 404), '1.12.2': (1343, 340), '1.11.2': (922, 316), '1.10.2': (512, 210),
    '1.9.4': (184, 110), '1.8.9': (None, 47),
}


def platform():
    import platform as p
    if sys.platform == 'darwin':
        return 'mac-os-arm64' if p.machine() == 'arm64' else 'mac-os'
    return 'linux'


def java(version):
    """The java executable for a server version: Mojang's runtime of the version's
    component (pinned in research-lock.json), installed in the private writable root."""
    meta = version_meta(version)
    component = meta.get('javaVersion', {}).get('component', 'jre-legacy')
    if component in ('java-runtime-delta', 'java-runtime-epsilon'):
        return 'java'  # 1.20.5 on: the JDK that runs 26.3 runs them
    runtimes = LOCK[platform()]
    if component not in runtimes:
        component = 'java-runtime-gamma'
    pin = runtimes[component]
    home = LOCAL / 'java' / f'{component}-{platform()}-{pin["manifest_sha1"]}'
    # One 16-download pool at a time. Never replace a runtime a server is using.
    with locked('runtime'):
        if not home.exists():
            partial = home.with_name(home.name + '.partial')
            install_runtime(pin, partial)
            (partial / '.complete').write_text(pin['manifest_sha1'])
            partial.rename(home)
        if (home / '.complete').read_text() != pin['manifest_sha1']:
            raise ValueError(f'{home}: incomplete Java runtime')
    exe = next(home.glob('**/bin/java'))
    return str(exe)


def _confined(root, name):
    """root/name, refusing absolute names and .. or symlink escapes from root.

    root is the already-resolved runtime home, pinned before validation.
    Resolving name afresh on every call is the point: callers re-check at
    creation time, so a symlink planted since validation, or an earlier
    link in a chain, cannot redirect the write outside root.
    """
    if not name:
        raise ValueError(f'{name!r}: empty path in runtime manifest')
    target = (root / name).resolve()
    if target != root and root not in target.parents:
        raise ValueError(f'{name}: escapes the runtime directory {root}')
    return target


def install_runtime(pin, home):
    data, digest = _fetch_bytes(pin['manifest_url'], MANIFEST_LIMIT)
    if digest != pin['manifest_sha1']:
        sys.exit(f'{pin["manifest_url"]}: checksum mismatch')
    if home.is_symlink():
        raise ValueError(f'{home}: runtime directory is a link, refusing to install through it')
    if home.exists():
        shutil.rmtree(home)
    root = home.resolve()
    # Validate every name and link target before writing or downloading
    # anything, so a hostile manifest cannot leave a half-installed escape.
    # That check alone is not enough: links are created last, so a chain
    # (sub -> ., then x -> sub/../escape) only walks out once the earlier
    # links exist, and a symlink swapped in after validation would redirect
    # a later write. Every creation below therefore re-resolves and
    # re-validates its path against the pinned root first.
    dirs, links, files = [], [], []
    for name, entry in sorted(json.loads(data)['files'].items()):
        target = _confined(root, name)
        if entry['type'] == 'directory':
            dirs.append(name)
        elif entry['type'] == 'link':
            if target == root:
                raise ValueError(f'{name}: link over the runtime directory itself')
            # A link target is read relative to the link's own directory.
            dest = Path(entry['target'])
            if not dest.is_absolute():
                dest = target.parent / dest
            dest = dest.resolve()
            if dest != root and root not in dest.parents:
                raise ValueError(f'{name}: link target {entry["target"]!r} escapes the runtime directory {root}')
            links.append((name, entry['target']))
        else:
            if target == root:
                raise ValueError(f'{name}: file over the runtime directory itself')
            files.append((name, entry))
    for name in dirs:
        _confined(root, name).mkdir(parents=True, exist_ok=True)

    def fetch(file):
        name, entry = file
        raw = entry['downloads']['raw']
        target = _confined(root, name)
        if target == root:
            raise ValueError(f'{name}: file over the runtime directory itself')
        target.parent.mkdir(parents=True, exist_ok=True)
        target = _confined(root, name)
        # A unique temp in the same directory: a fixed name + '.partial'
        # collides with a manifest entry literally named that, and under
        # the pool one file could publish the other's unverified bytes.
        fd, partial_name = tempfile.mkstemp(dir=target.parent, prefix=target.name + '.', suffix='.partial')
        partial = Path(partial_name)
        try:
            with os.fdopen(fd, 'wb') as out:
                # mkstemp makes 0600; keep the modes a plain create gave.
                # Windows takes an open file here only from Python 3.13 on.
                os.chmod(fd if os.chmod in os.supports_fd else partial, 0o755 if entry.get('executable') else 0o644)
                digest = _fetch(raw['url'], _limit(raw), out.write)
            if digest != raw['sha1']:
                raise SystemExit(f'{name}: checksum mismatch')
            if _confined(root, name) != target:
                raise ValueError(f'{name}: path changed during download, refusing to publish')
            partial.replace(target)
            partial = None
        finally:
            if partial is not None:
                partial.unlink(missing_ok=True)
    with ThreadPoolExecutor(max_workers=16) as pool:  # hundreds of small files: minutes one after the other
        list(pool.map(fetch, files))
    for name, to in links:
        target = _confined(root, name)
        if target == root:
            raise ValueError(f'{name}: link over the runtime directory itself')
        target.parent.mkdir(parents=True, exist_ok=True)
        # Re-check with the earlier links in place: both where this link
        # lands and where its target now resolves through them.
        target = _confined(root, name)
        dest = Path(to)
        if not dest.is_absolute():
            dest = target.parent / dest
        dest = dest.resolve()
        if dest != root and root not in dest.parents:
            raise ValueError(f'{name}: link target {to!r} escapes the runtime directory {root}')
        target.symlink_to(to)


class Server:
    def __init__(self, directory, jar, port, packs=(), java='java', props_override=None):
        directory.mkdir(parents=True, exist_ok=True)
        self.directory = directory
        (directory / 'eula.txt').write_text('eula=true\n')
        props = {'server-ip': '127.0.0.1', 'server-port': port, 'online-mode': 'false',
                 'level-name': 'world', 'level-seed': '4242',
                 'view-distance': '4', 'simulation-distance': '4', 'spawn-protection': '0', 'sync-chunk-writes': 'true',
                 'enable-rcon': 'false', 'enable-query': 'false', 'max-tick-time': '-1',
                 # 26.3 turned the whitelist on by default, which refuses the bot; older servers ignore the key.
                 'white-list': 'false'}
        if packs:
            props['initial-enabled-packs'] = ','.join(['vanilla', *packs])
        props.update(props_override or {})
        (directory / 'server.properties').write_text(''.join(f'{k}={v}\n' for k, v in props.items()))
        self.process = subprocess.Popen([java, '-Xmx2G', '-jar', str(jar), 'nogui'], cwd=directory,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.lines = []
        self.queue = queue.Queue()
        self.counter = 0
        threading.Thread(target=self._pump, daemon=True).start()
        self.wait('Done (', 600)

    def _pump(self):
        for line in self.process.stdout:
            line = line.rstrip('\n')
            self.lines.append(line)
            self.queue.put(line)

    def wait(self, pattern, timeout=60):
        end = time.time() + timeout
        seen = []
        while time.time() < end:
            try:
                line = self.queue.get(timeout=1)
            except queue.Empty:
                if self.process.poll() is not None:
                    break
                continue
            seen.append(line)
            if pattern in line:
                return seen
        raise TimeoutError(f'no "{pattern}" in {timeout}s; last lines: {seen[-5:]}')

    def run(self, command, timeout=60):
        self.counter += 1
        marker = f'@@{self.counter}@@'
        self.process.stdin.write(command + '\nsay ' + marker + '\n')
        self.process.stdin.flush()
        out = self.wait(marker, timeout)
        return [re.sub(r'^\[[0-9:]+\] \[[^\]]*\]: ', '', l) for l in out[:-1]]

    def stop(self):
        if self.process.stdin.closed:  # scene12.populate already killed and reaped it after save-all
            return
        try:
            self.process.stdin.write('stop\n')
            self.process.stdin.flush()
            status = self.process.wait(120)
        except Exception:
            self.process.kill()
            self.process.wait()
            raise
        if status:
            raise RuntimeError(f'server stopped with exit {status}')


def failed(lines):
    # Vanilla's overload warning ("Can't keep up! Is the server overloaded?") is
    # asynchronous log noise on slow hosts, not a failed scene command; the
    # legacy builder excludes it the same way (datafix_scene_12.FINE).
    return [l for l in lines if "can't keep up" not in l.lower()
            and re.search(r'(Unknown|Expected|Incorrect|Invalid|Could not|Unable|Failed|That block|No entity was found|'
                          r'error|Malformed|Can\'t)', l, re.I)]


# ------------------------------------------------------------------ minimal bot

def mcstring(s):
    data = s.encode()
    return lab.varint(len(data)) + data


class Bot:
    """Logs in (offline mode) with the given protocol and stays until told to leave."""

    def __init__(self, port, protocol, name):
        self.sock = socket.create_connection(('127.0.0.1', port), timeout=30)
        self.threshold = -1
        self.buffer = b''
        self.protocol = protocol
        self.stop = threading.Event()
        self.send(0, lab.varint(protocol) + mcstring('127.0.0.1') + struct.pack('>H', port) + lab.varint(2))
        if protocol <= 758:  # 1.18.2: the name only
            self.send(0, mcstring(name))
        elif protocol == 759:  # 1.19: no signature data
            self.send(0, mcstring(name) + b'\x00')
        elif protocol == 760:  # 1.19.2: no signature data, optional UUID
            self.send(0, mcstring(name) + b'\x00' + b'\x01' + lab.offline_uuid(name).bytes)
        elif protocol <= 763:  # 1.19.3 - 1.20.1: optional UUID
            self.send(0, mcstring(name) + b'\x01' + lab.offline_uuid(name).bytes)
        else:
            self.send(0, mcstring(name) + lab.offline_uuid(name).bytes)
        self.finish_login()
        if protocol >= 764:
            self.configure()
        threading.Thread(target=self.idle, daemon=True).start()

    def finish_login(self):
        pending = None
        while True:
            pid, data = self.receive()
            if pid == 3:
                threshold = lab.parse_varint(data, 0)[1]
                if self.protocol >= 778:
                    # 26.4 stages the threshold until the server applies the
                    # compression option. The acknowledgment itself is unframed.
                    pending = threshold
                else:
                    self.threshold = threshold
            elif pid == 6 and self.protocol >= 778:  # apply options
                self.send(5)
                if data[0] & 2 and pending is not None:
                    self.threshold = pending
            elif pid == 2:
                if self.protocol >= 764:
                    self.send(3)  # login acknowledged -> configuration
                if self.protocol >= 778 and data[-1] & 2 and pending is not None:
                    self.threshold = pending
                return
            elif pid == 0:
                raise RuntimeError(f'login refused: {data!r}')

    def configure(self):
        old = self.protocol < 766  # 1.20.2 - 1.20.4 packet ids
        finish, keep_alive, ping, disconnect = (2, 3, 4, 1) if old else (3, 4, 5, 2)
        while True:
            pid, data = self.receive()
            if pid == finish:
                self.send(2 if old else 3)
                return
            if pid == keep_alive:
                self.send(3 if old else 4, data)
            elif pid == ping:
                self.send(4 if old else 5, data)
            elif pid == disconnect:
                raise RuntimeError(f'disconnected during configuration: {data!r}')
            elif not old and self.known_packs(data):
                self.send(7, lab.varint(0))  # claim no packs: the server sends full registries

    @staticmethod
    def known_packs(data):
        try:
            pos, count = lab.parse_varint(data, 0)
            if count < 1:
                return False
            pos, n = lab.parse_varint(data, pos)
            return data[pos:pos + n] == b'minecraft'
        except (IndexError, ValueError):
            return False

    def idle(self):
        # The pre-1.17 scene visits the End and Nether over 35 seconds. Echo
        # the play keep-alive or the server kicks the bot before the second tp.
        keep_alive = {
            404: (0x21, 0x0E),  # 1.13.2
            498: (0x20, 0x0F),  # 1.14.4
            578: (0x21, 0x0F),  # 1.15.2
            736: (0x20, 0x10),  # 1.16.1
            754: (0x1F, 0x10),  # 1.16.5
        }.get(self.protocol)
        self.sock.settimeout(1.0)
        while not self.stop.is_set():
            try:
                pid, data = self.receive()
                if keep_alive and pid == keep_alive[0]:
                    self.send(keep_alive[1], data)
            except socket.timeout:
                continue
            except (EOFError, OSError):
                break

    def leave(self):
        self.stop.set()
        time.sleep(1.5)
        self.sock.close()

    def read_exact(self, n):
        while len(self.buffer) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError('server closed the connection')
            self.buffer += chunk
        out, self.buffer = self.buffer[:n], self.buffer[n:]
        return out

    def read_varint(self):
        value = shift = 0
        while True:
            b = self.read_exact(1)[0]
            value |= (b & 0x7F) << shift
            shift += 7
            if not b & 0x80:
                return value
            if shift >= 35:  # five 7-bit groups: VarInt.read throws on a sixth
                raise ValueError('VarInt too big')

    def send(self, packet_id, payload=b''):
        body = lab.varint(packet_id) + payload
        if self.threshold >= 0:
            body = lab.varint(len(body)) + zlib.compress(body) if len(body) >= self.threshold else lab.varint(0) + body
        self.sock.sendall(lab.varint(len(body)) + body)

    def receive(self):
        length = self.read_varint()
        body = self.read_exact(length)
        if self.threshold >= 0:
            pos, size = lab.parse_varint(body, 0)
            body = zlib.decompress(body[pos:]) if size else body[pos:]
        pos, packet_id = lab.parse_varint(body, 0)
        return packet_id, body[pos:]


# ------------------------------------------------------------------ world

def uuid_nbt(i):
    return f'[I;{UUID_BASE},0,0,{i}]'


def uuid_fields(data_version, i):
    """The UUID of a summoned entity: an int array since 1.16, two longs before."""
    if data_version >= 2514:
        return f'UUID:{uuid_nbt(i)}'
    return f'UUIDMost:{UUID_BASE << 32}L,UUIDLeast:{i + 1}L'


def build_scene(server, run, Bot, port, protocol, props, era, data_version):
    """The scene of the generic generator; returns the bot that stays joined."""
    if not props:  # variants only differ in their world type
        run('forceload add -48 -48 79 79')
        run('fill 0 99 0 47 99 47 minecraft:stone')
        run('fill 0 100 0 47 112 47 minecraft:air')
        for i, (block, nbt) in enumerate(scene.block_entities(era, data_version)):
            x, z = 1 + 3 * (i % 15), 1 + 3 * (i // 15)
            run(f'setblock {x} 100 {z} minecraft:{block}{nbt}')
        for i, (kind, extra) in enumerate(scene.entities(era, data_version)):
            x, z = 1.5 + 3 * (i % 15), 25.5 + 3 * (i // 15)
            fields = f'{uuid_fields(data_version, i)},NoAI:1b,Silent:1b,NoGravity:1b,Invulnerable:1b,PersistenceRequired:1b'
            run(f'summon minecraft:{kind} {x} 100 {z} {{{fields}' + (',' + extra if extra else '') + '}')
        for i, block in enumerate(scene.blocks(data_version)):
            run(f'setblock {1 + 3 * (i % 15)} 100 {19 + 3 * (i // 15)} minecraft:{block}')
    if not props:
        run('setworldspawn 20 101 20')
    bot = Bot(port, protocol, BOT)
    time.sleep(3)
    for command in scene.player_commands(era, BOT, data_version):
        run(command)
    time.sleep(3)
    for command, wait in ([] if props else scene.world_commands(data_version)):
        run(command)
        time.sleep(wait)
    run('save-all flush')
    time.sleep(2)
    return bot


def check_debug_spawn(world):
    """1.13.2's debug generator must leave a complete spawn area before scene commands."""
    import anvil_dump

    data = anvil_dump.read_dat(str(world / 'level.dat'))['Data']
    if data['DataVersion'] != 1631 or data['generatorName'] != 'debug_all_block_states':
        raise ValueError(f'{world}: expected a 1.13.2 debug level')
    # The server loads 25 by 25 full chunks around (0,0), surrounded by
    # unfinished generation stages. A protochunk cannot substitute for one.
    missing = {(x, z) for x in range(-12, 13) for z in range(-12, 13)}
    for path in (world / 'region').glob('*.mca'):
        for chunk in anvil_dump.region_chunks(str(path)).values():
            level = chunk['Level']
            if chunk['DataVersion'] == 1631 and level['Status'] in ('fullchunk', 'postprocessed'):
                missing.discard((level['xPos'], level['zPos']))
    if missing:
        raise ValueError(f'{world}: missing {len(missing)} full debug spawn chunks, including {min(missing)}')


def check_dimension_visit(world):
    """Logout saves the player again after save-all. Check the actual input to the upgrade."""
    import anvil_dump

    path = world / 'playerdata' / f'{lab.offline_uuid(BOT)}.dat'
    player = anvil_dump.plain(anvil_dump.read_dat(str(path)), full=True)
    if player['Dimension'] not in (-1, 'minecraft:the_nether'):
        raise ValueError(f'{path}: {BOT} did not reach the Nether')
    if player['Health'] <= 0 or not player['Inventory']:
        raise ValueError(f'{path}: {BOT} did not survive the dimension visits with its inventory')


def build(name):
    # Older protocols probe the spawn and the available items into module
    # globals. 1.12.2 relies on the defaults; build_flat sets its own origin.
    scene12.VALID_ITEMS = None
    scene12.set_origin(*LEGACY_ORIGIN)
    if name == '1.12.2-flat':
        return scene12.build_flat(sys.modules[__name__], force=True)
    version, props = VARIANTS.get(name, (name, None))
    jar, data_version, protocol = server_jar(version)
    data_version = data_version or 0   # 1.8 saves have no DataVersion
    target = worlds_dir(name) / name
    era = scene.era(data_version)
    work = LOCAL / 'gen' / name
    if work.exists():
        shutil.rmtree(work)
    runtime = java(version)
    if name == '1.13.2-debug':
        # First generation leaves moving pistons without block entities. In
        # 1.13.2 the temporary protochunk save then throws, but the subsequent
        # full chunk save works. Check that save and reopen the same level
        # before running any commands, including the checked save-all flush.
        Server(work, jar, lab.free_port(), java=runtime, props_override=props).stop()
        check_debug_spawn(work / 'world')
    port = lab.free_port()
    server = Server(work, jar, port, scene.experiments(data_version), runtime, props)
    problems = []

    def run(command):
        out = server.run(command)
        bad = failed(out)
        if bad:
            problems.append((command[:160], bad[:2]))
        return out

    try:
        if data_version < 1631 and not props:   # 1.12 and older: tools/datafix_scene_12.py builds the scene and saves the world itself
            bot = scene12.populate(server, Bot, port, protocol, BOT, problems)
        else:
            bot = build_scene(server, run, Bot, port, protocol, props, era, data_version)
        bot.leave()
        time.sleep(2)
    finally:
        server.stop()
    if data_version < 1631 and not props:
        scene12.fixtures(work / 'world')   # the few statistics a passive bot cannot cause, written by hand
    elif not props and not problems and scene.world_commands(data_version):
        check_dimension_visit(work / 'world')
    # Copy aside, then rename: an interrupted copy must not look like a finished world.
    partial = target.with_name(target.name + '.partial')
    shutil.rmtree(partial, ignore_errors=True)
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(work / 'world', partial)
    (partial / 'datafix-source.json').write_text(json.dumps(
        {'version': version, 'data_version': data_version, 'problems': problems}, indent=1))
    shutil.rmtree(target, ignore_errors=True)
    partial.rename(target)
    for command, out in problems:
        print(f'{version}: command failed: {command}\n   {out}')
    print(f'{version}: DataVersion {data_version}, world in {target}')
    return problems


def source_digest(world):
    """Include every file, even metadata and files ignored by the upgrade comparison."""
    def fail(error):
        raise error

    if world.is_symlink() or not all((world / name).is_file() for name in ('level.dat', 'datafix-source.json')):
        raise ValueError(f'{world}: incomplete datafix source')
    digest = hashlib.sha256()
    for root, dirs, files in os.walk(world, onerror=fail):
        dirs.sort()
        for name in [*dirs, *sorted(files)]:
            path = Path(root) / name
            if path.is_symlink() or not (path.is_dir() or path.is_file()):
                raise ValueError(f'{path}: link or special file in datafix source')
            digest.update(os.fsencode(path.relative_to(world)) + b'\0')
            digest.update(b'D' if path.is_dir() else b'F' + bytes.fromhex(lab.digest(path, 'sha256')))
    return digest.hexdigest()


def prepared_source(name, stamp, force):
    """Called under the source lock. The receipt lives outside the vanilla input."""
    world = worlds_dir(name) / name
    prefix = f'{name}:{INITIAL_RECIPE}:'.encode()
    if world.exists():
        saved = stamp.read_bytes() if stamp.is_file() else b''
        if saved.startswith(prefix):
            if not force:
                return world, saved[len(prefix):].decode('ascii')
        else:
            # An old recipe, an unstamped save, a rejected build (pending stamp)
            # or a stop between rename and stamp. Keep it outside discovery and
            # the hosted oracle archive (gen is disposable there) — also on a
            # forced retry, which must not delete the rejected save.
            scratch = LOCAL / 'gen'
            scratch.mkdir(exist_ok=True)
            backup = Path(tempfile.mkdtemp(prefix='unverified-', dir=scratch)) / name
            world.rename(backup)
            print(f'{name}: kept unverified source at {backup}')
    # Even outside WORLDS a failed replacement must remain recognizable as
    # generated. Only a genuinely hand-supplied save has no receipt.
    publish(stamp, b'pending')
    problems = build(name)  # both builders rename a complete .partial tree into place
    if problems:
        # A failed scene command means missing content: never stamp such a
        # world valid. The stamp stays pending, so the next attempt keeps
        # this save aside as unverified (its datafix-source.json lists the
        # problems) and rebuilds instead of reusing it.
        raise ValueError(f'{name}: scene generation reported {len(problems)} problem(s), '
                         f'refusing to stamp the world valid: {problems[0]!r}')
    expected = source_digest(world)
    check_recipe()
    publish(stamp, prefix + expected.encode())
    return world, expected


@contextmanager
def source(name, force=False, generate=False):
    """Pin one save through both upgrades. The standalone generator takes the same lock."""
    if not name or Path(name).name != name or name == '..' or name.endswith('.partial'):
        raise ValueError(f'invalid datafix source name: {name!r}')
    with locked('source-' + name):
        check_recipe()
        stamp = LOCAL / 'locks' / (name + '.sha256')
        if generate or name in WORLDS or stamp.exists():
            world, before = prepared_source(name, stamp, force)
            if source_digest(world) != before:
                raise ValueError(f'{world}: damaged datafix source, run tools/datafix_worlds.py --force {name}')
        else:
            # Additional worlds supplied by hand have no generator.
            legacy = LOCAL / 'worlds-pre-1.17' / name
            world = legacy if legacy.is_dir() else LOCAL / 'worlds' / name
            if not world.is_dir():
                raise SystemExit(f'no generated source world or generator for {name}')
            before = source_digest(world)
        check_recipe()
        try:
            yield world
        finally:
            if source_digest(world) != before:
                raise ValueError(f'{world}: datafix source changed during upgrade')
            check_recipe()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('versions', nargs='*')
    p.add_argument('--force', action='store_true')
    args = p.parse_args()
    for version in args.versions or [*VERSIONS, *VARIANTS]:
        for name in (version, *(also for also, by in MADE_WITH.items() if by == version)):
            with source(name, args.force, generate=True):
                pass
            print(f'{name}: ready')


if __name__ == '__main__':
    main()
