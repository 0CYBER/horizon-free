#!/usr/bin/env python3
"""Arrows against item frames, through the command execution harness (tools/test_command_exec_parity.py).

Three frames hang on the west face of a stone wall: one holding a diamond, one empty, one fixed and holding a diamond.
An arrow with no owner flies east into each. Item frames are pickable (`BlockAttachedEntity.isPickable`), so
`AbstractArrow.onHitEntity` hurts them: `ItemFrame.hurtServer` gives the diamond up (`shouldDamageDropItem`), breaks
the empty frame (`BlockAttachedEntity.hurtServer`), and a fixed frame refuses the hit (`canHurtWhenFixed`), which
turns the arrow back at a fifth of its speed. Read after the arrows land: whether each frame is there, what it holds,
the items dropped beside it, and whether an arrow's box reaches into the wall behind it. That last read tells a frame
that let the arrow through (filled, empty) from one that took it; a fixed frame's deflected arrow drops right in front
of it, so its box still reaches the wall either way.

Then, on the same wall: saved-`Invulnerable` filled and empty frames (an ownerless arrow is refused; a creative
player's arrow passes `isInvulnerableToBase` and takes the item out), a pig-owned arrow against filled and empty
frames with `mobGriefing` off (the item comes out, the frame itself stays), and small primed-TNT blasts against the
invulnerable frame and an invulnerable painting (vanilla's blast kills blocklike entities without the
invulnerability refusal, ownerless or a creative player's; the fixed frame's blast is compared the same way).
Last, paintings
and frames summoned around the below-world line (`getMinY() - 64` = -128 overworld): on and above the line they stay,
below it `Entity.checkBelowWorld` discards them silently, painting height included (the 2-tall cases straddle the
line by centre, not by edge).

    test_frame_projectile_parity.py [--binary PATH] [--allow-gaps] [--reference-only]
"""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_command_exec_parity as driver  # noqa: E402
from command_exec_corpus import cmd  # noqa: E402

# name, z, frame data
FRAMES = [
    ('filled', 2, 'Item:{id:"minecraft:diamond",count:1}'),
    ('empty', 6, ''),
    ('fixed', 10, 'Fixed:1b,Item:{id:"minecraft:diamond",count:1}'),
]

# The command-exec driver's single player ("Player", the arrow-owner harness's
# UUID): its arrows and blasts are a creative player's (the setup group puts
# the player in creative), which passes `isInvulnerableToBase`.
PLAYER_UUID = '[I;-1608632253,-450807400,-1786055591,-2146546415]'
# The pig that owns the mob arrows below.
MOB_UUID = '[I;22174,0,0,7]'

# (tag, z, frame data) for the invulnerable lanes: filled at z=4, empty at z=8.
INVULN_FRAMES = [
    ('invuln', 4, 'Invulnerable:1b,Item:{id:"minecraft:diamond",count:1}'),
    ('invuln_empty', 8, 'Invulnerable:1b'),
]

# (tag, z, frame data) shot by the pig with `mobGriefing` off: filled z=12, empty z=14.
MOB_FRAMES = [
    ('mobfilled', 12, 'Item:{id:"minecraft:diamond",count:1}'),
    ('mobempty', 14, ''),
]


