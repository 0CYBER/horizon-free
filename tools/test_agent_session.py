#!/usr/bin/env python3
"""Exercise private CLI and MCP sessions using explicit builds and prepared assets.

    python tools/test_agent_session.py --bin-dir target/fast --resources <prepared>

Uses horizon-client for logic and content, overridable with --game. The content
scenario crafts with a dev folder, then reopens the save with the packed .hmod.
The rendered scenarios need Pillow. Rendered and isolation scenarios need the
agentprobe fixture, overridable with --fixture-game. Two clients
overlap only for logic isolation.
No default socket, desktop, resource download or build step is used.
"""
import argparse
import base64
from contextlib import contextmanager, suppress
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time
import zipfile

try:
    from .test_agent_session_mod import Run, check_backend, controller_base, lab, rendered_options, require, save
except ImportError:
    from test_agent_session_mod import Run, check_backend, controller_base, lab, rendered_options, require, save


def read_reply(owner, timeout):
    # Both supervisors remain live after a reply. Bound a hung readline even
    # on Windows, where select() cannot watch a subprocess pipe.
    timer = threading.Timer(timeout, owner.kill)
    timer.start()
    try:
        line = owner.stdout.readline()
        if not line:
            raise RuntimeError(f'supervisor closed stdout, status {owner.poll()}')
        return json.loads(line)
    finally:
        timer.cancel()


def lose_owner(owner, pid):
    # Terminate only our supervisor. Waiting on the child tests the actual
    # lifetime guarantee, even if a dead owner's endpoint file is left behind.
    if os.name == 'nt':
        import _winapi
        handle = _winapi.OpenProcess(_winapi.SYNCHRONIZE, False, pid)
        try:
            owner.kill()
            owner.wait(timeout=10)
            status = _winapi.WaitForSingleObject(handle, 60000)
            require(status == _winapi.WAIT_OBJECT_0, f'orphaned game {pid}')
        finally:
            _winapi.CloseHandle(handle)
    else:
        owner.kill()
        owner.wait(timeout=10)
        until = time.monotonic() + 60
        while True:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            # A container without a reaping init can retain a dead PID.
            status = Path(f'/proc/{pid}/status')
            try:
                if 'State:\tZ' in status.read_text(encoding='utf-8', errors='replace'):
                    return
            except FileNotFoundError:
                pass
            require(time.monotonic() < until, f'orphaned game {pid}')
            time.sleep(0.1)


class Mcp:
    def __init__(self, process):
        self.process = process
        self.seq = 0
        hello = self.rpc('initialize', {
            'protocolVersion': '2025-06-18', 'capabilities': {},
            'clientInfo': {'name': 'agent-session-test', 'version': '1'},
        })
        # Older servers can ignore unknown flags. Never call their launch tool.
        require(hello['serverInfo']['name'] == 'horizon-ctl-isolated', 'unsafe MCP server')
        self.rpc('notifications/initialized', {}, notify=True)
        tools = self.rpc('tools/list', {})['tools']
        launch = next(t for t in tools if t['name'] == 'launch')
        require('mode' in launch['inputSchema']['properties'], 'missing isolated launch')
        self.disconnected()

    def rpc(self, method, params, notify=False, timeout=90):
        request = dict(jsonrpc='2.0', method=method, params=params)
        if not notify:
            self.seq += 1
            request['id'] = self.seq
        self.process.stdin.write(json.dumps(request) + '\n')
        self.process.stdin.flush()
        if not notify:
            reply = read_reply(self.process, timeout)
            require(reply.get('id') == self.seq and 'result' in reply,
                    f'{method}: {reply.get("error")}')
            return reply['result']

    def call(self, name, *, error=False, png=None, **arguments):
        result = self.rpc('tools/call', dict(name=name, arguments=arguments),
                          timeout=420 if name == 'launch' else 90)
        content = result['content']
        # Some tools append an untrusted-data warning after the JSON.
        reply = json.loads(next(item['text'] for item in content if item['type'] == 'text'))
        require(result.get('isError', False) == error, f'MCP {name}: {reply}')
        if not error and name in ('observe', 'hello', 'status'):
            require(result.get('structuredContent') == reply, f'bad structured MCP {name} reply')
        if png:
            image = next(item for item in content if item['type'] == 'image')
            require(image['mimeType'] == 'image/png', 'wrong MCP screenshot type')
            png.write_bytes(base64.b64decode(image['data'], validate=True))
        return reply

    def disconnected(self):
        reply = self.call('state', error=True)
        require(reply.get('kind') == 'connection' and 'no isolated client' in reply['error'],
                f'MCP resolved a client it does not own: {reply}')


