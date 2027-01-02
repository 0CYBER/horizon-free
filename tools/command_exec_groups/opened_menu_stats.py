"""`opened menu stats`: the statistic that each block with a menu counts when a player opens it."""

GROUP = 'opened menu stats'

BLOCKS = {
    'crafting_table': 'interact_with_crafting_table',
    'furnace': 'interact_with_furnace',
    'blast_furnace': 'interact_with_blast_furnace',
    'smoker': 'interact_with_smoker',
    'brewing_stand': 'interact_with_brewingstand',
    'chest': 'open_chest',
    'trapped_chest': 'trigger_trapped_chest',
    'ender_chest': 'open_enderchest',
    'barrel': 'open_barrel',
    'shulker_box': 'open_shulker_box',
    'hopper': 'inspect_hopper',
    'dropper': 'inspect_dropper',
    'dispenser': 'inspect_dispenser',
    'anvil': 'interact_with_anvil',
    'beacon': 'interact_with_beacon',
    'grindstone': 'interact_with_grindstone',
    'loom': 'interact_with_loom',
    'stonecutter': 'interact_with_stonecutter',
    'smithing_table': 'interact_with_smithing_table',
    'cartography_table': 'interact_with_cartography_table',
    # It opens the crafting grid's menu but counts nothing.
    'crafter': 'interact_with_crafting_table',
}


def cases(cmd, setup):
    """Each block's `useWithoutItem` calls `awardStat` after `openMenu`. A spectator opens the menu through
    `ServerPlayerGameMode.useItemOn` without that call, and a lock refuses the menu but not the statistic."""
    x, y, z = 8, 222, 8
    lock = '{lock:{items:"minecraft:gold_ingot"}}'
    ops = setup('/clear @s', f'/fill 4 {y - 1} 4 12 {y + 3} 12 air', f'/fill 4 {y - 1} 4 12 {y - 1} 12 stone',
                f'/tp @s {x}.5 {y} {z - 2}.5 0 0')

    def opens(block, stat, mode, times, data=''):
        out = setup(f'/gamemode {mode} @s', f'/setblock {x} {y} {z} air', f'/setblock {x} {y} {z} {block}{data}',
                    f'/scoreboard objectives add menu_stat minecraft.custom:minecraft.{stat}',
                    '/scoreboard players set @s menu_stat 0')
        for _ in range(times):
            out += [{'op': 'use_block', 'pos': [x, y, z]}, {'op': 'tick', 'n': 1}, {'op': 'close_menu'},
                    {'op': 'tick', 'n': 1}]
        counted = times if mode == 'survival' and block != 'crafter' else 0
        return out + [cmd('/scoreboard players get @s menu_stat', expect_result=counted),
                      *setup('/scoreboard objectives remove menu_stat')]

    for block, stat in BLOCKS.items():
        ops += opens(block, stat, 'survival', 2) + opens(block, stat, 'spectator', 1)
    for block in ('furnace', 'blast_furnace', 'smoker', 'brewing_stand'):
        ops += opens(block, BLOCKS[block], 'survival', 1, lock)
    return ops + setup('/gamemode creative @s', f'/fill 4 {y - 1} 4 12 {y + 3} 12 air', '/clear @s')
