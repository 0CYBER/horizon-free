"""`cramming vehicles`: boats and minecarts fill the crowd that hurts a mob (#29206)."""

GROUP = 'cramming vehicles'


def cases(cmd, setup):
    """`LivingEntity.pushEntities` hurts at `max_entity_cramming` of the things `Level.getPushableEntities` finds, and
    leaves out the ones that ride something. In 100 ticks a crowded cow or pig is dead."""
    still = 'NoAI:1b,Silent:1b,PersistenceRequired:1b,'
    at = '8.5 220 20.5'
    cow = f'/summon cow {at} {{{still}Tags:["cv","cv_mob"]}}'
    cart = f'/summon minecart {at} {{Tags:["cv","cv_cart"]}}'
    boat = f'/summon oak_boat {at} {{Tags:["cv"]}}'
    pig = f'{{id:"minecraft:pig",{still}Tags:["cv","cv_other"]}}'
    ridden = f'/summon minecart {at} {{Tags:["cv"],Passengers:[{pig}]}}'
    own = f'/summon minecart {at} {{Tags:["cv"],Passengers:[{{id:"minecraft:cow",{still}Tags:["cv","cv_mob"]}}]}}'
    carrier = f'/summon pig {at} {{{still}Tags:["cv","cv_other"]}}'
    lift = '/ride @e[tag=cv_cart,limit=1] mount @e[tag=cv_other,limit=1]'
    ops = setup('/gamerule max_entity_cramming 3', '/team add cv', '/team modify cv collisionRule never',
                '/fill 0 219 12 16 226 28 minecraft:air', '/fill 0 219 12 16 219 28 minecraft:stone')
    for crowd in (
        (cow, cart, cart), (cow, cart, cart, cart), (cow, boat, boat), (cow, boat, boat, boat), (cow, cart, cart, boat),
        # A rider is left out, its minecart and the mob's own are not.
        (cow, cart, ridden), (cow, cart, cart, ridden), (own, cart), (own, cart, cart),
        # A minecart that rides something is left out as well.
        (cow, cart, carrier, lift, boat.replace('oak_boat', 'minecart')), (cow, cart, carrier, lift),
        # The teams' collision rules.
        (cow, cart, cart, cart, '/team join cv @e[tag=cv_cart,limit=1]'),
        (cow, cart, cart, cart, '/team join cv @e[tag=cv_mob]'),
    ):
        ops += [*setup(*crowd), {'op': 'tick', 'n': 100}, cmd('/execute if entity @e[tag=cv_mob]'),
                cmd('/execute if entity @e[tag=cv_other]'), *setup('/kill @e[tag=cv]'), {'op': 'tick', 'n': 25}]
    return ops + setup('/kill @e[type=item]', '/team remove cv', '/gamerule max_entity_cramming 24',
                       '/fill 0 219 12 16 219 28 minecraft:air')