class RenderedProbe(Run):
    """Reuse the CLI fixture's widget, pixel and server assertions over MCP."""
    def __init__(self, mcp, suite):
        self.mcp, self.suite = mcp, suite
        self.out = suite.out
        self.run_id = None
        self.sessions = set()

    @contextmanager
    def session(self, name, disabled=False):
        print(f'Starting MCP {name}', flush=True)
        args = self.suite.launch_args('rendered')
        if self.run_id:
            args['resume'] = self.run_id
        else:
            args['keep'] = True
        info = self.mcp.call('launch', error=disabled, **args)
        if disabled:
            require(info.get('kind') == 'mod' and 'agentprobe' in info['error'],
                    f'wrong reason for disabled mod refusal: {info}')
            self.mcp.disconnected()
            save(self.out / 'disabled.json', info)
            yield
            return

        try:
            root = self.suite.verify(f'mcp-{name}', info, self.mcp.call('hello'),
                                     'rendered', retained=True)
            require(not self.run_id or info['run_id'] == self.run_id, 'wrong save on resume')
            require(info['session_id'] not in self.sessions, 'stale session on resume')
            self.sessions.add(info['session_id'])
            self.run_id = info['run_id']
            self.home = root / 'game'
            self.mcp.call('viewport', width=960, height=540)
            self.mcp.call('stats', reset=True)
            yield
            save(self.out / f'{name}-stats.json', self.mcp.call('stats'))
            require(not self.mcp.call('input_log', origin='user')['events'], 'physical input')
            capture = self.mcp.call('observe', fields='render,events,mods')
            save(self.out / f'{name}-rendered.json', capture)
            if self.suite.backend:
                check_backend(capture, self.suite.backend)
            require(capture['frame'] > 0 and
                    capture['data']['render']['renderer']['size'] == [960, 540],
                    'renderer did not adopt the requested dimensions')
        finally:
            self.mcp.call('quit')
            self.mcp.disconnected()

    def command(self, name, *args):
        if name == 'screenshot':
            options = {'after-input': int(args[1])} if args[0] == '--after-input' else {}
            return self.mcp.call(name, png=args[-1], **options)
        if name == 'wait':
            return self.mcp.call(name, ticks=int(args[0]))
        if name == 'wait-for':
            return self.mcp.call('wait_for', condition=args[0], value=args[1], timeout=int(args[3]))
        if name == 'click':
            # An expired generation must not consume the mod's first-click cancellation.
            current = self.mcp.call('ui')['frame']
            stale = self.mcp.call(name, error=True, id=args[0], **{'if-frame': current - 1})
            require(stale.get('kind') == 'stale_frame', f'unguarded click: {stale}')
        params = {'ui': (), 'state': (), 'events': (), 'click': ('id',), 'command': ('command',),
                  'key': ('key', 'action')}
        return self.mcp.call(name, **dict(zip(params[name], args, strict=True)))


