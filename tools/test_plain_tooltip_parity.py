#!/usr/bin/env python3
"""Compare the layout of plain tooltips with the pinned vanilla client (#32723).

Vanilla prints the panel and the top left of each line that
``GuiGraphicsExtractor.setTooltipForNextFrame`` draws (VanillaPlainTooltipOracle): beside the
cursor, at a hovered widget and at a focused one. Horizon prints the same for ``ui::tooltip``,
``ui::tooltip_menu`` and ``ui::tooltip_focused`` (examples/probe/plain_tooltip_fixture).
"""
import itertools
import json

try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab, oracle_harness as harness

# All of them fit a GUI scale of 1.
SCREENS = [(320, 240), (427, 240), (600, 400)]
WORDS = ['Singleplayer', 'i', 'A tooltip as wide as a third of the screen', 'two words']
LINES = [[WORDS[i % len(WORDS)] for i in range(count)] for count in (1, 2, 3, 5, 12)]
LINES += [['W' * 60], ['short', 'W' * 40]]


def corpus():
    out = []
    for (width, height), lines in itertools.product(SCREENS, LINES):
        for x, y in itertools.product((0, 10, width // 2, width - 1), (0, 11, 100, height - 30, height - 1)):
            out.append(('cursor', width, height, lines, (x, y), (0, 0, 1, 1)))
        # A button, a tall widget and a one pixel one; the cursor at their edges and middle.
        for (w, h), x, y in itertools.product(((150, 20), (40, 90), (1, 1)), (5, width - 160), (0, 70, height - 92)):
            widget = (x, y, w, h)
            out.append(('focused', width, height, lines, (0, 0), widget))
            for cursor in ((x, y), (x + w // 2, y + h // 2), (x + w - 1, y + h - 1)):
                out.append(('hovered', width, height, lines, cursor, widget))
    return [json.dumps({'place': place, 'screen': [width, height], 'cursor': cursor, 'widget': widget, 'lines': lines})
            for place, width, height, lines, cursor, widget in out]


def cases(build):
    lines = corpus()
    path = build / 'cases.jsonl'
    path.write_text(''.join(line + '\n' for line in lines))
    return path, len(lines)


if __name__ == '__main__':
    harness.differential(
        'plain-tooltip-parity', 'VanillaPlainTooltipOracle', 'plain_tooltip_fixture', cases,
        'Panel and line positions of plain tooltips of 1 to 12 lines beside the cursor, at a hovered widget and at a'
        ' focused one, on three screen sizes, near every edge and too wide or too tall for the screen',
        sources=[
            lab.ROOT / 'crates/horizon-client-render/src/ui.rs',
            lab.ROOT / 'crates/horizon-client-render/src/hud/text.rs',
        ],
        expected_lines=len(corpus()))
