#!/usr/bin/env python3
"""The locator bar on a dedicated server, against vanilla's, seen by vanilla clients.

A vanilla dedicated server and Horizon's (`horizon-client --dedicated --nogui`) each serve a copy of one flat
world vanilla generated first (players appear at its spawn), with the same server.properties (offline,
creative, view distance 4) and two operators. LocatorBarClient, two
players made of vanilla's protocol code (any byte vanilla would not read is an error), joins Alice and then
Bob, who fly as creative players do (a player floating without flying falls on the server every tick), and
records every ClientboundTrackedWaypointPacket each of them receives. Bob then:

- teleports one block, three blocks, out of Alice's view, one chunk on, really far (an azimuth) and turns
  around her, and back;
- turns invisible and visible, sets and resets a custom waypoint style, joins a red team (by the console),
  has it turned blue, leaves it;
- crouches and stands up, wears a carved pumpkin and takes it off;
- turns spectator and moves, then creative again;
- watches a summoned pig track (console `attribute` override), hide under invisibility, return, untrack at
  range 0, track again, and untrack when killed;

the console turns the `locator_bar` game rule off and on, and Bob leaves. The waypoint packets each player
received in each step are compared exactly: operation, player, style, colour and the block, chunk or angle.
"""
import hashlib
import json
import os
from pathlib import Path
import platform
import queue
import shutil
import subprocess
import sys
import threading
import time

try:
    from . import fast_bins, file_lock, lab, test_rust_parity as base
    from .test_dedicated_server_parity import Server, free_port, game_time, wait_ticks
except ImportError:
    import fast_bins
    import file_lock
    import lab
    import test_rust_parity as base
    from test_dedicated_server_parity import Server, free_port, game_time, wait_ticks

NAME = 'locator-bar-parity'
PROPERTIES = {
    'server-ip': '127.0.0.1',
    'online-mode': 'false',
    'white-list': 'false',
    'level-seed': '12345',
    'level-type': 'minecraft\\:flat',
    'generate-structures': 'false',
    'gamemode': 'creative',
    'force-gamemode': 'true',
    'view-distance': '4',
    'simulation-distance': '4',
    'spawn-protection': '0',
    'max-players': '5',
    'pause-when-empty-seconds': '-1',
}
PLAYERS = ['Alice', 'Bob']

