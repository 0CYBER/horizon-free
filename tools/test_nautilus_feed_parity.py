#!/usr/bin/env python3
"""Compare a client's AbstractNautilus.mobInteract for food with Horizon's answer, which decides whether the arm swings."""
try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab, oracle_harness as harness

CASES = 144


def main():
    harness.differential(
        'rust-nautilus-feed', 'VanillaNautilusFeedOracle', 'nautilus_feed_fixture',
        lambda build: (lab.RESOURCES, CASES),
        'Actual client AbstractNautilus.mobInteract (SUCCESS swings the arm, CONSUME does not) and isFood against '
        'nautilus::food_swings and nautilus::is_food: a nautilus, adult and baby, and an adult zombie nautilus; age '
        'locked, tame, hurt and sneaking or not; a taming item, a food and a stick. Item tags are bound by hand. '
        'What a click changes, clicks without food and the Game wiring are not compared.',
        sources=[lab.ROOT / 'crates/horizon-client/src/mobs/nautilus.rs',
                 lab.ROOT / 'crates/horizon-client/src/mobs/ai/feeding.rs'],
        expected_lines=CASES)


if __name__ == '__main__':
    main()
