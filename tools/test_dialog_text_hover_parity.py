#!/usr/bin/env python3
"""Compare dialog text hover, hand-cursor and click hit-testing against vanilla 26.3.

The Java oracle (VanillaDialogTextHoverOracle) loads the same custom bitmap/space font pack
through vanilla's GlyphProviderDefinition codec, bakes glyphs into BakedSheetGlyph without a GPU,
and drives GuiGraphicsExtractor.RenderingTextCollector and ActiveTextCollector.ClickableStyleFinder.
The Rust probe (examples/probe/dialog_text_hover_probe) drives horizon_client::dialog_screen's
TextHover and line_style_at over the same pack and cases. Every case's hover target, clickable
cursor flag and click target must match byte-for-byte.
"""
import json
import os
import struct
import zlib
from pathlib import Path

try:
    from . import lab, test_rust_parity as base, oracle_harness as harness, test_model_baking_parity as baking
except ImportError:
    import lab
    import test_rust_parity as base
    import oracle_harness as harness
    import test_model_baking_parity as baking

PARITY = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity'


def write_rgba_png(path: Path, w: int, h: int):
    raw = bytearray()
    for _ in range(h):
        raw.append(0)
        raw.extend(b'\xff\xff\xff\xff' * w)

    def chunk(tag: bytes, data: bytes) -> bytes:
        return struct.pack('>I', len(data)) + tag + data + struct.pack('>I', zlib.crc32(tag + data) & 0xFFFFFFFF)

    ihdr = struct.pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', ihdr) + chunk(b'IDAT', zlib.compress(bytes(raw), 9)) + chunk(b'IEND', b''))


def build_pack(pack_dir: Path):
    font_dir = pack_dir / 'assets' / 'custom' / 'font'
    tex_dir = pack_dir / 'assets' / 'custom' / 'textures' / 'font'
    font_dir.mkdir(parents=True, exist_ok=True)
    write_rgba_png(tex_dir / 'row.png', 8, 9)
    write_rgba_png(tex_dir / 'tall.png', 8, 20)
    write_rgba_png(tex_dir / 'low.png', 8, 8)
    font_json = {
        'providers': [
            {'type': 'bitmap', 'file': 'custom:font/row.png', 'height': 9, 'ascent': 8, 'chars': ['a']},
            {'type': 'bitmap', 'file': 'custom:font/tall.png', 'height': 20, 'ascent': 8, 'chars': ['b']},
            {'type': 'bitmap', 'file': 'custom:font/low.png', 'height': 8, 'ascent': -28, 'chars': ['c']},
            {'type': 'space', 'advances': {'\uE001': -9.0, '\uE002': 9.0}},
        ]
    }
    (font_dir / 'strip.json').write_text(json.dumps(font_json) + '\n', encoding='utf-8')


