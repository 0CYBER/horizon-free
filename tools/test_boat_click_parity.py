#!/usr/bin/env python3
"""Compare a client's AbstractBoat.interact, a cow's Mob.interact and a mannequin's Entity.interact with Horizon's answer, which decides whether the other hand clicks too and whether the arm swings."""
try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab, oracle_harness as harness

CASES = 384 + 48 + 12


def main():
    harness.differential(
        'rust-boat-click', 'VanillaBoatClickOracle', 'boat_click_fixture',
        lambda build: (lab.RESOURCES, CASES),
        'Actual client AbstractBoat.interact, AbstractChestBoat.interact, a cow\'s Mob.interact and a mannequin\'s Entity.interact (PASS gives the other hand its turn, '
        'CONSUME and SUCCESS end the click, and only SUCCESS swings) against leash::BoatClick::client_answer and '
        'leash::LeashClick::client_answer: a lead, '
        'shears and a stick; the lead held by nobody, the clicker, another player or a mob; with and without a lead '
        'on the boat, cow or mannequin, sneaking, and for a boat out of control and with room or not. What a click changes and the Game wiring are '
        'not compared.',
        sources=[lab.ROOT / 'crates/horizon-client/src/mobs/leash.rs'],
        expected_lines=CASES)


if __name__ == '__main__':
    main()