# (label, [what the console does], [what the players do]); every step then waits for its packets.
SCRIPT = [
    ('alice-joins', [], ['join Alice', 'fly Alice on', 'cmd Alice tp @s 0.5 100 0.5']),
    ('bob-joins', [], ['join Bob', 'fly Bob on', 'cmd Bob tp @s 2.5 100 0.5']),
    ('near', [], ['cmd Bob tp @s 5.5 100 0.5']),
    ('one-block', [], ['cmd Bob tp @s 6.5 100 0.5']),
    ('three-blocks', [], ['cmd Bob tp @s 9.5 100 0.5']),
    ('out-of-view', [], ['cmd Bob tp @s 100.5 100 0.5']),
    ('next-chunk', [], ['cmd Bob tp @s 116.5 100 0.5']),
    ('really-far', [], ['cmd Bob tp @s 1000.5 100 0.5']),
    ('turn-around', [], ['cmd Bob tp @s 1000.5 100 300.5']),
    ('half-degree', [], ['cmd Bob tp @s 1000.5 100 302.5']),
    ('invisible', [], ['cmd Bob effect give @s minecraft:invisibility infinite 0 true']),
    ('visible', [], ['cmd Bob effect clear @s']),
    ('back-near', [], ['cmd Bob tp @s 3.5 100 0.5']),
    ('custom-style', [], ['cmd Bob waypoint modify @s style set example:nested/flag']),
    ('default-style', [], ['cmd Bob waypoint modify @s style reset']),
    ('red-team', ['team add red', 'team modify red color red', 'team join red Bob'], []),
    ('blue-team', ['team modify red color blue'], []),
    ('no-team', ['team leave Bob'], []),
    # Crouching needs the ground: a flying player who holds shift goes down instead.
    ('landed', [], ['cmd Bob tp @s 3.5 -60 0.5', 'fly Bob off']),
    ('crouch', [], ['shift Bob on']),
    ('stand', [], ['shift Bob off']),
    ('flying-again', [], ['fly Bob on', 'cmd Bob tp @s 3.5 100 0.5']),
    ('pumpkin', [], ['cmd Bob item replace entity @s armor.head with minecraft:carved_pumpkin']),
    ('no-pumpkin', [], ['cmd Bob item replace entity @s armor.head with minecraft:air']),
    # Computed player attributes must reach the served world's waypoint manager.
    ('transmit-zero', [], ['cmd Bob attribute @s minecraft:waypoint_transmit_range base set 0']),
    ('transmit-four', [], ['cmd Bob attribute @s minecraft:waypoint_transmit_range base set 4']),
    ('outside-transmit', [], ['cmd Bob tp @s 5.5 100 0.5']),
    ('inside-transmit', [], ['cmd Bob tp @s 3.5 100 0.5']),
    ('transmit-modifier', [], ['cmd Bob attribute @s minecraft:waypoint_transmit_range modifier add horizon:range -4 add_value']),
    ('remove-transmit-modifier', [], ['cmd Bob attribute @s minecraft:waypoint_transmit_range modifier remove horizon:range']),
    ('transmit-default', [], ['cmd Bob attribute @s minecraft:waypoint_transmit_range base set 60000000']),
    ('receive-zero', [], ['cmd Alice attribute @s minecraft:waypoint_receive_range base set 0']),
    ('receive-four', [], ['cmd Alice attribute @s minecraft:waypoint_receive_range base set 4']),
    ('outside-receive', [], ['cmd Bob tp @s 5.5 100 0.5']),
    ('inside-receive', [], ['cmd Bob tp @s 3.5 100 0.5']),
    ('receive-default', [], ['cmd Alice attribute @s minecraft:waypoint_receive_range base set 60000000']),
    # Both ranges change (two commands sent back to back; they are not guaranteed to land in one server
    # tick, so this only compares the outcome. The same-tick case is the unit test
    # both_ranges_changing_in_one_tick_track_twice): vanilla's transmit and receive callbacks each track Bob.
    ('both-ranges', [], ['cmd Bob attribute @s minecraft:waypoint_transmit_range base set 59000000',
                         'cmd Bob attribute @s minecraft:waypoint_receive_range base set 59000000']),
    ('both-ranges-default', [], ['cmd Bob attribute @s minecraft:waypoint_transmit_range base set 60000000',
                                 'cmd Bob attribute @s minecraft:waypoint_receive_range base set 60000000']),
    # A player who receives nothing is still a waypoint source that changes dimension and comes back.
    ('bob-receives-nothing', [], ['cmd Bob attribute @s minecraft:waypoint_receive_range base set 0']),
    ('bob-retransmits', [], ['cmd Bob attribute @s minecraft:waypoint_transmit_range base set 50000000']),
    ('bob-to-nether', [], ['cmd Bob execute in minecraft:the_nether run tp @s 0.5 100 0.5']),
    ('bob-back', [], ['cmd Bob execute in minecraft:overworld run tp @s 3.5 100 0.5']),
    ('bob-moves', [], ['cmd Bob tp @s 5.5 100 0.5']),
    # Bob stays a non-receiver, tracked again by his transmit value, to the end: he leaves like that.
    # (A reconnect of such a Bob is not in the script: vanilla's own run of it differs between runs.)
    ('rule-off', ['gamerule locator_bar false'], []),
    ('moves-without', [], ['cmd Bob tp @s 4.5 100 0.5']),
    ('rule-on', ['gamerule locator_bar true'], []),
    ('spectator', [], ['cmd Bob gamemode spectator', 'cmd Bob tp @s 5.5 100 0.5']),
    ('creative', [], ['cmd Bob gamemode creative', 'cmd Bob tp @s 6.5 100 0.5']),
    # A mob transmitter (ServerLevel tracks every WaypointTransmitter, not only players): a NoAI pig on the
    # ground under the flying players, its type default transmit range 0. The console gives it a range,
    # invisibility (the effect's transmit modifier hides it, as it hides a player) and range 0 again, then
    # kills it. The client's transcript names an unknown uuid `uuid?` on both servers.
    ('mob-summoned', ['summon minecraft:pig 3.5 -60 0.5 {NoAI:1b}'], []),
    ('mob-transmit', ['attribute @e[type=minecraft:pig] minecraft:waypoint_transmit_range base set 200'], []),
    ('mob-invisible', ['effect give @e[type=minecraft:pig] minecraft:invisibility infinite 0 true'], []),
    ('mob-visible', ['effect clear @e[type=minecraft:pig]'], []),
    ('mob-range-zero', ['attribute @e[type=minecraft:pig] minecraft:waypoint_transmit_range base set 0'], []),
    ('mob-range-back', ['attribute @e[type=minecraft:pig] minecraft:waypoint_transmit_range base set 200'], []),
    ('mob-killed', ['kill @e[type=minecraft:pig]'], []),
    ('bob-leaves', [], ['quit Bob']),
]
STEP_TICKS = 40
# Vanilla's server moves a player who just joined on their own first ticks (a tiny step and back), which tracks
# them where they spawned; Horizon does not simulate its guests. These steps compare what the bar shows at
# their end (Bob has moved by then) rather than every packet. A player who arrives from another dimension is told
# to the others more than once by vanilla (a receiver three times, a non-receiver twice; the addPlayer and
# trackWaypoint calls of its arrival and more), Horizon's arrival once, the same as its join: `bob-back` compares
# what the bar shows too. Leaving it (`bob-to-nether`) and every packet after the arrival are exact.
SETTLING_STEPS = {'alice-joins', 'bob-joins', 'bob-back'}


