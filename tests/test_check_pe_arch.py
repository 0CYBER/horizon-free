import struct
import unittest

from tools import check_pe_arch


def pe(machine):
    image = bytearray(0x86)
    image[:2] = b"MZ"
    struct.pack_into("<I", image, 0x3C, 0x80)
    image[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<H", image, 0x84, machine)
    return image


class CheckPEArchTests(unittest.TestCase):
    def test_reads_x64_and_arm64_machine_values(self):
        self.assertEqual(check_pe_arch.pe_machine(pe(0x8664)), 0x8664)
        self.assertEqual(check_pe_arch.pe_machine(pe(0xAA64)), 0xAA64)

    def test_rejects_non_pe_and_truncated_headers(self):
        with self.assertRaisesRegex(ValueError, "MZ"):
            check_pe_arch.pe_machine(b"not PE")
        image = pe(0xAA64)
        struct.pack_into("<I", image, 0x3C, 0xFFFFFFF0)
        with self.assertRaisesRegex(ValueError, "PE signature"):
            check_pe_arch.pe_machine(image)


def launcher(machine, payload):
    build = pe(machine)
    build.extend(bytes(512 - len(build)))
    struct.pack_into("<H", build, 0x94, 240)  # SizeOfOptionalHeader
    struct.pack_into("<H", build, 0x98, 0x20B)
    struct.pack_into("<I", build, 0x104, 16)  # NumberOfRvaAndSizes
    build.extend(payload)
    signed = build + bytes(-len(build) % 8)
    struct.pack_into("<I", signed, 0xD8, 12345)  # CheckSum
    struct.pack_into("<II", signed, 0x128, len(signed), 16)
    signed.extend(struct.pack("<IHH8s", 16, 0x200, 2, b"testcert"))
    return build, signed


class SignedBuildTests(unittest.TestCase):
    def test_only_the_signing_fields_and_aligned_table_may_change(self):
        for machine, payload in ((0x8664, b"12345678"), (0xAA64, b"12345")):
            build, signed = launcher(machine, payload)
            check_pe_arch.check_signed_build(build, signed)
            for byte in (0x40, 0xD7, 0xDC, 0x127, 0x130, len(build) - 1):
                with self.subTest(machine=machine, byte=byte), self.assertRaises(ValueError):
                    other = signed.copy()
                    other[byte] ^= 1
                    check_pe_arch.check_signed_build(build, other)

    def test_the_certificate_directory_cannot_hide_a_difference(self):
        build, signed = launcher(0x8664, b"launcher!")
        padded = signed.copy()
        padded[len(build)] = 1
        overlap = signed.copy()
        struct.pack_into("<II", overlap, 0x128, 512, len(overlap) - 512)
        for other in (build, signed[:-1], signed + b"extra", padded, overlap):
            with self.subTest(size=len(other)), self.assertRaises(ValueError):
                check_pe_arch.check_signed_build(build, other)
        with self.assertRaises(ValueError):
            check_pe_arch.check_signed_build(signed, signed)


if __name__ == "__main__":
    unittest.main()
