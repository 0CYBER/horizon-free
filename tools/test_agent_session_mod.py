#!/usr/bin/env python3
"""Exercise a native mod in a rendered, windowless Horizon session.

    cargo build --profile fast -p horizon-ctl -p horizon-agent-session-game
    python tools/test_agent_session_mod.py --bin-dir target/fast --resources <prepared>

Requires Pillow. Keeps the disposable save, client logs, widget trees and PNGs
in a unique directory under --out. Never opens a user's world or a display.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager

try:
    from . import lab
except ImportError:
    import lab


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n', encoding='utf-8')


def rendered_options(parser):
    parser.add_argument('--fixture-game', type=Path,
                        help='use this matching client with agentprobe@1.0.0 installed')
    parser.add_argument('--backend', choices=('dx12', 'metal', 'vulkan', 'gl'),
                        help='force this backend and check it on every rendered launch')


def check_backend(capture, expected):
    renderer = capture['data']['render']['renderer']
    require(renderer and renderer['backend'].lower() == expected,
            f'expected {expected}, got {renderer}')
    print(f"Verified {renderer['backend']} on {renderer['gpu']}", flush=True)


def controller_base():
    # The controller reads No AI here at startup and during play. Resolve
    # logging::game_home before lab replaces XDG paths with scratch folders.
    # The supervisor clears this environment and gives the game a private home.
    env = os.environ.copy()
    if not env.get('HORIZON_HOME'):
        home = env.get('HOME') or env.get('USERPROFILE')
        data = None
        if os.name == 'nt':
            data = env.get('APPDATA')
        elif sys.platform == 'darwin':
            if home:
                data = Path(home) / 'Library/Application Support'
        else:
            data = env.get('XDG_DATA_HOME') or (Path(home) / '.local/share' if home else None)
        env['HORIZON_HOME'] = str(Path(data or tempfile.gettempdir()) / 'horizon')
    for key in ('HORIZON_LAUNCHER_HOME', 'XDG_DATA_HOME', 'XDG_CONFIG_HOME'):
        env.pop(key, None)
    return env


class Run:
    def __init__(self, args):
        self.ctl = lab.binary(args.bin_dir, 'horizon-ctl').resolve(strict=True)
        self.backend = args.backend
        game = (args.fixture_game or lab.binary(args.bin_dir, 'horizon-agent-session-game')).resolve(strict=True)
        self.start = [self.ctl, 'session', '--mode', 'rendered', '--game', game,
                      '--resources', args.resources.resolve(strict=True), '--world', 'Lab',
                      '--creative', '--seed', '42', '--render-distance', '4',
                      '--require-mod', 'agentprobe@1.0.0', '--keep']
        if args.out:
            args.out.mkdir(parents=True, exist_ok=True)
        self.out = Path(tempfile.mkdtemp(prefix='hza-', dir=args.out)).resolve()
        print(f'Evidence: {self.out}', flush=True)
        env = lab.game_env(controller_base())
        if self.backend:
            env['WGPU_BACKEND'] = self.backend
        env['HORIZON_HOME'] = str(Path(env['HORIZON_HOME']).resolve())
        for name in ('DISPLAY', 'WAYLAND_DISPLAY', 'HORIZON_CONTROL_SOCKET'):
            env.pop(name, None)
        env.update(TEMP=str(self.out), TMP=str(self.out), TMPDIR=str(self.out),
                   HORIZON_CONTROL=str(self.out / 'unused-default.json'))
        self.process = dict(cwd=self.out, env=env, text=True, encoding='utf-8',
                            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                            creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))
        help_text = subprocess.run([self.ctl, 'help', 'session'], **self.process, timeout=30,
                                   stderr=subprocess.PIPE, check=True).stdout
        require('--mode' in help_text, 'controller lacks isolated sessions')
        self.sessions = []
        self.home = None
        self.socket = None

    def command(self, *words):
        result = subprocess.run([self.ctl, '--socket', self.socket, *words],
                                **self.process, stderr=subprocess.PIPE, timeout=60)
        require(result.returncode == 0, f'{words}: {result.stdout} {result.stderr}')
        answer = json.loads(result.stdout)
        require('error' not in answer, f'{words}: {answer}')
        return answer

    def state(self):
        state = self.command('state')
        pointer = state['pointer']
        require(pointer['virtual'] and not pointer['os_grabbed'],
                f'expected a virtual pointer without OS capture: {pointer}')
        return state

    @contextmanager
    def session(self, name, disabled=False):
        print(f'Starting {name}', flush=True)
        resume = ['--resume', self.sessions[0]['run_id']] if self.sessions else []
        with (self.out / f'{name}.stderr').open('w', encoding='utf-8') as stderr:
            owner = subprocess.Popen([*self.start, *resume], **self.process, stderr=stderr)
            # The owner remains alive after the first JSON line. Bound even a
            # silent startup failure and never terminate an unrelated client.
            timer = threading.Timer(420, owner.kill)
            timer.start()
            try:
                line = owner.stdout.readline()
                timer.cancel()
                require(line, f'No session response for {name}, see {stderr.name}')
                info = json.loads(line)
                if not info.get('ok'):
                    require(disabled and info.get('kind') == 'mod' and 'agentprobe' in info['error'],
                            f'{name} startup: {info}')
                    require(owner.wait(timeout=90) != 0, 'disabled fixture returned success')
                    save(self.out / 'disabled.json', info)
                    yield
                    return
                self.socket = info['socket']
                try:
                    require(not disabled, 'disabled fixture entered gameplay')
                    home = Path(info['home']).resolve()
                    require(home.is_relative_to(self.out), 'game home outside the test directory')
                    require(not self.home or self.home == home, 'different save on resume')
                    self.home = home
                    hello = self.command('hello')
                    require(info['mode'] == 'rendered' and hello['session_id'] == info['session_id'],
                            'wrong session or mode')
                    require(all(s['session_id'] != info['session_id'] for s in self.sessions),
                            'stale session after resume')
                    require(any(m['id'] == 'agentprobe' and m['version'] == '1.0.0' and m['enabled']
                                for m in hello['mods']), 'wrong fixture or version')
                    if self.backend:
                        capture = self.command('observe', '--fields', 'render')
                        check_backend(capture, self.backend)
                        save(self.out / f'{name}-renderer.json', capture)
                    state = self.state()
                    require(state['world'] and state['player'], 'world or player not ready')
                    record = {k: info[k] for k in ('run_id', 'session_id', 'pid',
                                                   'mode', 'capabilities', 'mods')}
                    self.sessions.append(dict(record, pointer=state['pointer'], world=state['world']))
                    save(self.out / 'sessions.json', self.sessions)
                    yield
                finally:
                    if owner.poll() is None:
                        self.command('quit')
                    if owner.wait(timeout=90) != 0:
                        raise RuntimeError(f'owner failed: {owner.stdout.read()}')
            finally:
                timer.cancel()
                if owner.poll() is None:
                    owner.kill()
                    owner.wait(timeout=10)
                owner.stdout.close()

    def setting(self, key, value):
        # Write only between launches, after the owner has confirmed full exit.
        path = self.home / 'horizon-mods.txt'
        lines = path.read_text(encoding='utf-8').splitlines() if path.exists() else []
        lines = [line for line in lines if not line.startswith(key + ':')]
        path.write_text('\n'.join([*lines, f'{key}:{value}', '']), encoding='utf-8')

    def score(self, expected):
        lines = self.command('command', 'agentprobe read')['chat']
        require(lines and lines[-1] == f'agentprobe count {expected}', f'server score: {lines}')

    def open_screen(self, key):
        self.command('key', key, 'tap')
        self.command('wait-for', 'screen', 'mod', '--timeout', '15')

    def capture(self, name, expected, after=-1):
        from PIL import Image

        until = time.monotonic() + 20
        while True:
            ui = self.command('ui')
            buttons = [w for w in ui['widgets'] if w.get('enabled') and
                       w.get('label', '').split() == ['Agent', 'probe', str(expected), '+1']]
            if ui['screen'] == 'mod' and ui['frame'] > after and len(buttons) == 1:
                break
            require(time.monotonic() < until, f'{name}: expected counter {expected}, got {ui}')
            self.command('wait', '2')
        save(self.out / f'{name}.json', ui)
        self.state()
        path = self.home / f'{name}.png'
        self.command('screenshot', path)
        with Image.open(path) as png:
            require(png.format == 'PNG', f'wrong image type: {png.format}')
            image = png.convert('RGB')
        # The button paints a status line and an amber/green server lamp
        # above it. Sample the rendered result, independently of widget JSON.
        x, y, width, _ = buttons[0]['bounds']
        sx, sy = (p / g for p, g in zip(image.size, ui['gui_size']))
        r, g, _ = image.getpixel((round((x + width - 5) * sx), round((y - 20) * sy)))
        require((g - r if expected == 1 else r - g) > 25, f'{name}: wrong indicator in {path}')
        status = image.crop((round(x * sx), round((y - 24) * sy),
                             round((x + 135) * sx), round((y - 12) * sy)))
        return ui['frame'], buttons[0]['id'], status.tobytes()

    def exercise(self):
        with self.session('default-key'):
            self.open_screen('j')
            self.capture('initial', 0)
            self.score(0)

        self.setting('key.agentprobe.open', 'key.keyboard.k')
        with self.session('remapped'):
            self.command('key', 'j', 'tap')
            self.command('wait', '4')
            require(self.state()['screen'] == 'playing', 'old key still opens the mod')
            self.open_screen('k')
            frame, button, before = self.capture('remapped', 0)
            first = self.command('click', button)
            self.command('wait', '5')
            events = self.command('events')['events']
            require(any(e.get('event') == 'input-canceled' and e.get('pressed')
                        and e.get('input_seq') == first['action']['input_seq'] for e in events),
                    'missing input-canceled event for the first click')
            frame, button, canceled = self.capture('canceled', 0, frame)
            require(before != canceled, 'no cancellation notice was drawn')
            self.score(0)
            second = self.command('click', button)['action']
            self.capture('incremented', 1, frame)
            shot = self.command('screenshot', '--after-input', str(second['input_seq']),
                                self.home / 'after-input.png')
            require(shot['input_seq'] >= second['input_seq'] and shot['frame'] > second['frame'],
                    'screenshot did not follow the accepted action')
            self.score(1)

        with self.session('reloaded'):
            self.score(1)
            self.open_screen('k')
            self.capture('reloaded', 1)

        self.setting('mod.agentprobe', 'false')
        with self.session('disabled', disabled=True):
            pass
        print('PASS: remap, canceled click, server increment, rendered update, reload, disabled refusal')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-dir', type=Path, default=lab.cargo_target() / 'fast')
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    parser.add_argument('--out', type=Path)
    rendered_options(parser)
    args = parser.parse_args()
    require(importlib.util.find_spec('PIL') is not None, 'Pillow is required to verify rendered PNGs')
    Run(args).exercise()


if __name__ == '__main__':
    main()
