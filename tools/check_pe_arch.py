#!/usr/bin/env python3
"""Fail when a Windows release executable's PE machine doesn't match its named architecture."""

import argparse
import struct
import sys
from pathlib import Path

MACHINES = {"x64": 0x8664, "arm64": 0xAA64}


def pe_machine(data):
    """The COFF machine value in a PE image, after checking its DOS and PE signatures."""
    if len(data) < 64 or data[:2] != b"MZ":
        raise ValueError("not a PE executable (missing MZ header)")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if pe + 6 > len(data) or data[pe:pe + 4] != b"PE\0\0":
        raise ValueError("not a PE executable (missing PE signature)")
    return struct.unpack_from("<H", data, pe + 4)[0]


def check_signed_build(build, signed):
    """Compare a PE32+ launcher with its signed copy before running it.

    Signing updates CheckSum and the Certificate Table entry and appends the
    aligned table. Derive all permitted offsets from the unsigned build.
    https://learn.microsoft.com/windows/win32/debug/pe-format#the-attribute-certificate-table-image-only
    The PowerShell check separately verifies the signature and its signer.
    """
    pe_machine(build)
    pe = struct.unpack_from("<I", build, 0x3C)[0]
    optional = pe + 24
    size = struct.unpack_from("<H", build, pe + 20)[0]
    if (pe < 64 or size < 152 or optional + size > len(build)
            or struct.unpack_from("<H", build, optional)[0] != 0x20B
            or struct.unpack_from("<I", build, optional + 108)[0] < 5):
        raise ValueError("expected a PE32+ build with a certificate directory")
    checksum, directory = optional + 64, optional + 144
    if build[directory:directory + 8] != bytes(8):
        raise ValueError("build already has a certificate table")

    start, length = struct.unpack_from("<II", signed, directory)
    padding = -len(build) % 8
    if (start != len(build) + padding or length < 8 or length % 8 or start + length != len(signed)
            or signed[len(build):start] != bytes(padding)):
        raise ValueError("expected an aligned certificate table appended to the build")
    for begin, end in ((0, checksum), (checksum + 4, directory), (directory + 8, len(build))):
        if memoryview(build)[begin:end] != memoryview(signed)[begin:end]:
            raise ValueError("signed executable differs from the unsigned build")


def check(path, architecture, signed_from=None):
    expected = MACHINES[architecture]
    try:
        data = Path(path).read_bytes()
        actual = pe_machine(data)
        if signed_from is not None:
            check_signed_build(Path(signed_from).read_bytes(), data)
    except (OSError, ValueError, struct.error) as error:
        print(f"{path}: {error}", file=sys.stderr)
        return False
    if actual != expected:
        print(f"{path}: PE machine 0x{actual:04x}, expected {architecture} (0x{expected:04x})", file=sys.stderr)
        return False
    print(f"{path}: {architecture} (PE machine 0x{actual:04x})")
    return True


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("architecture", choices=MACHINES)
    parser.add_argument("binaries", nargs="+")
    parser.add_argument("--signed-from", metavar="BUILD", help="also compare with the unsigned PE32+ build")
    args = parser.parse_args()
    sys.exit(0 if all(check(path, args.architecture, args.signed_from) for path in args.binaries) else 1)


if __name__ == "__main__":
    main()
