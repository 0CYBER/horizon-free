#!/usr/bin/env python3
"""Compare Level.isRaining over the overworld, nether and end dimension types.

PlayerList.sendLevelInfo sends a joiner the initial rain packets exactly when
Level.isRaining holds (canHaveWeather and getRainLevel(1.0) > 0.2), whatever
the raining flag says during a fade; the flag and fade direction therefore do
not enter this predicate, and their packet cases stay in the hub unit test
(a_joiner_is_told_the_rain_by_the_level_not_the_flag). Rain levels are f32
bits around vanilla's `(double) getRainLevel(1.0) > 0.2` threshold: exactly
0.2f already rains, because 0.2f widened to double is above the double 0.2.
"""
try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab, oracle_harness as harness

# f32 bits: 0, 0.1, just below 0.2, exactly 0.2, just above 0.2, 0.5, 1. Level.setRainLevel
# clamps into [0, 1] (the range the weather tick maintains), so the corpus stays inside it.
RAIN = ("00000000", "3dcccccd", "3e4ccccc", "3e4ccccd", "3e4cccce", "3f000000", "3f800000")


def make_input(build):
    cases = [f"{dimension} {rain}\n" for dimension in ("overworld", "the_nether", "the_end")
             for rain in RAIN]
    inputs = build / "inputs.txt"
    inputs.write_text("".join(cases))
    return inputs, len(cases)


def main():
    harness.differential("level-raining-parity", "VanillaLevelRainingOracle", "level_raining_fixture",
                         make_input,
                         "Level.isRaining over the real overworld, nether and end dimension types at "
                         "rain levels around the strict 0.2 threshold; not the sendLevelInfo packets "
                         "(the hub packet test covers those).",
                         sources=[lab.ROOT / "crates/horizon-client/src/lan/hub.rs"])


if __name__ == "__main__":
    main()
