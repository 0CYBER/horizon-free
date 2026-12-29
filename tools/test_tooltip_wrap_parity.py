#!/usr/bin/env python3
"""Compare the rows of an inventory tooltip with Tooltip.createForItem (#30908, #30971).

The Rust probe is the offscreen game. A single leading space before a word wider
than the line can leave a blank first row. Include the same word without the
space and with wrapping disabled to distinguish a break from an extra margin.
Between lore entries a wrapping space can leave the separator on its own row.
"""
import argparse
from itertools import groupby
import json
from pathlib import Path
import subprocess
import tempfile

try:
    from . import fast_bins, lab, oracle_harness, test_model_baking_parity, test_rust_parity
    from .shader_scenes.compare import read_png
except ImportError:
    import fast_bins, lab, oracle_harness, test_model_baking_parity, test_rust_parity
    from shader_scenes.compare import read_png


def vanilla(folder, cases, resources):
    lock, jars, _ = test_rust_parity.verify_artifacts()
    oracle = 'VanillaTooltipWrapOracle'
    classes, deps, _ = oracle_harness.compile_oracle(
        folder, oracle, jars, test_model_baking_parity.client_libraries(), lock['minecraft']['java_major'])
    inputs, results = folder / 'items.snbt', folder / 'rows.txt'
    inputs.write_text(''.join(json.dumps({'id': 'minecraft:stick', 'components': c}) + '\n' for c in cases))
    oracle_harness.java_run(folder, classes, deps, oracle, [resources / 'assets', inputs, results], 'vanilla')
    return [json.loads(line) for line in results.read_text().splitlines()]


def rendered_rows(image, size, cursor, has_lore):
    # Every M has two vertical strokes through its middle. Count runs of the
    # green pixels on each row. The one-line titles above lore have a 2 px gap.
    sx, sy = image.width / size[0], image.height / size[1]
    left, top = cursor[0] + 12, cursor[1] - 12
    # The entire unwrapped name fits in 192 px, with room for an italic overhang.
    scan = range(round(left * sx), round((left + 192) * sx))

    def green(x, y):
        start = (image.width * y + x) * 3
        r, g, b = image.pixels[start:start + 3]
        return g > 200 and max(r, b) < 60

    rows = []
    for line in range(4):
        gap = 2 if has_lore and line else 0
        y = round((top + 10 * line + gap + 4) * sy)
        strokes = sum(lit for lit, _ in groupby(green(x, y) for x in scan))
        if strokes % 2:
            raise AssertionError(f'Incomplete M at row {line}: {strokes} strokes')
        rows.append(strokes // 2)
    while rows and not rows[-1]:
        rows.pop()
    return rows


def horizon(folder, cases, resources, bins):
    homes = {key: folder / key for key in ('HORIZON_HOME', 'HORIZON_LAUNCHER_HOME', 'XDG_DATA_HOME', 'XDG_CONFIG_HOME')}
    for home in homes.values():
        home.mkdir()
    env = lab.game_env(**homes)
    (folder / 'options.txt').write_text('guiScale:2\ntutorialStep:none\nchatVisibility:2\n')
    socket = folder / 'ctl.sock'

    def ctl(*args):
        reply = subprocess.run([lab.binary(bins, 'horizon-ctl'), '--socket', socket, '--timeout', '600',
                                *map(str, args)], cwd=folder, env=env, text=True, capture_output=True, timeout=630)
        if reply.returncode or not reply.stdout.strip():
            raise RuntimeError(f'{args}: {reply.stderr} {reply.stdout}')
        return json.loads(reply.stdout.strip().splitlines()[-1])

    rows = []
    try:
        ctl('launch', '--game', lab.binary(bins, 'horizon-client'), '--resources', resources, '--game-dir', folder,
            '--world', 'Tooltips', '--seed', 1234, '--creative', '--offscreen', '--no-pause', '--wait',
            '--width', 1280, '--height', 720, '--render-distance', 4)
        for i, components in enumerate(cases):
            patch = ','.join(f'{key}={json.dumps(value)}' for key, value in components.items())
            ctl('command', f'item replace entity @s hotbar.{i} with minecraft:stick[{patch}]')
        ctl('command', 'gamemode survival')
        ctl('wait', 6)
        ctl('key', 'e', 'tap')
        ctl('wait', 5)
        ui = ctl('ui')
        if ui['screen'] != 'inventory':
            raise AssertionError(f'Expected the survival inventory, got {ui["screen"]}')
        for i in range(len(cases)):
            slot = next(w for w in ui['widgets'] if w['id'] == f'slot-{i}')
            if (slot.get('stack') or {}).get('item') != 'minecraft:stick':
                raise AssertionError(f'Missing tooltip item in slot {i}')
            x, y, w, h = slot['bounds']
            cursor = (x + w / 2, y + h / 2)
            ctl('scroll-at', *cursor, 0)
            ctl('wait', 3)
            path = folder / f'slot-{i}.png'
            ctl('screenshot', path)
            rows.append(rendered_rows(read_png(path), ui['gui_size'], cursor, 'minecraft:lore' in cases[i]))
    finally:
        ctl('quit')
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-dir', type=Path, help='prebuilt horizon-client and horizon-ctl')
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    args = parser.parse_args()
    if args.bin_dir is None:
        subprocess.run(fast_bins.command('horizon-client', 'horizon-ctl'), cwd=lab.ROOT, check=True)
        args.bin_dir = lab.cargo_target() / 'fast'
    cases = [{'minecraft:custom_name': {'text': prefix + 'M' * 30, 'color': '#00ff00'}}
             for prefix in ('', ' ', ' ')]
    cases[-1]['minecraft:tooltip_display'] = {'split_lines': False}
    # 28 Ms fit at 168 px. A following space takes the first message past 170.
    for count in (27, 28):
        cases.append({'minecraft:custom_name': {'text': 'M', 'color': '#00ff00'},
                      'minecraft:lore': [{'text': 'M' * count + ' ', 'color': '#00ff00'},
                                         {'text': 'M', 'color': '#00ff00'}]})
    with tempfile.TemporaryDirectory(prefix='tip-') as tmp:
        expected = vanilla(Path(tmp), cases, args.resources.resolve())
        actual = horizon(Path(tmp), cases, args.resources.resolve(), args.bin_dir.resolve())
        if actual != expected:
            raise AssertionError(f'Tooltip rows: vanilla {expected}, Horizon {actual}')
        print(f'{len(cases)} rendered item tooltips match vanilla: {actual}')


if __name__ == '__main__':
    main()
