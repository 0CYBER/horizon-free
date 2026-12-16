#!/usr/bin/env python3
"""Compare World Options packet payloads with the pinned vanilla codecs, and
the port box behaviour with the pinned screen: `tryParsePort` on held, free,
empty, blank, published and invalid values, and `updatePortControlsState`
toggles (a valid then invalid edit is discarded back to the opening port,
or to empty). HELD/FREE are each process's own ports, named by role."""
try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab, oracle_harness as harness


def cases(build):
    lines = [f'difficulty\t{i}' for i in range(4)] + ['lock\tfalse', 'lock\ttrue']
    for kind in ('set', 'values'):
        lines.append(kind)
        for name, values in [('keep_inventory', ['false', 'true']),
                             ('random_tick_speed', ['0', '3', '2147483647'])]:
            lines.extend(f'{kind}\t{name}\t{value}' for value in values)
    lines.extend([
        'parse\tFREE\tZERO',
        'parse\tHELD\tZERO',
        'parse\tHELD\tHELD',
        'parse\tEMPTY\tZERO',
        'parse\tBLANK\tZERO',
        'parse\t80\tZERO',
        'parse\t1023\tZERO',
        'parse\t70000\tZERO',
        'parse\tabc\tZERO',
        'toggle\t0\tZERO\ton,edit:FREE,edit:80,off,on',
        'toggle\t1\tHELD\tfocus,edit:FREE,edit:80,off,on',
        'toggle\t1\tFREE\tedit:80,off,on',
    ])
    path = build / 'cases.txt'
    path.write_text('\n'.join(lines) + '\n')
    return path, len(lines)


if __name__ == '__main__':
    harness.differential(
        'world-options-parity', 'VanillaWorldOptionsOracle', 'world_options_fixture', cases,
        'ChangeDifficulty, LockDifficulty, SetGameRule and GameRuleValues payloads, '
        'WorldOptionsScreen.tryParsePort and updatePortControlsState port cases',
        sources=[lab.ROOT / 'crates/horizon-protocol/src/packets/play.rs',
                 lab.ROOT / 'crates/horizon-client/src/game/network/lan_screen.rs',
                 lab.ROOT / 'crates/horizon-client/src/lan/mod.rs'], expected_lines=30)
