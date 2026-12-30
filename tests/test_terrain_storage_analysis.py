"""Offline tests of the Anvil reader, independent of optional compression encoders."""
from pathlib import Path
import contextlib
import io
import multiprocessing
import runpy
import sys
import types
from unittest import mock
import struct
import tempfile
import unittest
import zlib

from tools import terrain_storage_analysis as terrain


def string(value):
    encoded = value.encode("ascii")
    return struct.pack(">H", len(encoded)) + encoded


def chunk(**tags):
    # A named root compound containing status string tags, plus a payload witness.
    return (b"\x0a\x00\x00" + b"".join(b"\x08" + string(key) + string(value)
                                            for key, value in tags.items())
            + b"\x03" + string("xPos") + struct.pack(">i", 7) + b"\x00")


def region(chunks):
    header = bytearray(8192)
    data = b""
    for index, raw in enumerate(chunks):
        payload = zlib.compress(raw)
        record = struct.pack(">I", len(payload) + 1) + b"\x02" + payload
        sectors = (len(record) + 4095) // 4096
        offset = 2 + len(data) // 4096
        header[4 * index:4 * index + 4] = offset.to_bytes(3, "big") + bytes([sectors])
        data += record.ljust(sectors * 4096, b"\x00")
    return header + data


class TerrainStorageTests(unittest.TestCase):
    def test_full_status_uses_current_name_with_legacy_fallback(self):
        cases = [
            ({"status": "minecraft:full"}, True),
            ({"Status": "minecraft:full"}, True),
            ({"status": "minecraft:full", "Status": "minecraft:noise"}, True),
            ({"status": "minecraft:noise", "Status": "minecraft:full"}, False),
            ({"status": "minecraft:full", "Status": "minecraft:full"}, True),
            ({"status": "minecraft:noise"}, False),
            ({"Status": "minecraft:noise"}, False),
            ({}, False),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "r.0.0.mca"
            for tags, expected in cases:
                with self.subTest(tags=tags):
                    path.write_bytes(region([chunk(**tags)]))
                    found = list(terrain.chunks(path))
                    self.assertEqual(found, [dict(tags, xPos=7)] if expected else [])

    def test_mixed_region_includes_every_full_chunk_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "r.0.0.mca"
            path.write_bytes(region([chunk(status="minecraft:full"),
                                     chunk(status="minecraft:noise"),
                                     chunk(Status="minecraft:full")]))
            self.assertEqual(list(terrain.chunks(path)),
                             [{"status": "minecraft:full", "xPos": 7},
                              {"Status": "minecraft:full", "xPos": 7}])


def report_chunk(index, *, varied_light=False, varied_blocks=False):
    """One full chunk, with a single valid paletted section."""
    def named(tag, name, payload):
        return bytes([tag]) + string(name) + payload

    def palette_entry(name):
        return named(8, "Name", string(name)) + b"\x00"

    entries = [palette_entry("minecraft:air")]
    if varied_blocks:
        entries.append(palette_entry("minecraft:stone"))
    states = named(9, "palette", b"\x0a" + struct.pack(">i", len(entries))
                   + b"".join(entries))
    if varied_blocks:
        # Vanilla packs 16 four-bit indices in each word, 256 words per section.
        states += named(12, "data", struct.pack(">i", 256)
                        + struct.pack(">q", 0x1010101010101010) * 256)
    sky = bytes(range(256)) * 8 if varied_light else b"\xff" * 2048
    section = (named(1, "Y", b"\x00")
               + named(7, "SkyLight", struct.pack(">i", len(sky)) + sky)
               + named(7, "BlockLight", struct.pack(">i", 2048) + b"\x00" * 2048)
               + named(10, "block_states", states + b"\x00") + b"\x00")
    return (b"\x0a\x00\x00"
            + named(8, "status", string("minecraft:full"))
            + named(3, "xPos", struct.pack(">i", index % 32))
            + named(3, "zPos", struct.pack(">i", index // 32))
            + named(9, "sections", b"\x0a" + struct.pack(">i", 1) + section)
            + b"\x00")


class TerrainStorageReportTests(unittest.TestCase):
    def run_report(self, *, varied_light, varied_blocks):
        # The CLI selects files above 2 MiB. Exactly one full chunk can contain
        # varied arrays; the other 511 hold uniform light and a singleton palette.
        chunks = [report_chunk(0, varied_light=varied_light, varied_blocks=varied_blocks)]
        chunks.extend(report_chunk(i) for i in range(1, 512))

        # Optional encoders are not installed on Python 3.12. Use deterministic
        # zlib stand-ins here only; test the real measurement and report, not
        # compression ratios. Empty samples must not invoke a codec.
        codec = mock.Mock(side_effect=lambda data, **kw: zlib.compress(data))
        decode = mock.Mock(side_effect=lambda data, **kw: zlib.decompress(data))

        class Compressor:
            FLUSH_FRAME = 0

            def __init__(self, *, level):
                pass

            def compress(self, data, flush):
                return codec(data)

        compression = types.ModuleType("compression")
        compression.zstd = types.SimpleNamespace(ZstdCompressor=Compressor,
                                                 compress=codec, decompress=decode)
        lz4 = types.ModuleType("lz4")
        lz4.block = types.ModuleType("lz4.block")
        lz4.block.compress, lz4.block.decompress = codec, decode
        script = Path(terrain.__file__)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "r.0.0.mca"
            path.write_bytes(region(chunks))
            self.assertGreater(path.stat().st_size, 2 << 20)
            # Run the real CLI entry point and real analyzer without child
            # processes, so the optional-codec stand-ins work on every platform.
            pool = mock.MagicMock()
            pool.__enter__.return_value = pool
            pool.map.side_effect = lambda function, paths: [function(p) for p in paths]
            output = io.StringIO()
            with (mock.patch.dict(sys.modules, {"compression": compression, "lz4": lz4,
                                               "lz4.block": lz4.block}),
                  mock.patch.object(multiprocessing, "Pool", return_value=pool),
                  mock.patch.object(sys, "argv", [str(script), tmp, "1"]),
                  contextlib.redirect_stdout(output)):
                try:
                    runpy.run_path(str(script), run_name="__main__")
                except ZeroDivisionError as exc:
                    self.fail(f"report divided by zero: {exc}; output={output.getvalue()!r}")

        if not (varied_light or varied_blocks):
            codec.assert_not_called()
            decode.assert_not_called()
        return output.getvalue()

    def assert_report(self, *, varied_light, varied_blocks):
        output = self.run_report(varied_light=varied_light, varied_blocks=varied_blocks)
        self.assertIn(f"chunks 512 light arrays {int(varied_light)} "
                      f"block sections {int(varied_blocks)}", output)
        self.assertIn("block bits histogram", output)
        for prefix, populated in (("light_", varied_light), ("blk_", varied_blocks)):
            rows = [line for line in output.splitlines() if line.startswith(prefix)]
            self.assertTrue(rows, f"report has no {prefix} rows: {output}")
            if populated:
                raw = next((line for line in rows if line.split()[0] == prefix + "raw"), "")
                self.assertIn("0.0% saved", raw)
            else:
                for line in rows:
                    self.assertIn("n/a (no samples)", line,
                                  f"empty category must report n/a, not a savings figure: {line}")
        distinct = next((line for line in output.splitlines()
                         if line.startswith("avg distinct rows per light array")), "")
        if varied_light:
            self.assertNotIn("n/a", distinct)
        else:
            self.assertIn("n/a (no samples)", distinct)
        if varied_blocks:
            self.assertRegex(output, r"decompress us/section .*zstd \d")
        else:
            self.assertIn("decompress us/section (python incl. call overhead): n/a (no samples)",
                          output)
            self.assertNotRegex(output, r"decompress us/section .*zstd \d")

    def test_uniform_sections_report_no_savings_or_timing(self):
        self.assert_report(varied_light=False, varied_blocks=False)

    def test_light_only_report_keeps_light_results(self):
        self.assert_report(varied_light=True, varied_blocks=False)

    def test_block_only_report_keeps_block_results(self):
        self.assert_report(varied_light=False, varied_blocks=True)

    def test_populated_report_keeps_both_results(self):
        self.assert_report(varied_light=True, varied_blocks=True)


if __name__ == "__main__":
    unittest.main()
