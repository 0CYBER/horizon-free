#!/usr/bin/env python3
"""Compare the GUI atlas a resource pack's GUI_TEXTURED shader reads with the pinned client's: the
real Stitcher and TextureAtlasSprite over random sprite sets (atlas size, every sprite's UVs, the
sprites the Stitcher leaves out), and the vertices BlitRenderState.buildVertices makes of whole and
partial sprites, in their order, bit for bit."""
import json
import random

try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab, oracle_harness as harness

MISSING = ['minecraft:missingno', 16, 16]
# Vanilla's own sprites, and the larger ones packs replace them with.
SIZES = [(9, 9), (182, 5), (182, 22), (24, 23), (200, 20), (18, 18), (16, 16), (1, 1), (100, 14), (30, 15), (200, 19),
         (182, 14), (370, 42), (759, 152)]

def blits(rng, sprites, count):
    for _ in range(count):
        n = rng.randrange(len(sprites))
        width, height = sprites[n][1:]
        if rng.random() < 0.3:  # a high-resolution sprite keeps its GUI size
            width, height = max(1, width // 2), max(1, height // 2)
        whole = rng.random() < 0.4
        x = 0 if whole else rng.randrange(width)
        y = 0 if whole else rng.randrange(height)
        w = width if whole else rng.randrange(0, width - x + 1)
        h = height if whole else rng.randrange(0, height - y + 1)
        yield [n, width, height, x, y, rng.randrange(-50, 2000), rng.randrange(-50, 1200), w, h]

def case(rng, sprites, limit=16384, count=8):
    sprites = [MISSING, *sprites]
    rng.shuffle(sprites)
    return dict(max=limit, sprites=sprites, blits=list(blits(rng, sprites, count)))

def cases(rng):
    yield case(rng, [])
    yield case(rng, [['minecraft:hud/hotbar', 8, 2]])
    yield case(rng, [['minecraft:a', 30, 15], ['minecraft:b', 100, 14]])  # the Stitcher leaves b out
    yield case(rng, [['minecraft:a', 40, 40]], limit=32)
    # Equal sizes: the ids decide, by path and then namespace.
    yield case(rng, [[f'{ns}:{path}', 16, 16] for ns in ('minecraft', 'a', 'z') for path in ('a', 'b/a', 'b_a', 'b')])
    for _ in range(2500):
        sprites = {}
        largest = rng.choice([8, 32, 64, 300])
        for _ in range(rng.choice([1, 2, 3, 8, 25, 60])):
            name = rng.choice(['minecraft', 'minecraft', 'horizon', 'a.b-c']) + ':' + ''.join(
                rng.choice('abz019_-./') for _ in range(rng.randrange(1, 6)))
            kind = rng.random()
            if kind < 0.4:
                size = rng.choice(SIZES)
            elif kind < 0.6:
                size = (rng.choice([8, 16, 32]),) * 2
            else:
                size = (rng.randrange(1, largest + 1), rng.randrange(1, largest + 1))
            sprites[name] = [name, *size]
        yield case(rng, list(sprites.values()), rng.choice([16384, 16384, 16384, 1024, 256]))

def make_cases(build):
    rng = random.Random(0x47554941)
    path = build / 'cases.jsonl'
    count = 0
    with path.open('w') as out:
        for item in cases(rng):
            out.write(json.dumps(item, separators=(',', ':')) + '\n')
            count += 1
    return path, count

def main():
    scope = ('The actual Stitcher (mip level 0, no anisotropic filtering), SpriteLoader.getStitchedSprites, '
             'TextureAtlasSprite UVs and BlitRenderState.buildVertices from the client jar, over random sprite ids and '
             'sizes. The oracle passes buildVertices the UVs GuiGraphicsExtractor.blitSprite computes for a stretched '
             'sprite, and falls back to missingno as TextureAtlas.getSprite does. Sprite pixels, gui.scaling, tiled '
             'and nine-sliced sprites and the shader itself are outside the comparison.')
    render = lab.ROOT / 'crates/horizon-client-render/src'
    harness.differential('rust-gui-atlas-parity', 'VanillaGuiAtlasOracle', 'gui_atlas_probe', make_cases, scope,
                         sources=[render / 'hud/pack_sprites.rs', render / 'hud/pictures.rs',
                                  render / 'gfx/pack_atlas/stitch.rs'])

if __name__ == '__main__':
    main()
