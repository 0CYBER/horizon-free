"""`projectile score holders`: arrows and every other projectile hold scores and join teams as `@s` and `@e`."""

GROUP = 'projectile score holders'

SPACE = 'shot_holder'
X, Y, Z = 9376, 250, 3424
PROJECTILES = ('arrow', 'spectral_arrow', 'trident', 'snowball', 'ice_ball', 'egg', 'ender_pearl', 'splash_potion',
               'lingering_potion', 'experience_bottle', 'fireball', 'small_fireball', 'dragon_fireball', 'wither_skull',
               'wind_charge', 'breeze_wind_charge', 'llama_spit', 'shulker_bullet', 'eye_of_ender', 'firework_rocket',
               'evoker_fangs')
# `/team join` without members takes the source, whatever entity it is.
OTHERS = ('marker', 'armor_stand', 'oak_boat', 'minecart', 'end_crystal', 'item_frame', 'experience_orb', 'tnt',
          'falling_block', 'item_display', 'interaction', 'area_effect_cloud', 'item', 'cow')
EXTRA = {'item': ',Item:{id:"minecraft:stick"}', 'item_frame': ',Facing:1b,Fixed:1b', 'tnt': ',fuse:600',
         'area_effect_cloud': ',Duration:600', 'falling_block': ',Time:1', 'cow': ',NoAI:1b',
         'experience_orb': ',Value:1'}


def cases(cmd, setup):
    """`Entity.getScoreboardName` is the UUID for every entity that is not a player, and `Scoreboard.entityRemoved`
    drops it once the entity is destroyed."""
    chunk = [[(X >> 4) + dx, (Z >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {X} {Z}', False), {'op': 'wait_chunks', 'chunks': chunk}, cmd('/tick freeze'),
           *setup(f'/scoreboard objectives add {SPACE} dummy', f'/team add {SPACE}')]

    def summon(n, kind, more='', y=Y):
        return cmd(f'/summon {kind} {X + 8}.5 {y} {Z + 8}.5 {{UUID:[I;{0x54a7},0,0,{n}],Tags:["{SPACE}"],'
                   f'NoGravity:1b{EXTRA.get(kind, "")}{more}}}', expect_result=1)

    for n, kind in enumerate(PROJECTILES, 1):
        uuid, one = f'{0x54a7:08x}-0000-0000-0000-{n:012x}', f'@e[type={kind},tag={SPACE}]'
        ops += [summon(n, kind),
                cmd(f'/execute as {one} run scoreboard players set @s {SPACE} 5', expect_result=5),
                cmd(f'/scoreboard players add {one} {SPACE} 2', expect_result=7),
                cmd(f'/execute as {one} if score @s {SPACE} matches 7', expect_result=1),
                cmd(f'/scoreboard players get {uuid} {SPACE}', expect_result=7),
                cmd(f'/execute if entity @e[type={kind},scores={{{SPACE}=7}}]', expect_result=1),
                cmd(f'/execute as {one} store result score @s {SPACE} run execute if entity @s'),
                cmd(f'/execute as {one} if score @s {SPACE} = @s {SPACE}', expect_result=1),
                cmd(f'/execute as {one} if predicate {{type:"minecraft:entity_scores",entity:"this",'
                    f'scores:{{{SPACE}:{{min:1}}}}}}', expect_result=1),
                cmd(f'/execute if entity @e[type={kind},team=]', expect_result=1),
                cmd(f'/execute as {one} run team join {SPACE} @s', expect_result=1),
                cmd(f'/execute if entity @e[type={kind},team={SPACE}]', expect_result=1),
                cmd(f'/team leave {one}', expect_result=1),
                cmd(f'/execute as {one} run team join {SPACE}', expect_result=1),
                cmd(f'/team list {SPACE}', expect_result=1),
                cmd(f'/kill {uuid}', expect_result=1),
                cmd(f'/scoreboard players get {uuid} {SPACE}'), cmd(f'/team list {SPACE}')]
    for n, kind in enumerate(OTHERS, 100):
        ops += [summon(n, kind), cmd(f'/execute as @e[type={kind},tag={SPACE}] run team join {SPACE}', expect_result=1),
                cmd(f'/team list {SPACE}', expect_result=1), *setup(f'/kill @e[tag={SPACE}]')]
    # One that ends by itself leaves the board too: a snowball and a pearl break on stone, an old arrow despawns.
    ops += [cmd('/tick unfreeze'), *setup(f'/setblock {X + 8} {Y - 2} {Z + 8} stone')]
    for n, kind, more in ((200, 'snowball', ',Motion:[0d,-1d,0d]'), (201, 'ender_pearl', ',Motion:[0d,-1d,0d]'),
                          (202, 'arrow', ',life:1199s,inGround:1b,inBlockState:{Name:"minecraft:stone"}'),
                          (203, 'small_fireball', ',Motion:[0d,-1d,0d]')):
        uuid = f'{0x54a7:08x}-0000-0000-0000-{n:012x}'
        ops += [summon(n, kind, more, Y - 1.02 if kind == 'arrow' else Y),
                cmd(f'/execute as @e[tag={SPACE}] run scoreboard players set @s {SPACE} 3', expect_result=3),
                cmd(f'/execute as @e[tag={SPACE}] run team join {SPACE} @s', expect_result=1),
                {'op': 'tick', 'n': 8}, cmd(f'/execute if entity @e[tag={SPACE}]'),
                cmd(f'/scoreboard players get {uuid} {SPACE}'), cmd(f'/team list {SPACE}'),
                *setup(f'/kill @e[tag={SPACE}]')]
    # A pearl that an End gateway sends to chunks that are not loaded keeps its score and its team.
    uuid = f'{0x54a7:08x}-0000-0000-0000-{300:012x}'
    ops += [cmd('/tick freeze'), summon(300, 'ender_pearl'),
            cmd(f'/scoreboard players set {uuid} {SPACE} 4', expect_result=4),
            cmd(f'/execute as {uuid} run team join {SPACE} @s', expect_result=1),
            *setup(f'/setblock {X + 8} {Y} {Z + 8} end_gateway{{exit_portal:[I;20000,{Y},20000],ExactTeleport:1b}}'),
            cmd('/tick unfreeze'), {'op': 'tick', 'n': 2},
            cmd(f'/execute positioned {X + 8} {Y} {Z + 8} if entity @e[tag={SPACE},distance=..16]'),
            cmd(f'/scoreboard players get {uuid} {SPACE}', expect_result=4),
            cmd(f'/team list {SPACE}', expect_result=1)]
    return ops + setup(f'/fill {X + 7} {Y - 3} {Z + 7} {X + 9} {Y + 1} {Z + 9} air',
                       f'/scoreboard objectives remove {SPACE}', f'/team remove {SPACE}',
                       f'/kill @e[type=item,x={X},y={Y - 8},z={Z},dx=16,dy=16,dz=16]',
                       f'/forceload remove {X} {Z}')