def shown(lines):
    """The transcript with each settling step reduced to what each player's bar shows at its end."""
    out, state = [], {}

    def flush(step):
        for (receiver, source), rest in sorted(state.items()):
            out.append(f'{receiver} step={step} shows {source} {rest}')
        state.clear()

    current = None
    for line in lines:
        receiver, step, *packet = line.split(' ')
        step = step.removeprefix('step=')
        if current in SETTLING_STEPS and step != current:
            flush(current)
        current = step
        if step not in SETTLING_STEPS or len(packet) < 3:
            out.append(line)
        elif packet[0] == 'untrack':
            state.pop((receiver, packet[1]), None)
        else:
            state[(receiver, packet[1])] = ' '.join(packet[2:])
    if current in SETTLING_STEPS:
        flush(current)
    return out


def ops_json():
    """Both players at level 4, by their offline UUIDs."""
    import uuid as uuidlib
    entries = []
    for name in PLAYERS:
        digest = bytearray(hashlib.md5(f'OfflinePlayer:{name}'.encode()).digest())
        digest[6] = (digest[6] & 0x0F) | 0x30
        digest[8] = (digest[8] & 0x3F) | 0x80
        entries.append({'uuid': str(uuidlib.UUID(bytes=bytes(digest))), 'name': name, 'level': 4,
                        'bypassesPlayerLimit': False})
    return json.dumps(entries, indent=2)


def server_dir(directory, world=None, *, port=None):
    if directory.exists():
        shutil.rmtree(directory)
    directory.mkdir(parents=True)
    port = free_port() if port is None else port
    props = dict(PROPERTIES, **{'server-port': str(port)})
    (directory / 'server.properties').write_text(''.join(f'{k}={v}\n' for k, v in props.items()),
                                                 encoding='iso-8859-1')
    (directory / 'eula.txt').write_text('eula=true\n')
    (directory / 'ops.json').write_text(ops_json())
    if world is not None:
        shutil.copytree(world, directory / 'world')
        (directory / 'world' / 'session.lock').unlink(missing_ok=True)
    return port


class ClientOutput:
    """A script client's stdout, read by one thread from start to exit: the harness waits for an acknowledgment line
    (`synced NAME`, `dumped now`), with a deadline where it gives one, and every other line goes to the client's
    log. No second reader ever competes for the pipe, at shutdown either."""

    def __init__(self, process, log, label):
        self.lines, self.log, self.label = queue.Queue(), log, label
        threading.Thread(target=self._read, args=(process.stdout,), daemon=True).start()

    def _read(self, stream):
        for line in stream:
            self.lines.put(line)
        self.lines.put(None)

    def _next(self, deadline, what):
        """The next line, or the failure `what` once the monotonic `deadline` has passed: checked before every
        dequeue, so neither a backlog nor a client that keeps printing can carry a wait past it."""
        if deadline is None:
            return self.lines.get()
        remaining = deadline - time.monotonic()
        try:
            if remaining <= 0:
                raise queue.Empty
            return self.lines.get(timeout=remaining)
        except queue.Empty:
            raise AssertionError(f'{self.label}: {what}') from None

    def expect(self, wanted, timeout=None):
        """Waits for the line `wanted` (no newline), for at most `timeout` s if given."""
        deadline = None if timeout is None else time.monotonic() + timeout
        while (line := self._next(deadline, f'no {wanted!r} from the client in {timeout} s')) != wanted + '\n':
            if line is None:
                raise AssertionError(f'{self.label}: the client exited')
            self.log.write(line)

    def drain(self, timeout):
        """Everything the client prints until it exits, into its log."""
        deadline = time.monotonic() + timeout
        while (line := self._next(deadline, f'the client did not exit in {timeout} s')) is not None:
            self.log.write(line)