def ops():
    out = []

    def run(text, expected=None, record=True):
        out.append(cmd(text, record=record, expect_result=expected))

    for rule in ['spawn_mobs', 'advance_time', 'advance_weather', 'mob_griefing']:
        run(f'/gamerule {rule} false', record=False)
    run('/fill 0 209 0 15 209 15 minecraft:stone', 256)
    run('/fill 8 210 0 8 212 15 minecraft:stone', 48)
    run('/execute if loaded 7 210 6', 1)
    for name, z, data in FRAMES:
        comma = ',' if data else ''
        run(f'/summon minecraft:item_frame 7.5 210.5 {z}.5 {{Facing:4b,Tags:["f_{name}"]{comma}{data}}}', 1)
        run(f'/data get entity @e[tag=f_{name},limit=1] Item.id')
    for name, z, _ in FRAMES:
        run(f'/summon minecraft:arrow 4.5 210.5 {z}.5 {{Tags:["a_{name}"],Motion:[1.0d,0.0d,0.0d]}}', 1)
    out.append({'op': 'tick', 'n': 20})
    for name, z, _ in FRAMES:
        run(f'/execute if entity @e[type=minecraft:item_frame,tag=f_{name}]')
        run(f'/data get entity @e[tag=f_{name},limit=1] Item.id')
        near = f'x=5,y=209,z={z},dx=4,dy=4,dz=1'
        run(f'/execute if entity @e[type=minecraft:item,{near},nbt={{Item:{{id:"minecraft:diamond"}}}}]')
        run(f'/execute if entity @e[type=minecraft:item,{near},nbt={{Item:{{id:"minecraft:item_frame"}}}}]')
        # Stuck in the wall behind the frame (the frame is 7.9375 to 8): the frame let it through.
        run(f'/execute if entity @e[type=minecraft:arrow,tag=a_{name},x=7.9,y=209,z={z},dx=0.2,dy=4,dz=1]')

    def exists_read(selector, expected=None):
        # An absent entity makes `execute if` fail, reporting [False, 0], so
        # absence is pinned with `unless` expecting success 1 instead.
        if expected == 0:
            run(f'/execute unless entity {selector}', 1)
        else:
            run(f'/execute if entity {selector}', expected)

    def frame_reads(tag, z, present=None, holds_diamond=None):
        exists_read(f'@e[type=minecraft:item_frame,tag=f_{tag}]', present)
        if holds_diamond is not None:
            exists_read(
                f'@e[type=minecraft:item_frame,tag=f_{tag},nbt={{Item:{{id:"minecraft:diamond"}}}}]',
                holds_diamond)

    def drop_read(z, item, expected=None, y=209, wide=False):
        # Wide boxes for spawned items: spawn motion is random per run, and a
        # narrow box there makes the read a coin flip between engines.
        near = (f'x=0,y=208,z={z - 1},dx=15,dy=6,dz=3' if wide
                else f'x=5,y={y},z={z},dx=4,dy=4,dz=1')
        exists_read(f'@e[type=minecraft:item,{near},nbt={{Item:{{id:"minecraft:{item}"}}}}]', expected)

    def shoot(z, tag, owner=''):
        run(f'/summon minecraft:arrow 4.5 210.5 {z}.5 {{Tags:["{tag}"],Motion:[1.0d,0.0d,0.0d]{owner}}}', 1)

    # Saved-`Invulnerable` frames: an ownerless arrow is refused outright
    # (`isInvulnerableToBase`): filled keeps its diamond, empty stays, nothing drops.
    for name, z, data in INVULN_FRAMES:
        run(f'/summon minecraft:item_frame 7.5 210.5 {z}.5 {{Facing:4b,Tags:["f_{name}"],{data}}}', 1)
    for name, z, _ in INVULN_FRAMES:
        shoot(z, f'a_{name}')
    out.append({'op': 'tick', 'n': 20})
    frame_reads('invuln', 4, present=1, holds_diamond=1)
    drop_read(4, 'diamond', 0)
    drop_read(4, 'item_frame', 0)
    frame_reads('invuln_empty', 8, present=1)
    drop_read(8, 'diamond', 0)
    drop_read(8, 'item_frame', 0)

    # The same filled invulnerable frame, shot by the creative player:
    # `isInvulnerableToBase` passes for a creative player's hit, so the
    # diamond comes out and the frame stays.
    shoot(4, 'a_invuln_creative', owner=f',Owner:{PLAYER_UUID}')
    out.append({'op': 'tick', 'n': 20})
    frame_reads('invuln', 4, present=1, holds_diamond=0)
    drop_read(4, 'diamond')
    drop_read(4, 'item_frame', 0)

    # A pig's arrows with `mobGriefing` off (set above): `BlockAttachedEntity.hurtServer`
    # refuses a mob's hit that would break the frame itself, but `ItemFrame` gives
    # its item up before that check, so the filled frame empties and stays.
    # Drops back on (the setup group turned them off) so the item-out is a real drop.
    run('/gamerule entity_drops true', record=False)
    run(f'/summon minecraft:pig 2.5 210 12.5 {{UUID:{MOB_UUID},Tags:["f_owner"],NoAI:1b,NoGravity:1b}}', 1)
    for name, z, data in MOB_FRAMES:
        comma = ',' if data else ''
        run(f'/summon minecraft:item_frame 7.5 210.5 {z}.5 {{Facing:4b,Tags:["f_{name}"]{comma}{data}}}', 1)
    for name, z, _ in MOB_FRAMES:
        shoot(z, f'a_{name}', owner=f',Owner:{MOB_UUID}')
    out.append({'op': 'tick', 'n': 20})
    frame_reads('mobfilled', 12, present=1, holds_diamond=0)
    drop_read(12, 'diamond', 1, wide=True)
    drop_read(12, 'item_frame', 0)
    frame_reads('mobempty', 14, present=1)
    drop_read(14, 'diamond', 0)
    drop_read(14, 'item_frame', 0)

    # Blasts (power 1, so only the lane beside the TNT is in reach): vanilla's
    # blast kills blocklike entities without `hurtServer`'s invulnerability
    # refusal, so the invulnerable frame (now empty) and painting break to
    # the ownerless blast already. Outcomes are record-compared (below).
    run('/gamerule mob_griefing true', record=False)

    def blast(z, tag, owner=''):
        run(f'/summon minecraft:tnt 6.5 210.5 {z}.5 {{Tags:["{tag}"],fuse:5s,explosion_power:1f,'
            f'NoGravity:1b,Silent:1b{owner}}}', 1)
        out.append({'op': 'tick', 'n': 10})

    # Blast outcomes are record-compared without pinned expectations (the
    # daily Rust tests pin the refusal itself): a pinned read here aborts the
    # harness at the fixture control before the engines are compared. Drop
    # reads follow only the first blast at each lane: after the second blast
    # the dropped item's own explosion survival differs between engines
    # (pre-existing item-blast behaviour, not this change), and lane boxes
    # would also catch neighbours' drops.
    blast(4, 'b_invuln')
    frame_reads('invuln', 4)
    drop_read(4, 'item_frame', wide=True)
    blast(4, 'b_invuln_player', owner=f',owner:{PLAYER_UUID}')
    frame_reads('invuln', 4)

    # The painting hangs on the west face of the wall at z=13 (own block 7,
    # facing west), a 1x1 kebab centred at y=210.5.
    run('/summon minecraft:painting 7.5 210.5 13.5 {Tags:["f_invuln_painting"],facing:1b,'
        'variant:"minecraft:kebab",block_pos:[I;7,210,13],Pos:[7.96875d,210.5d,13.5d],Invulnerable:1b}', 1)
    blast(13, 'b_painting')
    exists_read('@e[type=minecraft:painting,tag=f_invuln_painting]')
    drop_read(13, 'painting', wide=True)
    blast(13, 'b_painting_player', owner=f',owner:{PLAYER_UUID}')
    exists_read('@e[type=minecraft:painting,tag=f_invuln_painting]')

    # The fixed control frame (z=10) under the same two blasts, record-compared.
    blast(10, 'b_fixed')
    frame_reads('fixed', 10)
    blast(10, 'b_fixed_player', owner=f',owner:{PLAYER_UUID}')
    frame_reads('fixed', 10)

    # Below the world: `Entity.checkBelowWorld` discards at centre y < -128
    # (-64 - 64), silently, before the 100-tick survival check. Painting
    # centres are blockY+0.5 (1-tall kebab) or blockY+1 (2-tall wanderer, on
    # the line at blockY=-129); the summon Pos matches that centre. Frame
    # centres are blockY+0.5. Read presence only, after a few ticks.
    # (tag, variant, blockY, centreY, stays)
    # The 2-tall cases sit where both engines agree on stay/discard: their
    # loaded centres differ by a block (vanilla blockY+2, Horizon blockY+1 —
    # a pre-existing load-convention difference for even heights; placed
    # paintings agree). At blockY=-129 both stay (Horizon centre exactly on
    # the line), at -131 both discard.
    below_paintings = [
        ('bw_above', 'kebab', -128, -127.5, 1),
        ('bw_below', 'kebab', -129, -128.5, 0),
        ('bw_far_below', 'kebab', -130, -129.5, 0),
        ('bw_tall_online', 'wanderer', -129, -128.0, 1),
        ('bw_tall_far_below', 'wanderer', -131, -130.0, 0),
        ('bw_tall_above', 'wanderer', -128, -127.0, 1),
    ]
    for tag, variant, block_y, centre_y, _ in below_paintings:
        run(f'/summon minecraft:painting 2.5 {centre_y} 8.5 {{Tags:["{tag}"],facing:1b,'
            f'variant:"minecraft:{variant}",block_pos:[I;2,{block_y},8],Pos:[2.96875d,{centre_y}d,8.5d]}}', 1)
    # (tag, blockY, centreY, stays)
    below_frames = [
        ('bwf_above', -128, -127.5, 1),
        ('bwf_below', -129, -128.5, 0),
    ]
    for tag, _, centre_y, _ in below_frames:
        run(f'/summon minecraft:item_frame 2.5 {centre_y} 10.5 {{Facing:4b,Tags:["{tag}"]}}', 1)
    # Loaded centres match for the 1-tall paintings and the frames (the
    # 2-tall centre difference is noted above), so only those read Pos.
    for tag, variant, *_ in below_paintings:
        if variant == 'kebab':
            run(f'/data get entity @e[type=minecraft:painting,tag={tag},limit=1] Pos')
    for tag, *_ in below_frames:
        run(f'/data get entity @e[type=minecraft:item_frame,tag={tag},limit=1] Pos')
    out.append({'op': 'tick', 'n': 5})
    for tag, _, _, _, stays in below_paintings:
        exists_read(f'@e[type=minecraft:painting,tag={tag}]', stays)
    for tag, _, _, stays in below_frames:
        exists_read(f'@e[type=minecraft:item_frame,tag={tag}]', stays)
    exists_read('@e[type=minecraft:item,x=1,y=-131,z=8,dx=3,dy=5,dz=1,'
                'nbt={Item:{id:"minecraft:painting"}}]', 0)
    exists_read('@e[type=minecraft:item,x=1,y=-131,z=10,dx=3,dy=5,dz=1,'
                'nbt={Item:{id:"minecraft:item_frame"}}]', 0)
    return out


if __name__ == '__main__':
    driver.corpus_module.groups = lambda: [('setup', driver.corpus_module.group_setup()),
                                           ('arrows against item frames', ops())]
    if '--work-dir' not in sys.argv:
        sys.argv += ['--work-dir', str(Path(__file__).resolve().parents[1] / '.local/frame-projectile-parity')]
    driver.main()
