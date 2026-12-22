#!/usr/bin/env python3
"""Pinned text component codec versus mod data-pack RichText fields; no server or world."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base


def cases():
    uuid = '01234567-89ab-cdef-0123-456789abcdef'

    def player(profile):
        return {'object': 'player', 'player': profile}

    def hover(**event):
        return {'text': 'x', 'hover_event': event}

    return [(label, json.dumps(value, separators=(',', ':'))) for label, value in [
        # Forms and content kinds.
        ('string', 'a'), ('number', 1), ('empty-list', []), ('empty-object', {}),
        ('list', ['a', {'text': 'b', 'bold': True}]),
        ('translate', {'translate': 'k', 'fallback': 'f %s', 'with': ['a', 42, True, {'text': 'b', 'color': 'gold'}]}),
        ('keybind', {'keybind': 'key.jump'}),
        ('score', {'score': {'name': '@s', 'objective': 'o'}}),
        ('selector', {'selector': '@a', 'separator': {'text': ', '}}),
        ('nbt', {'nbt': 'Health', 'entity': '@s', 'interpret': True, 'separator': ' '}),
        ('nbt-storage', {'nbt': 'a', 'storage': 'x'}),
        ('atlas', {'sprite': 'block/stone'}),
        ('bad-separator', {'selector': '@s', 'nbt': 'x', 'block': '~ ~ ~', 'separator': 1}),
        ('nbt-bad-separator', {'nbt': 'a', 'entity': '@s', 'separator': 1}),
        ('selector-bad-separator', {'selector': '@s', 'separator': 1}),
        ('nbt-bad-interpret', {'nbt': 'a', 'entity': '@s', 'interpret': 'yes'}),
        ('empty-extra', {'text': 'a', 'extra': []}),
        # Styles.
        ('style', {'text': 'x', 'bold': True, 'italic': False, 'underlined': True, 'strikethrough': False,
                   'obfuscated': True, 'insertion': 'i', 'font': 'uniform'}),
        ('color-named', {'text': 'x', 'color': 'dark_red'}),
        ('color-short', {'text': 'x', 'color': '#f'}),
        ('color-long', {'text': 'x', 'color': '#1000000'}),
        ('color-unknown', {'text': 'x', 'color': 'chartreuse'}),
        ('shadow-packed', {'text': 'x', 'shadow_color': -65536}),
        ('shadow-array', {'text': 'x', 'shadow_color': [1, 0, 0.5, 1]}),
        # Events.
        ('open-url', {'text': 'x', 'click_event': {'action': 'open_url', 'url': 'https://example.com'}}),
        ('open-file', {'text': 'x', 'click_event': {'action': 'open_file', 'path': 'p'}}),
        ('change-page', {'text': 'x', 'click_event': {'action': 'change_page', 'page': 2}}),
        ('page-zero', {'text': 'x', 'click_event': {'action': 'change_page', 'page': 0}}),
        ('run-command', {'text': 'x', 'click_event': {'action': 'run_command', 'command': '/a'}}),
        ('suggest-command', {'text': 'x', 'click_event': {'action': 'suggest_command', 'command': '/a'}}),
        ('copy', {'text': 'x', 'click_event': {'action': 'copy_to_clipboard', 'value': 'v'}}),
        ('custom', {'text': 'x', 'click_event': {'action': 'custom', 'id': 'a:b', 'payload': 'p'}}),
        ('show-text', hover(action='show_text', value='t')),
        ('show-item', hover(action='show_item', id='stone', count=3)),
        ('show-entity', hover(action='show_entity', id='pig', uuid=uuid, name='n')),
        # Profiles.
        ('player-name', player('Steve')),
        ('player-id', player({'name': 'Steve', 'id': [1, 2, 3, 4]})),
        ('player-signed', player({'name': 'Steve', 'properties': [{'name': 'textures', 'value': 'v', 'signature': 's'}]})),
        ('player-map', player({'name': 'Steve', 'properties': {'textures': ['v', 'w']}})),
        ('player-long-signature', player({'name': 'Steve', 'properties': [{'name': 'n', 'value': 'v', 'signature': 's' * 1025}]})),
    ]]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--lab-root', type=Path)
    parser.add_argument('--work-dir', type=Path, default=lab.LOCAL / 'mod-rich-text-parity')
    args = parser.parse_args()
    build = args.work_dir.resolve()
    build.mkdir(parents=True, exist_ok=True)
    if args.lab_root:
        lab.LOCAL = args.lab_root.resolve()
        lab.GAME = lab.LOCAL / 'minecraft' / lab.VERSION
    lock, jars, libraries = base.verify_artifacts()
    inputs = build / 'inputs.tsv'
    inputs.write_text(''.join(f'{label}\t{value}\n' for label, value in cases()), encoding='utf-8')
    source = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaModRichTextOracle.java'
    sources = [Path(__file__), source, source.parent / 'ParityData.java', inputs, lab.ROOT / 'Cargo.lock',
               lab.ROOT / 'crates/horizon-mod-vocab/src/text/json.rs',
               lab.ROOT / 'crates/horizon-mod-vocab/src/world/datapack_registry.rs',
               lab.ROOT / 'crates/horizon-mod-vocab/examples/mod_rich_text_probe.rs']
    hashes = base.source_hashes(sources)
    report = build / 'report.json'
    report.unlink(missing_ok=True)

    def run(command, label, **kwargs):
        path = build / (label + '.log')
        with path.open('w', encoding='utf-8') as log:
            result = subprocess.run([str(c) for c in command], stdout=log, stderr=subprocess.STDOUT,
                                    timeout=600, **kwargs)
        if result.returncode:
            raise RuntimeError(f'{label} failed ({result.returncode}):\n{path.read_text(encoding="utf-8")[-12000:]}')
        return path

    classes = build / 'classes'
    classes.mkdir(exist_ok=True)
    cp = os.pathsep.join(map(str, [jars['server'], *libraries]))
    with tempfile.TemporaryDirectory(prefix='horizon-mod-rich-text-') as tmp:
        scratch = Path(tmp)
        homes = {key: scratch / key for key in ('HORIZON_HOME', 'HORIZON_LAUNCHER_HOME', 'XDG_DATA_HOME', 'XDG_CONFIG_HOME')}
        env = lab.game_env(os.environ, **homes, CARGO_BUILD_JOBS='2')
        run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-cp', cp,
             '-d', classes, source, source.parent / 'ParityData.java'], 'javac', cwd=scratch, env=env)
        expected, observed = build / 'vanilla.tsv', build / 'rust.tsv'
        expected.unlink(missing_ok=True)
        observed.unlink(missing_ok=True)
        run(['java', '-Xmx512M', '-Djava.awt.headless=true', '-Duser.home=' + tmp, '-cp',
             str(classes) + os.pathsep + cp, 'dev.horizonlab.parity.VanillaModRichTextOracle',
             inputs, expected], 'java', cwd=scratch, env=env)
        compiled = run(['cargo', 'build', '--locked', '-p', 'horizon-mod-vocab', '--example',
                        'mod_rich_text_probe', '--message-format=json'], 'compile', cwd=lab.ROOT, env=env)
        binaries = []
        for line in compiled.read_text(encoding='utf-8').splitlines():
            if line.startswith('{'):
                row = json.loads(line)
                if (row.get('reason') == 'compiler-artifact' and row.get('executable')
                        and row.get('target', {}).get('name') == 'mod_rich_text_probe'):
                    binaries.append(Path(row['executable']))
        assert len(binaries) == 1, 'expected one actual rich text probe'
        binary_hash = lab.digest(binaries[0], 'sha256')
        run([binaries[0], inputs, observed], 'rust', cwd=scratch, env=env)
        assert binary_hash == lab.digest(binaries[0], 'sha256'), 'probe changed'
    java = [line.split('\t') for line in expected.read_text(encoding='utf-8').splitlines()]
    rust = [line.split('\t') for line in observed.read_text(encoding='utf-8').splitlines()]
    assert len(java) == len(rust) == len(cases())
    assert [row[0] for row in java] == [row[0] for row in rust] == [case[0] for case in cases()]
    assert all(len(row) == 2 for row in java) and all(len(row) == 2 for row in rust)
    # Compared as parsed JSON: object key order carries no meaning.
    # A `Text` holds a primitive translation argument as its literal string.
    def plain(node):
        if isinstance(node, list):
            return [plain(item) for item in node]
        if not isinstance(node, dict):
            return node
        out = {key: plain(item) for key, item in node.items()}
        if 'with' in out:
            out['with'] = [item if isinstance(item, (str, dict, list)) else json.dumps(item) for item in out['with']]
        return out

    def value(text):
        return text if text == 'ERR' else plain(json.loads(text))

    mismatches = {a[0]: {'vanilla': a[1], 'rust': b[1]} for a, b in zip(java, rust) if value(a[1]) != value(b[1])}
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(cases=len(java), matched=len(java) - len(mismatches), mismatches=mismatches,
                                sources_sha256=hashes, server_sha256=lab.digest(jars['server'], 'sha256'),
                                rust_binary_sha256=binary_hash,
                                scope='ComponentSerialization.CODEC decode-then-encode under JsonOps: content '
                                      'kinds, styles, click and hover events and player profiles.'))
    assert not mismatches, mismatches
    print(f'{len(java)} mod rich text cases match vanilla')


if __name__ == '__main__':
    main()