def keep_snapshot(out, snapshot):
    """Puts the transcript text `snapshot` back at `out`, and what the client wrote there since under
    `<name>-end.txt`: the compared transcript is the file the report hashes and a failure names. Returns its lines."""
    if out.exists():
        out.replace(out.with_name(f'{out.stem}-end{out.suffix}'))
    out.write_text(snapshot, encoding='utf-8')
    return snapshot.splitlines()


class Client:
    """A LocatorBarClient process driven by a script on its stdin. A step ends by the server's clock, not the wall's:
    every script line has run (`sync`), the server has ticked `ticks` more times, and each client holds what the
    server sent until then (a last `sync`). A server that stalls under load still gets all its ticks in the step,
    where a fixed sleep filed a stalled server's packets under the next step."""

    def __init__(self, command, port, out, log):
        self.log = log
        self.process = subprocess.Popen([*map(str, command), '127.0.0.1', str(port), str(out)], cwd=lab.ROOT,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                        text=True)
        # Harnesses read `process.stdout` themselves until `dump` starts a ClientOutput: from then on it is the
        # pipe's only reader, through `end`.
        self.output = None

    def tell(self, line):
        self.process.stdin.write(line + '\n')
        self.process.stdin.flush()

    def sync(self, names):
        """Every line told so far has run for these joined players, and they have received what the server sent
        before."""
        for name in names:
            self.tell(f'sync {name}')
        for name in names:
            if self.output:
                self.output.expect(f'synced {name}')
                continue
            while (line := self.process.stdout.readline()) != f'synced {name}\n':
                if not line:
                    raise AssertionError(f'the client exited (see {self.log.name})')
                self.log.write(line)

    def wait(self, server, names, ticks, *, rate=None):
        self.sync(names)
        wait_ticks(server, ticks, rate=rate)
        self.sync(names)

    def wait_join(self, server, name):
        # The join log precedes the first player tick. A teleport in that tick
        # can skip the initial waypoint, even if we wait after the teleport.
        server.wait_for(rf'{name} joined the game', timeout=120)
        self.wait(server, [name], 2)

    def act(self, server, joined, action):
        self.tell(action)
        verb, *rest = action.split()
        if verb == 'join':
            self.wait_join(server, rest[0])
            joined.append(rest[0])
        elif verb == 'quit':
            joined.remove(rest[0])

    def frozen_step(self, server, names, before, ticks):
        """Run exactly ticks after the actions. Stay frozen for the next step's reads."""
        self.sync(names)
        if game_time(server) != before:
            raise AssertionError(f'{server.log_path.name}: clock advanced during frozen actions at {before}')
        server.console(f'tick step {ticks}')
        target = before + ticks
        deadline = time.monotonic() + 60
        while (now := game_time(server, max(1, deadline - time.monotonic()))) != target:
            if now > target or time.monotonic() >= deadline:
                raise AssertionError(f'{server.log_path.name}: expected tick {target}, got {now}')
            time.sleep(0.01)
        self.sync(names)
        return target

    def dump(self, timeout):
        """Has the client write its transcript so far, within `timeout` s."""
        if self.output is None:
            self.output = ClientOutput(self.process, self.log, f'the client (see {self.log.name})')
        self.tell('dump now')
        self.output.expect('dumped now', timeout)

    def end(self):
        self.tell('end')
        if self.output is None:
            self.log.write(self.process.communicate(timeout=60)[0])
            return
        self.process.stdin.close()
        self.output.drain(60)
        self.process.wait(timeout=10)

    def kill(self):
        if self.process.poll() is None:
            self.process.kill()


TEMPLATE_WAIT_SECONDS = 60


def template_dir():
    # Keep one slot per set of properties across runs. In particular, generators
    # with and without synchronous chunk writes can run alongside each other.
    variant = hashlib.sha256(json.dumps(PROPERTIES).encode()).hexdigest()[:16]
    return lab.LOCAL / 'flat-world-template' / variant


