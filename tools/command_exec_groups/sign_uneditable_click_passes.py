"""`sign uneditable click passes`: a click on a sign the player can't edit goes on to the held block (#20687)."""

GROUP = 'sign uneditable click passes'


def cases(cmd, setup):
    """`SignBlock.useWithoutItem` returns `PASS` when no click command ran, the sign isn't waxed and the editor
    wouldn't open (`hasEditableText` is false for a `translate` line), so `ServerPlayerGameMode.useItemOn` goes on
    to `ItemStack.useOn` and the held stone is placed on the sign's top. A waxed sign consumes the click
    (`SUCCESS_SERVER`): nothing is placed there."""
    x0, y0, z0 = 9248, 250, 2464
    line = '{translate:"block.minecraft.stone"}'
    text = f'{{messages:[{line},"","",""]}}'
    # (x, sign block entity data): both sides translated, so either side the player faces has no editable text
    signs = [(x0 + 3, f'{{front_text:{text},back_text:{text}}}'), (x0 + 6, '{is_waxed:1b}')]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': [[x0 >> 4, z0 >> 4]]},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    for x, data in signs:
        ops.append(cmd(f'/setblock {x} {y0} {z0 + 5} oak_sign[rotation=8]{data}', expect_result=1))
    ops += setup('/gamemode creative', f'/tp @s {x0 + 4.5} {y0} {z0 + 3.5} 0 0',
                 '/item replace entity @s weapon.mainhand with minecraft:stone')
    ops.append({'op': 'settle'})
    for x, _ in signs:
        ops.append({'op': 'use_block', 'pos': [x, y0, z0 + 5], 'face': 1})
        ops.append(cmd(f'/execute if block {x} {y0 + 1} {z0 + 5} stone'))
        ops.append(cmd(f'/execute if block {x} {y0} {z0 + 5} oak_sign'))
    return ops + setup('/item replace entity @s weapon.mainhand with minecraft:air', '/tp @s 8.5 230 8.5 0 0',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 + 2} {z0 + 15} air',
                       f'/forceload remove {x0} {z0}')
