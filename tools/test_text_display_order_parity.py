#!/usr/bin/env python3
"""Compare the order the backgrounds and the faded text of several text displays are drawn in with vanilla.

They blend and write depth, so of two that overlap the nearer has to come last: RenderTypes.textPolygonOffset sorts its
quads far to near (sortOnUpload), whichever display was added first. The Java oracle submits each display through the
real TextDisplayRenderer and SubmitNodeStorage and sorts the quads of the texts phase as StagedVertexBuffer does.
Horizon runs its remote client in an isolated headless process with a memory connection, gets the same displays as
packets and builds a frame's text geometry. Each display has colours of its own: the colours of the quads, in draw
order, must be equal. Opaque text, drawn before all of it, is left out on both sides.
"""
import argparse
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
try:
    from . import fast_bins, lab, test_rust_parity as base, test_model_baking_parity as baking
    from .integration_env import run_game
except ImportError:
    import fast_bins
    import lab
    import test_rust_parity as base
    import test_model_baking_parity as baking
    from integration_env import run_game

JAVA = 'mods/horizon/src/test/java/dev/horizonlab/parity'
SOURCES = [
    'crates/horizon-client-render/src/gfx/entity_batch.rs',
    'crates/horizon-client/src/game/entities/text_display_order_fixture.rs',
    'crates/horizon-client/src/game/entities/text_displays.rs',
    'crates/horizon-client/src/text_display.rs',
    *(f'{JAVA}/{name}.java' for name in
      ('ParityData', 'ParityFont', 'VanillaVehicleContainerOracle', 'VanillaBoatRiderOracle',
       'VanillaDisplayMotionOracle', 'VanillaTextDisplayRenderOracle', 'VanillaTextDisplayOrderOracle')),
    'tools/test_text_display_order_parity.py',
]


def cases():
    """Displays in the order they are added, seen from the origin."""
    def display(position, yaw=0, scale=(4., 4., 1.), text='panel', opacity=-1, alpha=128):
        return dict(position=list(position), yaw=yaw, scale=list(scale), text=text, opacity=opacity, alpha=alpha)
    near, far = display((0., 0., 3.)), display((0., 0., 6.))
    scenes = [
        [far, near],
        [near, far],  # a panel added behind a veil that is already there
        [near, near, far, far],  # equal distances keep their order
        [display((0., 0., 4.), yaw) for yaw in (0, 32, 64, 96)],  # crossing in one place
        [display((.5 * i, 0., 5.)) for i in range(8)],  # a row of strips, added from the middle out
        [display((.5 * i, 0., 5.)) for i in reversed(range(8))],
        [display((0., 0., 3.), opacity=100), display((0., 0., 6.), opacity=100)],  # faded text sorts with them
        [display((0., 0., 3.), opacity=100, alpha=0), far],
        [display((0., -3., 1.), scale=(1., 30., 1.)), display((0., 0., 4.))],  # its centre, not its feet
    ]
    rng = random.Random(0x7E1702D)
    for _ in range(60):
        scenes.append([display([round(rng.uniform(-6, 6), 3) for _ in range(3)], rng.randint(-128, 127),
                               [round(rng.uniform(.2, 8), 3), round(rng.uniform(.2, 8), 3), 1.],
                               rng.choice(('a', 'panel', 'two words')), rng.choice((-1, -1, 60, 120)),
                               rng.choice((1, 64, 128, 254)))
                       for _ in range(rng.randint(2, 12))])
    out = []
    for i, scene in enumerate(scenes):
        displays = []
        for n, one in enumerate(scene, 1):
            one = dict(one)
            alpha = one.pop('alpha')
            color = n << 16 | n * 7 << 8
            background = alpha << 24 | color | 1 if alpha else 0
            displays.append(dict(one, color=color | 2, background=background - (1 << 32) * (background >> 31)))
        out.append(dict(name=f'scene-{i}', displays=displays))
    return out