def generate_world(server_command, build, *, share=False):
    """Where requested, make one vanilla template per parity run. A separate copy goes
    to each harness, which still starts each server on a copy of its own."""
    run = os.environ.get('PARITY_SHIM_RUN')
    # The runner gives each batch a new salt. Direct runs have none, fresh runs
    # and retries have no shim, and flake checks need independent worlds.
    if not (share and run and os.environ.get('PARITY_SHIM_REAL_PATH')) or '~' in os.environ.get('PARITY_SHIM_HARNESS', ''):
        return _generate_world(server_command, build)

    key = hashlib.sha256(json.dumps([run, list(map(str, server_command)), PROPERTIES, ops_json()]).encode()).hexdigest()
    template = template_dir()
    template.mkdir(parents=True, exist_ok=True)
    ready = template / 'ready'
    with (template / 'generate.lock').open('a') as handle:
        # A stalled generator must not consume another harness's entire timeout.
        deadline = time.monotonic() + TEMPLATE_WAIT_SECONDS
        while not file_lock.lock(handle, wait=False):
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return _generate_world(server_command, build)
            time.sleep(min(0.1, remaining))
        if not ready.exists() or ready.read_text() != key:
            # Never publish a partial world, even if killed mid-save.
            ready.unlink(missing_ok=True)
            _generate_world(server_command, template)
            ready.write_text(key)
        directory = build / 'generate'
        if directory.exists():
            shutil.rmtree(directory)
        shutil.copytree(template / 'generate', directory)
        shutil.copyfile(template / 'generate.log', build / 'generate.log')
    return directory / 'world'


def _generate_world(server_command, build):
    """The flat world both servers load, made once by vanilla: players appear at its spawn itself
    (respawn_radius 0), on the ground at 0 -60 0, and the chunks around it are saved."""
    directory = build / 'generate'
    server_dir(directory)
    server = Server(server_command, directory, 'generate')
    try:
        server.wait_for(r'Done \(')
        for command, reply in [('gamerule respawn_radius 0', 'respawn_radius'),
                               ('setworldspawn 0 -60 0', 'Set the world spawn'),
                               ('forceload add -96 -96 96 96', 'force loaded'),
                               ('save-all flush', 'Saved the game')]:
            server.console(command)
            server.wait_for(reply, timeout=120)
        server.console('forceload remove all')
    finally:
        server.stop()
    if server.process.returncode != 0:
        raise AssertionError(f'world generator exited {server.process.returncode} (see {server.log_path})')
    return directory / 'world'


def run_side(label, server_command, client_command, build, world):
    directory = build / label
    port = server_dir(directory, world)
    out = build / f'{label}.txt'
    out.unlink(missing_ok=True)
    server = Server(server_command, directory, label)
    try:
        server.wait_for(r'Done \(')
        server.console('tick rate 80')
        with (build / f'{label}-client.log').open('w') as log:
            client = Client(client_command, port, out, log)
            joined = []
            try:
                for step, console, actions in SCRIPT:
                    client.tell(f'step {step}')
                    for command in console:
                        server.console(command)
                    for action in actions:
                        client.act(server, joined, action)
                    client.wait(server, joined, STEP_TICKS)
                client.end()
            finally:
                client.kill()
    finally:
        server.stop()
    if not out.exists():
        raise AssertionError(f'{label}: the client wrote no transcript (see {build}/{label}-client.log)')
    return out.read_text(encoding='utf-8').splitlines()


def sides(name, binary=None):
    """The vanilla and Horizon dedicated servers and the LocatorBarClient that joins them, built for harness
    `name`: (lock, build directory, vanilla server, Horizon server, client) commands."""
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / name
    build.mkdir(parents=True, exist_ok=True)
    (build / 'report.json').unlink(missing_ok=True)
    oracle = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/LocatorBarClient.java'
    classes = build / 'classes'
    shutil.rmtree(classes, ignore_errors=True)
    classes.mkdir()
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none', '-nowarn', '-sourcepath',
                    lab.ROOT / 'mods/horizon/src/test/java', '-cp', dependencies, '-d', classes, oracle],
                   cwd=lab.ROOT, check=True, capture_output=True)
    if binary is None:
        subprocess.run(fast_bins.command('horizon-client'), cwd=lab.ROOT,
                       check=True, capture_output=True)
        metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1'],
                                                      cwd=lab.ROOT, text=True))
        binary = Path(metadata['target_directory']) / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    vanilla_server = ['java', '-Xmx2g', '-Duser.timezone=UTC', '-cp', dependencies, 'net.minecraft.server.Main', 'nogui']
    horizon_server = [binary, '--resources', lab.RESOURCES, '--dedicated', '--nogui']
    client = ['java', '-Xmx1g', '-cp', str(classes) + os.pathsep + dependencies, 'dev.horizonlab.parity.LocatorBarClient']
    return lock, build, vanilla_server, horizon_server, client