class Suite:
    def __init__(self, args, *, fixture_game=None, backend=None):
        self.ctl = lab.binary(args.bin_dir, 'horizon-ctl').resolve(strict=True)
        self.game = args.game or lab.binary(args.bin_dir, 'horizon-client')
        self.fixture = fixture_game or lab.binary(args.bin_dir, 'horizon-agent-session-game')
        self.backend = backend
        self.resources = args.resources.resolve(strict=True)
        if args.out:
            args.out.mkdir(parents=True, exist_ok=True)
        self.out = Path(tempfile.mkdtemp(prefix='hza-', dir=args.out)).resolve()
        print(f'Evidence: {self.out}', flush=True)
        env = lab.game_env(controller_base())
        if backend:
            env['WGPU_BACKEND'] = backend
        for key in ('HORIZON_CONTROL_SOCKET', 'DISPLAY', 'WAYLAND_DISPLAY'):
            env.pop(key, None)
        if env.get('HORIZON_HOME'):
            env['HORIZON_HOME'] = str(Path(env['HORIZON_HOME']).resolve())
        env.update(TEMP=str(self.out), TMP=str(self.out), TMPDIR=str(self.out),
                   HORIZON_CONTROL=str(self.out / 'unused-default.json'))
        self.options = dict(cwd=self.out, env=env, text=True, encoding='utf-8',
                            stdout=subprocess.PIPE,
                            creationflags=subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0)
        # Reject a legacy ctl before it can forward "session" to a default game.
        require('--mode' in self.run('help', 'session').stdout, 'ctl has no session modes')
        self.run('mcp', '--isolate', exit_code=2)

    @contextmanager
    def owner(self, name, *words):
        with (self.out / f'{name}.stderr').open('w', encoding='utf-8') as stderr:
            child = subprocess.Popen([self.ctl, *words], **self.options, stderr=stderr,
                                     stdin=subprocess.PIPE if words[0] == 'mcp' else subprocess.DEVNULL)
            try:
                yield child
            finally:
                if child.stdin:
                    with suppress(BrokenPipeError):
                        child.stdin.close()
                if child.poll() is None:
                    if words[0] == 'mcp':
                        try:
                            child.wait(timeout=60)  # EOF asks MCP to save and quit.
                        except subprocess.TimeoutExpired:
                            pass
                    if child.poll() is None:
                        child.kill()
                        child.wait(timeout=10)
                child.stdout.close()

    def run(self, *words, exit_code=0, env=None, timeout=90):
        options = self.options if env is None else dict(self.options, env=env)
        result = subprocess.run([self.ctl, *words], **options, timeout=timeout,
                                stdin=subprocess.DEVNULL, stderr=subprocess.PIPE)
        require(result.returncode == exit_code,
                f'{words}: status {result.returncode}, {result.stdout} {result.stderr}')
        return result

    def command(self, *words, exit_code=0, timeout=90):
        reply = self.run('--socket', self.socket, *words, exit_code=exit_code, timeout=timeout)
        return json.loads(reply.stdout)

    def start(self, mode='logic'):
        return ['session', '--mode', mode, '--game', self.game.resolve(strict=True),
                '--resources', self.resources, '--world', 'Lab', '--creative',
                '--seed', '42', '--render-distance', '4']

    def no_ai(self):
        print('Checking No AI refusal', flush=True)
        blocked = self.out / 'blocked'
        blocked.mkdir()
        (blocked / 'horizon-extras.txt').write_text('noAi:true\n', encoding='utf-8')
        env = dict(self.options['env'], HORIZON_HOME=str(blocked))
        cli = self.run(*self.start(), exit_code=4, env=env)
        require(json.loads(cli.stdout)['kind'] == 'denied', 'session ignored No AI')
        mcp = self.run('mcp', '--isolated', exit_code=4, env=env)
        require('AI features are off' in mcp.stderr and not mcp.stdout, 'MCP ignored No AI')

    def failures(self):
        print('Checking startup failures, opt-out during play and child loss', flush=True)
        missing = self.out / 'no-resources'
        self.run('session', '--game', self.game.resolve(strict=True), '--resources', missing,
                 exit_code=2)
        home = self.out / 'revocation'
        home.mkdir()
        marker = home / 'sentinel'
        marker.write_bytes(b'untouched')
        # Set only this test controller's original home. A launch may not
        # consume its options or put a player, cache or save beside this file.
        previous = self.options['env']
        self.options['env'] = dict(previous, HORIZON_HOME=str(home))
        try:
            with self.owner('revoke', *self.start()) as owner:
                info = read_reply(owner, 420)
                require(info.get('ok'), f'revocation setup failed: {info}')
                self.socket = info['socket']
                self.command('key', 'w', 'down')
                (home / 'horizon-extras.txt').write_text('noAi:true\n', encoding='utf-8')
                require(owner.wait(timeout=90) in (0, 4), 'revocation did not close the game')
                require({p.name for p in home.iterdir()} == {'sentinel', 'horizon-extras.txt'}
                        and marker.read_bytes() == b'untouched', 'original home modified')
        finally:
            self.options['env'] = previous
        self.run('--socket', self.socket, 'state', exit_code=3)

        with self.owner('lost-client', 'mcp', '--isolated') as owner:
            mcp = Mcp(owner)
            info, root = self.launch(mcp, 'logic')
            mcp.call('key', key='w', action='down')
            # Terminate just this verified disposable child after an acknowledged input.
            if os.name == 'nt':
                import _winapi
                process_terminate = 0x0001
                handle = _winapi.OpenProcess(_winapi.SYNCHRONIZE | process_terminate,
                                             False, info['pid'])
                try:
                    _winapi.TerminateProcess(handle, 23)
                    require(_winapi.WaitForSingleObject(handle, 30000) == _winapi.WAIT_OBJECT_0,
                            'test process still running')
                finally:
                    _winapi.CloseHandle(handle)
            else:
                import signal
                os.kill(info['pid'], signal.SIGKILL)
            failure = mcp.call('state', error=True)
            if not failure.get('session_ended'):
                failure = mcp.call('state', error=True)
            require(failure.get('session_ended') and failure.get('evidence'), f'loss: {failure}')
            report = Path(failure['evidence']).resolve(strict=True)
            require(report.parent == root and str(self.out) not in report.read_text(encoding='utf-8'),
                    'failure evidence contains private paths')
            mcp.disconnected()
            replacement, replacement_root = self.launch(mcp, 'logic')
            require(replacement['session_id'] != info['session_id'], 'stale session reused')
            mcp.call('quit')
            require(not replacement_root.exists(), 'clean exit retained MCP scratch files')

    def verify(self, name, info, hello, mode, retained=False):
        require(info.get('ok') and info['retained'] == retained, f'{name} failed: {info}')
        home = Path(info['home']).resolve(strict=True)
        require(home.parent.parent == self.out and home.parent.name == 'hz-' + info['run_id']
                and home.name == 'game', f'non-private home: {home}')
        require(Path(info['socket']).parent.resolve(strict=True) == home.parent,
                'endpoint outside the private run')
        require(info['session_id'] == hello['session_id'] and info['mode'] == hello['mode'] == mode,
                'wrong session or mode')
        caps = hello['capabilities']
        require(info['capabilities'] == caps, 'launch returned stale capabilities')
        for key in ('window', 'audio_output', 'physical_input', 'system_clipboard'):
            require(caps[key] is False, f'unexpected {key}')
        for key in ('render', 'screenshot', 'viewport', 'ui'):
            require(caps[key] == (mode == 'rendered'), f'wrong {key} capability')
        require(caps['observe'] and caps['virtual_input'] and caps['integrated_server'],
                f'incomplete local client: {caps}')
        save(self.out / f'{name}.json', {k: info[k] for k in
                                         ('mode', 'pid', 'run_id', 'session_id', 'capabilities')})
        return home.parent

    def launch_args(self, mode, *, probe=False):
        options = {'render-distance': 4}
        game = self.game
        if probe or mode == 'rendered':
            game = self.fixture
            options['require-mod'] = 'agentprobe@1.0.0'
        return dict(game=str(game.resolve(strict=True)), mode=mode, world='Lab',
                    seed='42', creative=True, resources=str(self.resources), **options)

    def launch(self, mcp, mode, *, probe=False):
        info = mcp.call('launch', **self.launch_args(mode, probe=probe))
        root = self.verify(f'mcp-{mode}', info, mcp.call('hello'), mode)
        return info, root

    def concurrent(self, first):
        print('Checking two independent owners and abrupt owner loss', flush=True)
        with self.owner('mcp-logic', 'mcp', '--isolated') as owner:
            mcp = Mcp(owner)
            second, root = self.launch(mcp, 'logic', probe=True)
            require(not any(row['id'] == 'agentprobe' for row in first['mods']),
                    'the reference build must not contain the native fixture')
            for key in ('pid', 'session_id', 'run_id', 'socket', 'home'):
                require(second[key] != first[key], f'shared {key}')
            data = mcp.call('observe', fields='state,inventory')['data']
            require('minecraft:diamond' not in data['inventory']['counts'], 'inventory leaked')
            require(data['state']['world'] == self.command('state')['world'], 'wrong world')
            require(mcp.call('screenshot', error=True).get('kind') == 'unsupported',
                    'logic session supplied a screenshot')
            lose_owner(owner, second['pid'])
            stale = self.run('--socket', second['socket'], 'state', exit_code=3)
            require(json.loads(stale.stdout)['kind'] == 'connection', 'lost owner still reachable')
            # A killed owner cannot remove its files. Only after confirming
            # the child has exited, remove this test's verified crash folder.
            if root.exists():
                shutil.rmtree(root)
            require(self.command('hello')['session_id'] == first['session_id'], 'survivor changed')
            require(self.command('inventory')['counts']['minecraft:diamond'] == 3, 'lost inventory')

    def cancel_wait(self):
        with self.owner('pending', '--socket', self.socket, 'wait', '400') as pending:
            until = time.monotonic() + 10
            while self.command('state')['busy'] != 'wait':
                require(pending.poll() is None and time.monotonic() < until, 'wait never started')
                time.sleep(0.05)
            require(self.command('stop')['cancelled'] == 'wait', 'stop missed pending wait')
            reply = read_reply(pending, 10)
            require(reply.get('cancelled') and pending.wait(timeout=10) == 1, f'wait: {reply}')
        self.command('wait', '15')
        stopped = self.command('state')
        self.command('wait', '5')
        z = self.command('state')['player']['position'][2]
        require(stopped['busy'] is None and abs(stopped['player']['position'][2] - z) < 0.03,
                'stop left movement active')

    def observe(self, name):
        snap = self.command('observe', '--fields', 'state,inventory,blocks,server,ui,render',
                            '--radius', '3')
        data = snap['data']
        state = data['state']
        save(self.out / f'{name}.json', snap)
        require(snap['tick'] == state['ticks'] and isinstance(data['server']['tick'], int),
                'missing server tick or inconsistent client tick')
        require(data['ui']['kind'] == 'unsupported' and data['render']['renderer'] is None,
                'unexpected GUI in logic mode')
        require(state['pointer']['virtual'] and not state['pointer']['os_grabbed'],
                'logic session captured physical pointer')
        return snap

    def gameplay(self):
        # Keep the whole platform inside the spawn chunk, away from terrain.
        x, _, z = self.command('state')['player']['block_pos']
        x, z = x // 16 * 16 + 8, z // 16 * 16 + 4
        tp = f'tp @s {x + 0.5} 260 {z + 0.5} 0 0'
        self.command('command', f'fill {x-2} 259 {z-2} {x+2} 259 {z+11} minecraft:stone')
        self.command('command', f'fill {x-2} 260 {z-2} {x+2} 263 {z+11} minecraft:air')
        self.command('command', tp)
        self.command('wait', '8')
        before = self.observe('before')
        player = before['data']['state']['player']
        require(player['block_pos'] == [x, 260, z], f'failed to teleport: {player}')
        self.command('key', 'w', 'down')
        self.command('wait', '6')
        moved = self.observe('moved')
        require(moved['tick'] > before['tick'] and moved['input_seq'] > before['input_seq'],
                'no tick or input progress')
        require(moved['data']['state']['player']['position'][2] > player['position'][2] + 0.3,
                'no forward movement')
        self.cancel_wait()
        self.command('command', tp)
        target = [x, 261, z + 2]
        self.command('command', f'setblock {x} 261 {z+2} minecraft:gold_block')
        self.command('wait', '6')
        for name, present in [('placed', True), ('broken', False)]:
            if not present:
                self.command('break', *map(str, target), '--timeout', '10')
                self.command('wait', '5')
            data = self.observe(name)['data']
            for blocks in (data['blocks'], data['server']['blocks']):
                require(not blocks['missing_chunks'], 'missing test chunk')
                require(all(lo <= v <= hi for lo, v, hi in zip(blocks['from'], target, blocks['to'])),
                        'mining target outside observation')
                at = [b[3] for b in blocks['blocks'] if b[:3] == target]
                require(at == (['minecraft:gold_block'] if present else []),
                        f'{name} disagrees at {target}: {at}')
        require(not self.command('input-log', '--origin', 'user')['events'], 'physical input')
        denial = self.command('viewport', '640', '360', exit_code=1)
        require(denial.get('kind') == 'unsupported', f'logic viewport: {denial}')
        oversized = self.command('observe', '--fields', 'blocks', '--radius', '9', exit_code=1)
        require('radius' in oversized['error'], f'unbounded observation: {oversized}')

    @contextmanager
    def cli(self, name, mode, *extra):
        retained = '--keep' in extra or '--resume' in extra
        with self.owner(name, *self.start(mode), *extra) as owner:
            info = read_reply(owner, 420)
            require(info.get('ok'), f'CLI startup: {info}')
            self.socket = info['socket']
            try:
                root = self.verify(name, info, self.command('hello'), mode, retained)
                yield info
            finally:
                if owner.poll() is None:
                    self.command('quit')
                if owner.wait(timeout=90) != 0:
                    raise RuntimeError(f'CLI exit: {owner.stdout.read()}')
        if not retained:
            require(not root.exists(), 'clean exit retained CLI scratch files')

    def logic(self, concurrent):
        print('Checking CLI movement, observation, cancellation and mining', flush=True)
        with self.cli('cli', 'logic') as first:
            self.command('record-start', 'mining', '--no-world')
            self.gameplay()
            recording = self.command('record-stop')
            home = Path(first['home']).resolve()
            require(recording['inputs'] > 0 and home in Path(recording['dir']).resolve().parents,
                    'no private input recording')
            self.command('record-replay', '../outside', exit_code=1)
            self.command('repro-export', 'mining', '../outside.zip', exit_code=1)
            self.command('trace', '../agent-escape.hzperf', exit_code=1)
            self.command('trace', 'agent-timeline.hzperf')
            self.command('wait', '3')
            self.command('trace', 'stop')
            require((home / 'agent-timeline.hzperf').stat().st_size > 0, 'empty timeline')
            if concurrent:
                self.command('command', 'give @s minecraft:diamond 3')
                self.command('wait', '5')
                require(self.command('inventory')['counts']['minecraft:diamond'] == 3,
                        'missing isolation marker')
                self.concurrent(first)

    def content(self):
        print('Checking Recipe Pilot as a dev folder and a packed .hmod', flush=True)
        folder = Path(__file__).resolve().parent / 'fixtures' / 'recipes_hmod'
        package = self.out / 'recipe_pilot.hmod'
        with zipfile.ZipFile(package, 'x', zipfile.ZIP_DEFLATED) as archive:
            for path in ('horizon-mod.toml', 'data/recipe_pilot/recipe/flint_to_echo_shard.json'):
                archive.write(folder / path, path)

        previous = None
        for name, mod, count in [('folder', folder, 0), ('archive', package, 2)]:
            resume = ['--resume', previous['run_id']] if previous else ['--keep']
            # click-slot needs the layout of a rendered inventory.
            with self.cli(name, 'rendered', '--dev-mod', mod, '--require-mod',
                          'recipe_pilot@0.1.0', *resume) as info:
                if previous:
                    require(info['home'] == previous['home'] and
                            info['session_id'] != previous['session_id'], 'wrong resumed world')
                previous = info
                before = self.command('observe', '--fields', 'mods,inventory')['data']
                require(any(m['id'] == 'recipe_pilot' and m['version'] == '0.1.0'
                            and m['enabled'] and not m['code'] for m in before['mods']),
                        'content mod missing or disabled')
                self.check_craft(before['inventory']['counts'], count)
                self.command('command', 'gamemode survival')
                self.command('command', 'give @s minecraft:flint 1')
                self.command('wait', '6')
                self.command('open-inventory')
                screen = self.command('screen')
                require(screen.get('craft_size') == 2, 'expected survival inventory')
                flint = [s['slot'] for s in screen['slots']
                         if s['slot'] < 36 and s.get('item') == 'minecraft:flint']
                require(len(flint) == 1, f'expected one flint stack: {flint}')
                self.command('click-slot', str(flint[0]))
                self.command('click-slot', '100')
                self.command('wait', '8')
                result = next(s for s in self.command('screen')['slots'] if s['slot'] == 200)
                require(result.get('item') == 'minecraft:echo_shard' and result['count'] == 2,
                        f'wrong recipe result: {result}')
                self.command('screenshot', Path(info['home']) / f'{name}.png')
                self.command('click-slot', '200', 'shift')
                self.command('wait', '8')
                self.command('close')
                after = self.command('inventory')['counts']
                self.check_craft(after, count + 2)
                save(self.out / f'craft-{name}.json', dict(before=before, result=result, after=after))

    @staticmethod
    def check_craft(counts, shards):
        require(counts.get('minecraft:echo_shard', 0) == shards and not counts.get('minecraft:flint'),
                f'expected {shards} shards and no flint: {counts}')

    def rendered(self):
        from PIL import Image

        print('Checking rendered fixture over isolated MCP', flush=True)
        with self.owner('mcp-rendered', 'mcp', '--isolated') as owner:
            probe = RenderedProbe(Mcp(owner), self)
            probe.exercise()
            with Image.open(probe.home / 'incremented.png') as png:
                require(png.size == (960, 540), f'wrong viewport size: {png.size}')
        require(owner.returncode == 0, 'MCP did not exit cleanly on EOF')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-dir', type=Path, required=True)
    parser.add_argument('--resources', type=Path, required=True)
    parser.add_argument('--game', type=Path, help='override the logic and content executable')
    parser.add_argument('--out', type=Path)
    parser.add_argument('--scenario', default='all',
                        choices=['all', 'no-ai', 'logic', 'isolation', 'failures', 'content', 'rendered'])
    rendered_options(parser)
    args = parser.parse_args()
    if args.backend and args.scenario not in ('all', 'rendered'):
        parser.error('--backend needs --scenario rendered or all')
    suite = Suite(args, fixture_game=args.fixture_game, backend=args.backend)
    if args.scenario in ('all', 'no-ai'):
        suite.no_ai()
    if args.scenario in ('all', 'logic', 'isolation'):
        suite.logic(concurrent=args.scenario != 'logic')
    if args.scenario in ('all', 'failures'):
        suite.failures()
    if args.scenario in ('all', 'content'):
        suite.content()
    if args.scenario in ('all', 'rendered'):
        suite.rendered()
    print(f'PASS: {args.scenario}')


if __name__ == '__main__':
    main()