def compare_outputs(inputs, native, rust):
    """The scenes that differ: the input, vanilla's order and Horizon's."""
    assert [row['name'] for row in inputs] == [row['name'] for row in native] == [row['name'] for row in rust]
    return [(case, n['colors'], r['colors']) for case, n, r in zip(inputs, native, rust) if n['colors'] != r['colors']]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, help='use an already built client')
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    parser.add_argument('--java-only', action='store_true')
    args = parser.parse_args()
    lock, jars, _ = base.verify_artifacts()
    work = lab.LOCAL / 'text-display-order-parity'
    work.mkdir(parents=True, exist_ok=True)
    report = work / 'report.json'
    for output in (report, work / 'vanilla.json', work / 'rust.json'):
        output.unlink(missing_ok=True)
    hashes = {name: lab.digest(lab.ROOT / name, 'sha256') for name in SOURCES}
    inputs = cases()
    lab.write_json(work / 'inputs.json', inputs)
    classes = work / 'classes'
    classes.mkdir(exist_ok=True)
    dependencies = os.pathsep.join(map(str, [jars['client'], *baking.client_libraries()]))

    def run(command, name):
        with (work / f'{name}.log').open('w', encoding='utf-8') as log:
            result = subprocess.run(list(map(str, command)), cwd=lab.ROOT, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=1800)
        if result.returncode:
            raise RuntimeError(f'{name} failed: {(work / f"{name}.log").read_text(encoding="utf-8")[-4000:]}')
    run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-nowarn',
         '-sourcepath', lab.ROOT / 'mods/horizon/src/test/java', '-cp', dependencies, '-d', classes,
         *(lab.ROOT / name for name in SOURCES if name.endswith('.java'))], 'compile-java')
    run(['java', '-cp', str(classes) + os.pathsep + dependencies,
         'dev.horizonlab.parity.VanillaTextDisplayOrderOracle', work / 'inputs.json', work / 'vanilla.json'], 'vanilla')
    native = json.loads((work / 'vanilla.json').read_text(encoding='utf-8'))
    if args.java_only:
        print(f'actual Java text displays: {len(native)} scenes')
        return
    binary = args.binary
    if binary is None:
        run(fast_bins.command('horizon-client'), 'compile-rust')
        binary = lab.cargo_target() / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    with tempfile.TemporaryDirectory(prefix='hz-text-display-order-') as scratch:
        with (work / 'rust.log').open('w', encoding='utf-8') as log:
            try:
                run_game([str(binary.resolve()), '--headless', '--resources', str(args.resources.resolve()),
                          '--game-dir', scratch], cwd=scratch,
                         env=lab.game_env(HORIZON_TEXT_DISPLAY_ORDER_FIXTURE=str(work),
                                          HORIZON_API_DISCOVERY='http://127.0.0.1:9'),
                         stdout=log, stderr=subprocess.STDOUT, check=True, timeout=180)
            except subprocess.CalledProcessError:
                log.flush()
                print((work / 'rust.log').read_text(encoding='utf-8', errors='replace')[-4000:])
                raise
    rust = json.loads((work / 'rust.json').read_text(encoding='utf-8'))
    errors = compare_outputs(inputs, native, rust)
    if errors:
        first = '\n'.join(str(error) for error in errors[:3])
        raise AssertionError(f'{len(errors)} of {len(inputs)} scenes differ from vanilla '
                             f'(input, vanilla, Horizon):\n{first}')
    assert hashes == {name: lab.digest(lab.ROOT / name, 'sha256') for name in SOURCES}, 'sources changed during validation'
    lab.write_json(report, dict(minecraft=lock['minecraft']['version'], scenes=len(inputs),
                                output_sha256=lab.digest(work / 'rust.json', 'sha256'),
                                source_hashes=hashes, scope=__doc__))
    print(f'text display order: {len(inputs)} scenes match vanilla')


if __name__ == '__main__':
    main()
