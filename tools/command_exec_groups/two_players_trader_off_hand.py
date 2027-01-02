"""`two players trader off hand`: an off hand click on a villager or wandering trader doesn't count as talking to it."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import arena, leave_arena, mob_uuid, summon, tick  # noqa: E402

GROUP = 'two players trader off hand'

OFFERS = ('Offers:{Recipes:[{buy:{id:"minecraft:emerald",count:1},sell:{id:"minecraft:bread",count:1},maxUses:9,'
          'xp:1,priceMultiplier:0.05f,rewardExp:1b,uses:0,demand:0,specialPrice:0}]}')
ARMORER = 'VillagerData:{profession:"minecraft:armorer",level:1,type:"minecraft:plains"}'
JOBLESS = 'VillagerData:{profession:"minecraft:none",level:1,type:"minecraft:plains"}'
# (kind, summon NBT, whether the main hand's click talks to it)
TRADERS = [
    ('villager', f'{ARMORER},{OFFERS}', True),
    ('villager', JOBLESS, True),
    ('villager', f'{JOBLESS},Age:-2000', False),
    ('wandering_trader', OFFERS, True),
]


def cases(cmd, setup):
    """`Villager.mobInteract` and `WanderingTrader.mobInteract` award `talked_to_villager`, and a villager without trades
    shakes its head (`setUnhappy`), for the main hand alone. A baby villager shakes it for either hand. Player clicks a
    new trader with each hand and Second listens for the sound of the shake."""
    ops = [{'op': 'second_join'}]
    ops += setup('/scoreboard objectives add hand_talks minecraft.custom:minecraft.talked_to_villager')
    clicks = [(*trader, hand) for trader in TRADERS for hand in (1, 0)]
    for seed, (kind, nbt, talks, hand) in enumerate(clicks, 33100):
        ops += arena(setup, seed, player='5.5 210 8.5')
        ops += setup('/scoreboard players set Player hand_talks 0')
        ops += [summon(cmd, kind, seed, '7.5 210 8.5', f',NoAI:1b,{nbt}'), tick(1),
                {'op': 'second_sounds', 'label': f'{seed} start', 'filter': '(none, only empties the queue)'},
                {'op': 'mob_interact', 'uuid': mob_uuid(seed), 'hand': hand},
                cmd(f'/execute if score Player hand_talks matches {int(talks and hand == 0)}', expect_result=1),
                # Horizon sends a player's sounds at the end of the tick.
                tick(1), {'op': 'second_sounds', 'label': f'{seed} {kind} hand {hand}', 'filter': '.no'}]
        ops += setup(f'/kill {mob_uuid(seed)}')
    return ops + setup('/scoreboard objectives remove hand_talks') + leave_arena(setup)