# How many times one_player runs vanilla's side before giving up on a run its `check` rejects.
VANILLA_ATTEMPTS = 5


def one_player(name, script, shown, check, scope, step_seconds=4.0, facts=None, *, fast=False, share=False,
               after_setup_rate=None, exact_steps=()):
    """A harness of one player, Alice: on each server she joins, then runs `script`, a list of (step, client
    actions) that each last `step_seconds` at the default 20 ticks a second. With share=True, each server gets a copy
    of the run-keyed pristine flat template. With fast=True, scripts independent of wall time share that template and
    run those same ticks at 80 ticks a second. If the first step sets its own tick rate, `after_setup_rate`
    schedules clock queries after that step without changing the server rate or the minimum tick count.
    Consecutive `exact_steps` run frozen with exactly that many ticks between actions.
    The lines `shown(transcript)` keeps must match vanilla's exactly, and
    `check(vanilla's shown lines, vanilla's transcript)` returns why vanilla's run is no proof (the script did
    not run), or None. `facts(server)`, if given, gathers diagnostics from the console while Alice is still there,
    only for the run that matters: vanilla's run `check` accepts, and Horizon's when its lines differ from vanilla's.
    They are printed with a mismatch and can never fail or change the comparison: with `facts`, what is compared is
    the transcript the client wrote just before them."""
    lock, build, vanilla_server, horizon_server, client = sides(name)
    ticks = round(step_seconds * 20)
    rate = 80 if fast else None

    def sample(server, lines, expected):
        """`facts(server)` when the transcript `lines` calls for it (see above), else None."""
        try:
            wanted = check(shown(lines), lines) is None if expected is None else shown(lines) != expected
            return facts(server) if wanted else None
        except Exception as error:  # diagnostics never decide the outcome
            return f'diagnostics unavailable ({error!r})'[:300]

    def run(label, server_command, world, expected=None):
        directory = build / label
        port = server_dir(directory, world)
        if exact_steps:
            # Keep the harness's tick commands out of the operator's chat.
            # Player commands still reply normally, including while frozen.
            with (directory / 'server.properties').open('a', encoding='iso-8859-1') as properties:
                properties.write('broadcast-console-to-ops=false\n')
        out = build / f'{label}.txt'
        out.unlink(missing_ok=True)
        snapshot = None
        server = Server(server_command, directory, label)
        try:
            server.wait_for(r'Done \(')
            if rate:
                server.console(f'tick rate {rate}')
            with (build / f'{label}-client.log').open('w') as log:
                session = Client(client, port, out, log)
                try:
                    for line in ['players on', 'state on', 'step joins', 'join Alice']:
                        session.tell(line)
                    server.wait_for(r'Alice joined the game', timeout=120)
                    joined = ['Alice']
                    session.wait(server, joined, ticks, rate=rate)
                    frozen_at = None
                    poll_rate = rate
                    for step, actions in script:
                        if step in exact_steps and frozen_at is None:
                            server.console('tick freeze')
                            frozen_at = game_time(server)
                        elif step not in exact_steps and frozen_at is not None:
                            server.console('tick unfreeze')
                            frozen_at = None
                        session.tell(f'step {step}')
                        for action in actions:
                            session.act(server, joined, action)
                        if frozen_at is None:
                            session.wait(server, joined, ticks, rate=poll_rate)
                        else:
                            frozen_at = session.frozen_step(server, joined, frozen_at, ticks)
                        poll_rate = after_setup_rate or rate
                    if frozen_at is not None:
                        server.console('tick unfreeze')
                    if facts:
                        # What is compared is this snapshot, taken before the diagnostics: they can't change it.
                        try:
                            session.dump(10)
                            snapshot = out.read_text(encoding='utf-8')
                        except (AssertionError, OSError) as error:
                            seen[label] = f'diagnostics unavailable ({error})'
                        else:
                            seen[label] = sample(server, snapshot.splitlines(), expected)
                    session.end()
                finally:
                    session.kill()
        finally:
            server.stop()
        if snapshot is not None:
            # The diff, the failure message and the report's hash all use the snapshot, not what `end` rewrote.
            return keep_snapshot(out, snapshot)
        if not out.exists():
            raise AssertionError(f'{label}: the client wrote no transcript (see {build}/{label}-client.log)')
        return out.read_text(encoding='utf-8').splitlines()

    seen = {}
    world = generate_world(vanilla_server, build, share=share or fast)
    # Vanilla's run is the specification only when `check` accepts it. On a loaded machine a real-time step can
    # miss its moment (a bobber that lands before the armor stand is there), so a run it rejects is made again,
    # up to VANILLA_ATTEMPTS times, before Horizon's is compared with it; Horizon's run is never retried.
    for attempt in range(1, VANILLA_ATTEMPTS + 1):
        vanilla_all = run('vanilla', vanilla_server, world)
        why = check(shown(vanilla_all), vanilla_all)
        if why is None:
            break
        print(f'{name}: vanilla run {attempt} of {VANILLA_ATTEMPTS} is no proof ({why})', flush=True)
    else:
        raise AssertionError(f'{why}: the script did not run on vanilla in {VANILLA_ATTEMPTS} runs (see {build})')
    horizon_all = run('horizon', horizon_server, world, expected=shown(vanilla_all))
    errors = [l for l in vanilla_all + horizon_all if ' error ' in f' {l} ' or 'disconnected' in l]
    vanilla, horizon = shown(vanilla_all), shown(horizon_all)
    if errors or vanilla != horizon:
        import difflib
        diff = '\n'.join(difflib.unified_diff(vanilla, horizon, 'vanilla', 'horizon', n=1, lineterm=''))
        raise AssertionError(f'{len(errors)} errors, transcripts differ (see {build}/vanilla.txt and horizon.txt):\n'
                             + '\n'.join(errors[:10]) + '\n' + diff[:6000]
                             + ''.join(f'\n{side}: {seen[side]}' for side in ('vanilla', 'horizon') if seen.get(side)))
    lab.write_json(build / 'report.json', dict(
        schema=1, minecraft=lock['minecraft']['version'], platform=platform.platform(),
        java=subprocess.check_output(['java', '--version'], text=True).splitlines()[0],
        lines=len(vanilla), output_sha256=lab.digest(build / 'horizon.txt', 'sha256'), scope=scope))
    return vanilla


