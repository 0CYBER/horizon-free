#!/usr/bin/env python3
"""Compare the search trees' tooltip lines with the pinned vanilla client.

Vanilla builds them with ``SessionSearchTrees.getTooltipLines`` (VanillaSearchTooltipOracle):
every tooltip component through ``ChatFormatting.stripFormatting`` (the
``(?i)§[0-9A-FK-OR]`` regex), trimmed, empties dropped. Horizon builds them
with ``item_tooltip::lines`` (examples/probe/search_tooltip_fixture), which
strips the same way but does not trim or drop empties, so every case here is
trimmed and non-empty after stripping by construction.

The corpus is sticks with a custom name and lore carrying literal section
codes: valid colour/decoration/reset codes (lower and upper case) go, an
invalid code and a trailing lone ``§`` stay, in the name and in string and
component lore alike, with nested siblings mixed in.
"""
import json

try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab, oracle_harness as harness


def snbt(value):
    """A component value as SNBT: a string stays a string, an object a compound."""
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, bool):
        return '1b' if value else '0b'
    if isinstance(value, list):
        return '[' + ','.join(snbt(entry) for entry in value) + ']'
    return '{' + ','.join(key + ':' + snbt(entry) for key, entry in value.items()) + '}'


def stack(name, lore=(), hidden_lore=False):
    """SNBT of a stick with a custom name and the given lore entries."""
    components = ['"minecraft:custom_name":' + snbt(name)]
    if lore:
        components.append('"minecraft:lore":[' + ','.join(snbt(entry) for entry in lore) + ']')
    if hidden_lore:
        components.append('"minecraft:tooltip_display":{hidden_components:["minecraft:lore"]}')
    return '{id:"minecraft:stick",count:1,components:{' + ','.join(components) + '}}'


def corpus():
    return [
        # The unit-test shape: valid codes and §r go, §z and a trailing § stay.
        stack({'text': '§aRed§r Blade §z§'},
              ['§cSharp §Kedge', '§zY§', {'text': '§zY§'}]),
        # Every valid class, lower and upper case, in the name.
        stack({'text': '§0§9§a§f§A§F§k§l§m§n§o§K§L§M§N§O§r§RX'}),
        # A doubled section sign: only the second §a is a code.
        stack({'text': '§§aDouble'}),
        # Invalid codes stay (g, p, X), and so does a trailing lone §.
        stack({'text': '§g§p§X Tail§'}),
        # Nested siblings: the flattened text is stripped as one line.
        stack({'text': '§eGold', 'extra': [{'text': ' §zMix§'}]}),
        stack({'text': '§aA', 'extra': ['§bB', '§zC§']}),
        # Mid-text valid and invalid codes in a string lore line.
        stack({'text': 'Named'}, ['A§aB§zC§']),
        # A trailing § in component lore, a lone § as a whole lore line.
        stack({'text': '§bBlue'}, [{'text': 'Lore§'}, '§']),
        # Styled components without codes flatten unchanged.
        stack({'text': 'Plain', 'color': 'red'}, [{'text': 'Still plain', 'bold': True}]),
        # Hidden lore contributes no search line, the name still strips.
        stack({'text': '§aNamed'}, ['§aHidden'], hidden_lore=True),
        # No lore at all.
        stack({'text': '§cSharp §zEdge§'}),
    ]


def cases(build):
    lines = corpus()
    path = build / 'cases.txt'
    path.write_text(''.join(line + '\n' for line in lines), encoding='utf-8')
    return path, len(lines)


if __name__ == '__main__':
    harness.differential(
        'search-tooltip-parity', 'VanillaSearchTooltipOracle', 'search_tooltip_fixture', cases,
        'Search-tree tooltip lines (SessionSearchTrees.getTooltipLines): literal section codes in a '
        'custom name and in string/component lore, valid colour, decoration and reset codes in both '
        'cases stripped, invalid codes and a trailing lone section sign kept, nested siblings '
        'flattened, hidden lore omitted',
        sources=[
            lab.ROOT / 'crates/horizon-client/src/item_tooltip.rs',
            lab.ROOT / 'crates/horizon-client/src/item_tooltip/attributes.rs',
            lab.ROOT / 'crates/horizon-client/src/item_tooltip/components.rs',
            lab.ROOT / 'crates/horizon-client-input/src/clipboard.rs',
            lab.ROOT / 'crates/horizon-items/src/item_data.rs',
            lab.ROOT / 'crates/horizon-items/src/item_data/books_and_templates.rs',
            lab.ROOT / 'crates/horizon-items/src/item_data/decode.rs',
            lab.ROOT / 'crates/horizon-items/src/item_data/stack.rs',
        ],
        expected_lines=len(corpus()))