def cases():
    out = []

    def add(name, lines, cursor):
        out.append({'name': name, 'lines': lines, 'cursor': list(cursor)})

    # 1. Hoverable+clickable shadowless strip covered by plain glyph via negative shift.
    overlaid_row0 = [
        '',
        {
            'text': 'a\uE001',
            'font': 'custom:strip',
            'shadow_color': 0,
            'click_event': {'action': 'custom', 'id': 'test:row0'},
            'hover_event': {'action': 'show_text', 'value': 'Row 0'},
        },
        {'text': 'a', 'font': 'custom:strip', 'shadow_color': 0},
    ]
    for y in (18, 19, 20, 24, 27, 28, 29):
        add(f'overlaid_plain_y_{y}', [{'x': 10, 'y': 20, 'component': overlaid_row0}], (14, y))
    for x in (9, 10, 14, 18, 19):
        add(f'overlaid_plain_x_{x}', [{'x': 10, 'y': 20, 'component': overlaid_row0}], (x, 24))

    # 2. Shadowed vs shadowless bottom boundary at y = 28 (row top 19, height 9 -> bottom 28 without shadow, 29 with shadow).
    shadowed_row = [
        '',
        {
            'text': 'a',
            'font': 'custom:strip',
            'click_event': {'action': 'custom', 'id': 'test:shadowed'},
            'hover_event': {'action': 'show_text', 'value': 'Shadowed'},
        },
    ]
    shadowless_row = [
        '',
        {
            'text': 'a',
            'font': 'custom:strip',
            'shadow_color': 0,
            'click_event': {'action': 'custom', 'id': 'test:shadowless'},
            'hover_event': {'action': 'show_text', 'value': 'Shadowless'},
        },
    ]
    for y in (18, 19, 27, 28, 29):
        add(f'shadowed_boundary_y_{y}', [{'x': 10, 'y': 20, 'component': shadowed_row}], (14, y))
        add(f'shadowless_boundary_y_{y}', [{'x': 10, 'y': 20, 'component': shadowless_row}], (14, y))

    # 3. Adjacent rows (y=20 and y=29): shadowless row 0 must not bleed into row 1 at y=28; shadowed rows both overlap at y=28 and row 1 wins.
    row1 = [
        '',
        {
            'text': 'a',
            'font': 'custom:strip',
            'shadow_color': 0,
            'click_event': {'action': 'custom', 'id': 'test:row1'},
            'hover_event': {'action': 'show_text', 'value': 'Row 1'},
        },
    ]
    for y in (19, 27, 28, 29, 36, 37):
        add(f'adjacent_shadowless_y_{y}', [
            {'x': 10, 'y': 20, 'component': overlaid_row0},
            {'x': 10, 'y': 29, 'component': row1},
        ], (14, y))
        add(f'adjacent_shadowed_y_{y}', [
            {'x': 10, 'y': 20, 'component': shadowed_row},
            {'x': 10, 'y': 29, 'component': row1},
        ], (14, y))

    # 4. Tall strip spanning into an empty padding line below vs another interactive line below.
    tall_row = [
        '',
        {
            'text': 'b',
            'font': 'custom:strip',
            'shadow_color': 0,
            'click_event': {'action': 'custom', 'id': 'test:tall'},
            'hover_event': {'action': 'show_text', 'value': 'Tall'},
        },
    ]
    plain_padding = ['', {'text': '\uE002', 'font': 'custom:strip'}]
    for y in (19, 24, 28, 32, 38, 39):
        add(f'tall_with_plain_padding_y_{y}', [
            {'x': 10, 'y': 20, 'component': tall_row},
            {'x': 10, 'y': 29, 'component': plain_padding},
        ], (14, y))
        add(f'tall_with_interactive_below_y_{y}', [
            {'x': 10, 'y': 20, 'component': tall_row},
            {'x': 10, 'y': 29, 'component': row1},
        ], (14, y))

    # 5. Overlapping interactive spaces (EmptyArea) and drawn glyphs: PreparedTextBuilder.visit visits drawn glyphs first, then empty areas.
    space_before_glyph = [
        '',
        {
            'text': '\uE002\uE001',
            'font': 'custom:strip',
            'click_event': {'action': 'custom', 'id': 'test:space'},
            'hover_event': {'action': 'show_text', 'value': 'Space'},
        },
        {
            'text': 'a',
            'font': 'custom:strip',
            'shadow_color': 0,
            'click_event': {'action': 'custom', 'id': 'test:glyph'},
            'hover_event': {'action': 'show_text', 'value': 'Glyph'},
        },
    ]
    glyph_before_space = [
        '',
        {
            'text': 'a\uE001',
            'font': 'custom:strip',
            'shadow_color': 0,
            'click_event': {'action': 'custom', 'id': 'test:glyph'},
            'hover_event': {'action': 'show_text', 'value': 'Glyph'},
        },
        {
            'text': '\uE002',
            'font': 'custom:strip',
            'click_event': {'action': 'custom', 'id': 'test:space'},
            'hover_event': {'action': 'show_text', 'value': 'Space'},
        },
    ]
    glyph_before_plain_space = [
        '',
        {
            'text': 'a\uE001',
            'font': 'custom:strip',
            'shadow_color': 0,
            'click_event': {'action': 'custom', 'id': 'test:glyph'},
            'hover_event': {'action': 'show_text', 'value': 'Glyph'},
        },
        {'text': '\uE002', 'font': 'custom:strip'},
    ]
    for y in (19, 20, 24, 28, 29):
        add(f'space_before_glyph_y_{y}', [{'x': 10, 'y': 20, 'component': space_before_glyph}], (14, y))
        add(f'glyph_before_space_y_{y}', [{'x': 10, 'y': 20, 'component': glyph_before_space}], (14, y))
        add(f'glyph_before_plain_space_y_{y}', [{'x': 10, 'y': 20, 'component': glyph_before_plain_space}], (14, y))

    # 6. Independent hover (show_text, show_item, show_entity) and click on overlapping glyphs.
    for kind, hover_event in [
        ('text', {'action': 'show_text', 'value': 'OnlyHover'}),
        ('item', {'action': 'show_item', 'id': 'minecraft:stone'}),
        ('entity', {'action': 'show_entity', 'id': 'minecraft:pig', 'uuid': '00000000-0000-0000-0000-000000000001'}),
    ]:
        split_comp = [
            '',
            {'text': 'a\uE001', 'font': 'custom:strip', 'shadow_color': 0, 'hover_event': hover_event},
            {'text': 'a', 'font': 'custom:strip', 'shadow_color': 0, 'click_event': {'action': 'custom', 'id': f'test:{kind}_click'}},
        ]
        add(f'split_hover_and_click_{kind}', [{'x': 10, 'y': 20, 'component': split_comp}], (14, 24))

    # 7. Glyph moved down by negative ascent (-28 -> y+35..y+43 without shadow, y+44 with shadow).
    low_shadowless = [
        '',
        {
            'text': 'c',
            'font': 'custom:strip',
            'shadow_color': 0,
            'click_event': {'action': 'custom', 'id': 'test:low'},
            'hover_event': {'action': 'show_text', 'value': 'Low'},
        },
    ]
    low_shadowed = [
        '',
        {
            'text': 'c',
            'font': 'custom:strip',
            'click_event': {'action': 'custom', 'id': 'test:low_s'},
            'hover_event': {'action': 'show_text', 'value': 'LowS'},
        },
    ]
    for y in (24, 54, 55, 62, 63, 64):
        add(f'low_ascent_shadowless_y_{y}', [{'x': 10, 'y': 20, 'component': low_shadowless}], (14, y))
        add(f'low_ascent_shadowed_y_{y}', [{'x': 10, 'y': 20, 'component': low_shadowed}], (14, y))

    # 8. Two consecutive shadowless glyphs: x=18 (inter-glyph advance gap) is inside PreparedTextBuilder.bounds,
    #    while x=27 (trailing gap after last glyph) is outside bounds.
    two_glyphs = [
        '',
        {
            'text': 'a',
            'font': 'custom:strip',
            'shadow_color': 0,
            'click_event': {'action': 'custom', 'id': 'test:first'},
            'hover_event': {'action': 'show_text', 'value': 'First'},
        },
        {
            'text': 'a',
            'font': 'custom:strip',
            'shadow_color': 0,
            'click_event': {'action': 'custom', 'id': 'test:second'},
            'hover_event': {'action': 'show_text', 'value': 'Second'},
        },
    ]
    for x in (9, 10, 17, 18, 19, 26, 27, 28):
        add(f'two_glyphs_gap_x_{x}', [{'x': 10, 'y': 20, 'component': two_glyphs}], (x, 24))

    # 9. Space-only interactive line has null PreparedTextBuilder.bounds and hits nothing.
    space_only = [
        '',
        {
            'text': '\uE002',
            'font': 'custom:strip',
            'click_event': {'action': 'custom', 'id': 'test:space_only'},
            'hover_event': {'action': 'show_text', 'value': 'SpaceOnly'},
        },
    ]
    add('space_only_line', [{'x': 10, 'y': 20, 'component': space_only}], (14, 24))

    return out


