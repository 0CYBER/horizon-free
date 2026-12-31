#!/usr/bin/env python3
"""Compare item tooltip display visibility with the pinned vanilla client."""
import json
try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab, oracle_harness as harness


def cases(build):
    values = [
        (False, False, False),
        (False, False, True),
        (False, True, False),
        (False, True, True),
        (True, False, False),
        (True, False, True),
        (True, True, False),
        (True, True, True),
    ]
    path = build / 'cases.txt'
    # Lowercase: Rust's bool parser takes only true/false (Java's parseBoolean ignores case).
    names = [
        'Plain name',
        {'text': '', 'extra': [
            {'text': 'Red', 'color': '#ff0000', 'italic': False},
            {'text': 'Blue', 'color': '#0000ff'}]},
        {'text': 'Gold', 'color': 'gold', 'bold': True, 'italic': False},
        [{'text': 'List ', 'bold': True}, {'text': 'tail', 'bold': False}],
    ]
    jukebox_patches = [
        {},
        {'!minecraft:jukebox_playable': {}, 'minecraft:item_name': 'Test'},
        {'minecraft:jukebox_playable': 'minecraft:cat'},
        {'minecraft:tooltip_display': {'hidden_components': ['minecraft:jukebox_playable']}},
    ]
    rows = ['\t'.join(str(value).lower() for value in row) for row in values]
    rows.extend('name\t' + json.dumps(name, ensure_ascii=False) for name in names)
    for patch in jukebox_patches:
        disc = {'id': 'minecraft:music_disc_13', 'count': 1, 'components': patch}
        rows.append('jukebox\t' + json.dumps(disc))
    # Potion modifier blocks (`PotionContents.addPotionTooltip`'s attribute
    # section): every modifier-bearing effect as custom effects, a base
    # strength potion, a base potion with a custom modifier on top, and a
    # potion whose effects add no modifiers.
    def effect(effect_id, amplifier):
        return '{id:"minecraft:%s",duration:600,amplifier:%d}' % (effect_id, amplifier)

    def potion(contents):
        return '{id:"minecraft:potion",count:1,components:{"minecraft:potion_contents":{%s}}}' % contents

    custom = ','.join([
        effect('haste', 1), effect('mining_fatigue', 0), effect('health_boost', 0),
        effect('absorption', 2), effect('unluck', 0)])
    rows.append('potion\t' + potion('custom_effects:[%s]' % custom))
    rows.append('potion\t' + potion('potion:"minecraft:strength"'))
    rows.append('potion\t' + potion('potion:"minecraft:swiftness",custom_effects:[%s]' % effect('strength', 0)))
    rows.append('potion\t' + potion('potion:"minecraft:water"'))
    path.write_text('#resources %s\n' % lab.RESOURCES + '\n'.join(rows) + '\n', encoding='utf-8')
    return path, len(rows)


if __name__ == '__main__':
    harness.differential(
        'tooltip-display-parity', 'VanillaTooltipDisplayOracle', 'tooltip_display_fixture', cases,
        'Tooltip visibility, styled custom names, jukebox song component patches and potion modifier blocks',
        sources=[
            lab.ROOT / 'crates/horizon-client/src/game/blocks/stations.rs',
            lab.ROOT / 'crates/horizon-client/src/game/blocks/stations/stack_tooltip.rs',
            lab.ROOT / 'crates/horizon-client/src/item_tooltip.rs',
            lab.ROOT / 'crates/horizon-client/src/item_tooltip/attributes.rs',
            lab.ROOT / 'crates/horizon-client/src/item_tooltip/components.rs',
            lab.ROOT / 'crates/horizon-items/src/item_data.rs',
            lab.ROOT / 'crates/horizon-items/src/item_data/books_and_templates.rs',
            lab.ROOT / 'crates/horizon-items/src/item_data/decode.rs',
            lab.ROOT / 'crates/horizon-items/src/item_data/stack.rs',
        ],
        expected_lines=20)
