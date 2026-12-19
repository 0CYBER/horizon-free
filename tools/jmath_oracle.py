#!/usr/bin/env python3
"""Compare jmath to the local HotSpot Math intrinsics. Run with Java 25 on PATH.

Reports raw bit differences, including NaN sign/payload differences.
NaN_class counts cases with just one NaN, NaN_bits counts differing NaN pairs. Max ULP
excludes NaNs. fdlibm_cbrt compares the portable candidate to Math.cbrt,
strict_cbrt compares that same routine to StrictMath.cbrt. Integer round overloads report absolute integer distance.
Use --check cbrt to fail on differences in a selected column.
"""

import argparse
import itertools
import platform
import random
import struct
import subprocess

import lab

FUNCTIONS = (
    "cbrt", "fdlibm_cbrt", "strict_cbrt", "pow", "sin", "cos", "tan", "exp", "log", "log10",
    "atan2", "atan", "asin", "acos", "hypot", "round", "round_f32",
)
INPUT = struct.Struct(">QQI")
OUTPUT = struct.Struct(">15Qqq")
SIGN = 1 << 63
INF = 0x7ff0000000000000


def bits(value):
    return struct.unpack(">Q", struct.pack(">d", value))[0]


def cases(seed, samples):
    rng = random.Random(seed)
    edges = [
        0, 1, (1 << 52) - 1, 1 << 52, INF - 1, INF, INF + 1, bits(float("nan")),
        bits(0.5) - 1, bits(1) - 1, bits(1) + 1,
        *map(bits, [0.5, 1, 2, 3, 4, 8, 27, 64, 1024, 2**52, 2**63]),
    ]
    edges += [x | SIGN for x in edges]
    singles = [
        0, 1, 0x007fffff, 0x00800000, 0x3effffff, 0x3f000000, 0x4f000000,
        0x7f7fffff, 0x7f800000, 0x7f800001, 0x7fc00000,
    ]
    singles += [x | (1 << 31) for x in singles]
    for (x, y), single in zip(itertools.product(edges, repeat=2), itertools.cycle(singles)):
        yield x, y, single
    for _ in range(samples):
        yield rng.getrandbits(64), rng.getrandbits(64), rng.getrandbits(32)
        # Keep pow and exp away from saturation and exercise inverse trig in-domain.
        yield bits(rng.uniform(-1, 1)), bits(rng.uniform(-16, 16)), rng.getrandbits(32)


def ordered(word):
    magnitude = word & (SIGN - 1)
    return -magnitude if word & SIGN else magnitude


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=263)
    parser.add_argument("--samples", type=int, default=100_000, help="pairs per distribution")
    parser.add_argument("--check", choices=FUNCTIONS, action="append", default=[])
    args = parser.parse_args()
    if args.samples < 0:
        parser.error("--samples must be nonnegative")
    target = lab.LOCAL / "parity-target"
    subprocess.run([
        "cargo", "build", "--locked", "--target-dir", target,
        "-p", "horizon-core", "--example", "jmath_probe",
    ], cwd=lab.ROOT, check=True)
    probe = lab.binary(target / "debug/examples", "jmath_probe")
    rows = b"".join(INPUT.pack(*row) for row in cases(args.seed, args.samples))
    count = len(rows) // INPUT.size
    data = struct.pack(">Q", count) + rows
    print(f"{platform.machine()} seed={args.seed} rows={count}")
    subprocess.run(["java", "-version"], check=True)
    oracle = subprocess.check_output(
        ["java", "-Xbatch", lab.ROOT / "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaJmathOracle.java"], input=data
    )
    actual = subprocess.check_output([probe], input=data)
    mismatches = dict.fromkeys(FUNCTIONS, 0)
    nan_bits = dict.fromkeys(FUNCTIONS, 0)
    nan_class = dict.fromkeys(FUNCTIONS, 0)
    maximum = dict.fromkeys(FUNCTIONS, 0)
    for inputs, expected, result in zip(
        INPUT.iter_unpack(rows), OUTPUT.iter_unpack(oracle), OUTPUT.iter_unpack(actual), strict=True
    ):
        for name, want, got in zip(FUNCTIONS, expected, result, strict=True):
            if want == got:
                continue
            mismatches[name] += 1
            if name in ("round", "round_f32"):
                delta = abs(want - got)
            elif min(abs(ordered(want)), abs(ordered(got))) > INF:
                nan_bits[name] += 1
                continue
            elif max(abs(ordered(want)), abs(ordered(got))) > INF:
                nan_class[name] += 1
                if nan_class[name] == 1:
                    print(f"{name} NaN disagreement at {inputs}: {want:#x} vs {got:#x}")
                continue
            else:
                delta = abs(ordered(want) - ordered(got))
            if mismatches[name] - nan_bits[name] - nan_class[name] == 1 or delta > maximum[name]:
                x, y, single = inputs
                print(f"{name} x={x:#018x} y={y:#018x} f={single:#010x} "
                      f"Java={want:#x} Rust={got:#x} delta={delta}")
            maximum[name] = max(maximum[name], delta)
    print("function     raw_diffs  NaN_bits NaN_class  max_distance")
    for name in FUNCTIONS:
        print(f"{name:12} {mismatches[name]:9} {nan_bits[name]:9} {nan_class[name]:9} {maximum[name]:13}")
    return int(any(mismatches[name] for name in args.check))


if __name__ == "__main__":
    raise SystemExit(main())