def main():
    lock, jars, _ = base.verify_artifacts()
    libraries = baking.client_libraries()
    build = lab.LOCAL / 'dialog-text-hover-parity'
    build.mkdir(parents=True, exist_ok=True)
    (build / 'report.json').unlink(missing_ok=True)

    sources = [
        Path(__file__).resolve(),
        PARITY / 'VanillaDialogTextHoverOracle.java',
        lab.ROOT / 'crates/horizon-client/src/dialog_screen.rs',
        lab.ROOT / 'crates/horizon-client/examples/probe/dialog_text_hover_probe.rs',
    ]
    tested = base.source_hashes(sources)

    pack_dir = build / 'pack'
    build_pack(pack_dir)
    chosen = cases()
    inputs = build / 'cases.jsonl'
    inputs.write_text(''.join(json.dumps(c, ensure_ascii=False) + '\n' for c in chosen), encoding='utf-8')

    classes = build / 'classes'
    classes.mkdir(exist_ok=True)
    dependencies = os.pathsep.join(map(str, [jars['client'], *libraries]))
    harness.run_logged(
        ['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-nowarn', '-cp', dependencies,
         '-d', classes, *(PARITY / f'{n}.java' for n in ('ParityData', 'ParityFont', 'VanillaDialogTextHoverOracle'))],
        build, 'compile-java',
    )
    harness.run_logged(
        ['java', '-Xmx1G', '-Djava.awt.headless=true', '-cp', str(classes) + os.pathsep + dependencies,
         'dev.horizonlab.parity.VanillaDialogTextHoverOracle', pack_dir, inputs, build / 'vanilla.jsonl'],
        build, 'vanilla',
    )
    command = harness.build_probe(build, 'dialog_text_hover_probe')
    harness.run_logged([*command, pack_dir, inputs, build / 'rust.jsonl'], build, 'rust')

    matched = base.compare(build / 'vanilla.jsonl', build / 'rust.jsonl')
    if matched != len(chosen):
        raise AssertionError(f'Incomplete output: {matched} of {len(chosen)} lines')
    base.ensure_sources_unchanged(sources, tested)
    lab.write_json(build / 'report.json', {
        'minecraft': lab.VERSION,
        'cases': len(chosen),
        'pass': True,
        'sources_sha256': tested,
    })
    print(f'{len(chosen)}/{len(chosen)} dialog text hover parity cases match pinned vanilla 26.3')


if __name__ == '__main__':
    main()