def main():
    lock, build, vanilla_server, horizon_server, client = sides(NAME)
    report = build / 'report.json'
    world = generate_world(vanilla_server, build, share=True)
    vanilla = run_side('vanilla', vanilla_server, client, build, world)
    horizon = run_side('horizon', horizon_server, client, build, world)
    errors = [l for l in vanilla + horizon if ' error ' in f' {l} ' or 'disconnected' in l]
    vanilla, horizon = shown(vanilla), shown(horizon)
    # Each player's packets in their order; which player's line comes first in a step doesn't matter.
    if errors or vanilla != horizon:
        import difflib
        diff = '\n'.join(difflib.unified_diff(vanilla, horizon, 'vanilla', 'horizon', n=1, lineterm=''))
        raise AssertionError(f'{len(errors)} errors, transcripts differ (see {build}/vanilla.txt and horizon.txt):\n'
                             + '\n'.join(errors[:10]) + '\n' + diff[:6000])
    if len(vanilla) < 20:
        raise AssertionError(f'only {len(vanilla)} waypoint packets: the script did not run (see {build})')
    lab.write_json(report, dict(
        schema=1, minecraft=lock['minecraft']['version'], platform=platform.platform(),
        java=subprocess.check_output(['java', '--version'], text=True).splitlines()[0],
        packets=len(vanilla), output_sha256=lab.digest(build / 'horizon.txt', 'sha256'),
        scope='Locator bar waypoints (ClientboundTrackedWaypointPacket) two vanilla-codec players receive on a '
              'dedicated server: block, chunk and azimuth connections as one moves, invisibility, team colours, '
              'crouching, a carved pumpkin, the locator_bar game rule, spectator mode and leaving, and a mob '
              'transmitter (attribute override, invisibility, range removal and being killed).'))
    print(f'locator bar: {len(vanilla)} normalized waypoint transcript entries identical (exact outside the settling steps)')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
