"""world_compare admits only real, dimension-correct comparison domains.

Both regressions drive the real CLI with independently built synthetic worlds in temp folders:
one full Anvil chunk carries one stone section and one 64-cell biome section, so a valid
comparison has observable coverage instead of an assumed one.
"""

import gzip
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

TOOL = Path(__file__).resolve().parents[1] / "tools" / "world_compare.py"


def tag_string(text: str) -> bytes:
    data = text.encode("utf-8")
    return struct.pack(">H", len(data)) + data


def entry(tag_id: int, name: str, payload: bytes) -> bytes:
    return struct.pack(">B", tag_id) + tag_string(name) + payload


def compound(entries: list[bytes]) -> bytes:
    """A compound payload: its entries followed by the TAG_End that closes it."""
    return b"".join(entries) + b"\x00"


def list_of(tag_id: int, items: list[bytes]) -> bytes:
    """A TAG_List payload: element type, count, then the items' payloads (unnamed)."""
    return struct.pack(">B", tag_id) + struct.pack(">i", len(items)) + b"".join(items)


def level_dat(dimension: str | None = None) -> bytes:
    """A gzipped level.dat with a fixed spawn position and an optional dimension."""
    fields = [entry(11, "pos", struct.pack(">i", 3) + struct.pack(">iii", 0, 64, 0))]
    if dimension is not None:
        fields.append(entry(8, "dimension", tag_string(dimension)))
    spawn = entry(10, "spawn", compound(fields))
    return gzip.compress(entry(10, "", compound([
        entry(10, "Data", compound([spawn])),
    ])))


def world_gen_settings(seed: int = 42) -> bytes:
    """A gzipped world_gen_settings.dat whose data.seed is read by world_info."""
    return gzip.compress(entry(10, "", compound([
        entry(10, "data", compound([
            entry(4, "seed", struct.pack(">q", seed)),
        ])),
    ])))


def full_chunk(biome: str = "minecraft:plains", *, stone_by_section=(True,), biomes=None,
               status="minecraft:full") -> bytes:
    """A full chunk with 4096 stone blocks in each section marked True. `biomes` names each section's own biome,
    None for a section saved without one."""
    sections = []
    for y, stone in enumerate(stone_by_section):
        fields = [entry(1, "Y", struct.pack(">b", y))]
        own = biomes[y] if biomes else biome
        if own:
            fields.append(entry(10, "biomes", compound([entry(9, "palette", list_of(8, [tag_string(own)]))])))
        if stone:
            fields.append(entry(10, "block_states", compound([
                entry(9, "palette", list_of(8, [tag_string("minecraft:stone")])),
            ])))
        sections.append(compound(fields))
    return entry(10, "", compound([
        entry(3, "xPos", struct.pack(">i", 0)),
        entry(3, "zPos", struct.pack(">i", 0)),
        entry(8, "Status", tag_string(status)),
        entry(9, "sections", list_of(10, sections)),
    ]))

def status_chunk(fields, *, version=5141, block="minecraft:stone", biome="minecraft:plains", cx=0):
    """One full-size section of current-format terrain; the caller names its status key(s)."""
    section = compound([
        entry(1, "Y", struct.pack(">b", 0)),
        entry(10, "block_states", compound([entry(9, "palette", list_of(8, [tag_string(block)]))])),
        entry(10, "biomes", compound([entry(9, "palette", list_of(8, [tag_string(biome)]))])),
    ])
    return entry(10, "", compound([
        entry(3, "DataVersion", struct.pack(">i", version)),
        entry(3, "xPos", struct.pack(">i", cx)),
        entry(3, "zPos", struct.pack(">i", 0)),
        *(entry(8, key, tag_string(value)) for key, value in fields.items()),
        entry(9, "sections", list_of(10, [section])),
    ]))


def structure_only_chunk() -> bytes:
    """A chunk with a structure start but no terrain sections and no biomes yet."""
    start = entry(10, "minecraft:igloo", compound([
        entry(3, "ChunkX", struct.pack(">i", 0)),
        entry(3, "ChunkZ", struct.pack(">i", 0)),
        entry(8, "id", tag_string("minecraft:igloo")),
    ]))
    return entry(10, "", compound([
        entry(3, "xPos", struct.pack(">i", 0)),
        entry(3, "zPos", struct.pack(">i", 0)),
        entry(8, "Status", tag_string("minecraft:structure_starts")),
        entry(10, "structures", compound([entry(10, "starts", compound([start]))])),
    ]))


def region_file(chunks: dict[tuple[int, int], bytes]) -> bytes:
    """An Anvil region file with uncompressed (codec 3) chunk records."""
    header = bytearray(4096)
    blocks = bytearray()
    for index, ((cx, cz), raw) in enumerate(sorted(chunks.items())):
        sector = 2 + index
        offset = (cx + cz * 32) * 4
        header[offset:offset + 3] = sector.to_bytes(3, "big")
        header[offset + 3] = 1
        blocks += struct.pack(">I", len(raw) + 1) + b"\x03" + raw
        while len(blocks) % 4096:
            blocks += b"\x00"
    return bytes(header) + b"\x00" * 4096 + bytes(blocks)


def biome_chunk(data_version: int, cells: int | None = None, *desert_at: int) -> bytes:
    palette = [tag_string("minecraft:plains")]
    data = []
    if cells is not None:
        palette.append(tag_string("minecraft:desert"))
        words = [0] * (cells // 64)
        for index in desert_at:
            words[index // 64] |= 1 << (index % 64)
        data.append(entry(12, "data", struct.pack(">i", len(words)) + struct.pack(f">{len(words)}Q", *words)))
    section = compound([
        entry(1, "Y", struct.pack(">b", 0)),
        entry(10, "block_states", compound([
            entry(9, "palette", list_of(8, [tag_string("minecraft:stone")])),
        ])),
        entry(10, "biomes", compound([
            entry(9, "palette", list_of(8, palette)),
            *data,
        ])),
    ])
    return entry(10, "", compound([
        entry(3, "DataVersion", struct.pack(">i", data_version)),
        entry(3, "xPos", struct.pack(">i", 0)),
        entry(3, "zPos", struct.pack(">i", 0)),
        entry(8, "Status", tag_string("minecraft:full")),
        entry(9, "sections", list_of(10, [section])),
    ]))


def make_world(root: Path, name: str, *, chunk: bytes | None = None,
               dimension: str | None = None) -> Path:
    """A scratch world with valid metadata and either root or dimension-scoped region data."""
    world = root / name
    world.mkdir(parents=True)
    (world / "level.dat").write_bytes(level_dat())
    settings = world / "data" / "minecraft"
    settings.mkdir(parents=True)
    (settings / "world_gen_settings.dat").write_bytes(world_gen_settings())
    folder = world / "region"
    if dimension is not None:
        folder = world / "dimensions" / "minecraft" / dimension / "region"
    folder.mkdir(parents=True)
    if chunk is not None:
        (folder / "r.0.0.mca").write_bytes(region_file({(0, 0): chunk}))
    return world


def run_tool(root: Path, *args) -> subprocess.CompletedProcess:
    return subprocess.run([sys.executable, str(TOOL), *map(str, args)],
                          cwd=root, text=True, capture_output=True)


class AdmissionTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)

    def test_full_terrain_uses_current_and_legacy_status_keys(self):
        lower = {"status": "minecraft:full"}
        upper = {"Status": "minecraft:full"}
        conflict = {"status": "minecraft:full", "Status": "minecraft:structure_starts"}
        for label, left, right, version in (
            ("modern", lower, lower, 5141),
            ("legacy", upper, upper, 5115),
            ("mixed", lower, upper, 5141),
            ("conflicting", conflict, lower, 5141),
        ):
            with self.subTest(case=label):
                a = make_world(self.root, label + "A", chunk=status_chunk(left, version=version))
                b = make_world(self.root, label + "B", chunk=status_chunk(right, version=version, block="minecraft:deepslate"))
                for reference, compared in ((a, b), (b, a)):
                    result = run_tool(self.root, reference, compared)
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertIn("chunks A and B both saved: 1, as full: 1", result.stdout)
                    self.assertRegex(result.stdout, r"minecraft:stone\s+0\.0%")
                    self.assertIn("RESULT: DIFFERS", result.stdout)
                same = make_world(self.root, label + "same", chunk=status_chunk(right, version=version))
                result = run_tool(self.root, a, same)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("chunks A and B both saved: 1, as full: 1", result.stdout)
                self.assertRegex(result.stdout, r"minecraft:stone\s+100\.0%")

    def test_current_pre_biome_status_skips_stale_biome_and_terrain_data(self):
        complete = {"status": "minecraft:full"}
        for label, early in (
            ("early", {"status": "minecraft:structure_starts"}),
            ("conflict", {"status": "minecraft:structure_references", "Status": "minecraft:full"}),
        ):
            with self.subTest(case=label):
                a = make_world(self.root, label + "A")
                b = make_world(self.root, label + "B")
                full = status_chunk(complete)
                # The pre-biome chunk's stale palettes must not be treated as generated coverage.
                (a / "region/r.0.0.mca").write_bytes(region_file({
                    (0, 0): full, (1, 0): status_chunk(early, biome="minecraft:desert", cx=1),
                }))
                (b / "region/r.0.0.mca").write_bytes(region_file({
                    (0, 0): full, (1, 0): status_chunk(complete, block="minecraft:deepslate", cx=1),
                }))
                for reference, compared in ((a, b), (b, a)):
                    result = run_tool(self.root, reference, compared)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertIn("chunks A and B both saved: 2, as full: 1", result.stdout)
                    self.assertIn("1 chunks with biomes in both, 1 identical, 0 of 4096 cells differ", result.stdout)

    def test_compares_all_block_biomes(self):
        a = make_world(self.root, "blockA", chunk=biome_chunk(5141, 4096, 0))
        b = make_world(self.root, "blockB", chunk=biome_chunk(5141, 4096, 0, 256))
        changed = run_tool(self.root, a, b)
        self.assertEqual(changed.returncode, 1, changed.stdout + changed.stderr)
        self.assertIn("1 of 4096 cells differ", changed.stdout)

    def test_compares_quart_palettes_with_an_early_26_4_stamp(self):
        # Early Horizon 26.4 saves can still hold quart palettes with a newer version stamp.
        quart_a = make_world(self.root, "quartA", chunk=biome_chunk(5136, 64, 0))
        quart_b = make_world(self.root, "quartB", chunk=biome_chunk(5115, 64, 0))
        equal = run_tool(self.root, quart_a, quart_b)
        self.assertEqual(equal.returncode, 0, equal.stdout + equal.stderr)
        self.assertIn("0 of 64 cells differ", equal.stdout)

    def test_reports_mixed_biome_resolutions(self):
        a = make_world(self.root, "block", chunk=biome_chunk(5141, 4096, 0))
        quart_b = make_world(self.root, "quart", chunk=biome_chunk(5115, 64, 0))
        mixed = run_tool(self.root, a, quart_b)
        self.assertEqual(mixed.returncode, 1, mixed.stdout + mixed.stderr)
        self.assertIn("biome resolution differs", mixed.stdout)

    def test_a_full_chunks_section_with_biomes_in_one_world_only_differs(self):
        stone = (True, True)
        plains, desert = "minecraft:plains", "minecraft:desert"
        whole = make_world(self.root, "whole", chunk=full_chunk(stone_by_section=stone, biomes=(plains, desert)))
        same = make_world(self.root, "same", chunk=full_chunk(stone_by_section=stone, biomes=(plains, desert)))
        equal = run_tool(self.root, whole, same)
        self.assertEqual(equal.returncode, 0, equal.stdout + equal.stderr)
        for name, kept, identical, count in (("one", (plains, None), "1 chunks with biomes in both, 0 identical", 1),
                                             ("none", (None, None), "0 chunks with biomes in both, 0 identical", 2)):
            part = make_world(self.root, name, chunk=full_chunk(stone_by_section=stone, biomes=kept))
            for a, b in ((whole, part), (part, whole)):
                with self.subTest(missing=name, reference=a.name):
                    result = run_tool(self.root, a, b)
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertIn(identical, result.stdout)
                    self.assertIn(f"MISMATCH: {count} sections", result.stdout)

    def test_an_unfinished_chunk_may_lack_biomes(self):
        # 26.4 saves noise_biomes in place of biomes until a chunk's blocks are baked.
        whole = make_world(self.root, "finished", chunk=full_chunk(stone_by_section=(True, True)))
        early = make_world(self.root, "unfinished", chunk=full_chunk(
            stone_by_section=(True, True), biomes=("minecraft:plains", None), status="minecraft:noise"))
        result = run_tool(self.root, whole, early)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_compares_ambiguous_uniform_26_4_palettes_with_legacy_sections(self):
        early = make_world(self.root, "earlyUniform", chunk=biome_chunk(5136))
        old = make_world(self.root, "oldUniform", chunk=biome_chunk(5115))
        for a, b in ((early, old), (old, early)):
            with self.subTest(reference=a.name):
                result = run_tool(self.root, a, b)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("0 of 64 cells differ", result.stdout)

    def test_empty_and_structure_only_domains_are_rejected(self):
        a = make_world(self.root, "emptyA")
        b = make_world(self.root, "emptyB")
        result = run_tool(self.root, a, b)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("empty comparison domain", result.stdout)
        self.assertIn("0 of 0 cells differ", result.stdout)
        self.assertIn("RESULT: DIFFERS", result.stdout)

        a = make_world(self.root, "structureA", chunk=structure_only_chunk())
        b = make_world(self.root, "structureB", chunk=structure_only_chunk())
        result = run_tool(self.root, a, b)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("in both 1", result.stdout, "the structure start was actually compared")
        self.assertIn("empty comparison domain", result.stdout)

        # Control: the same CLI and root region layout with real coverage still matches.
        a = make_world(self.root, "fullA", chunk=full_chunk())
        b = make_world(self.root, "fullB", chunk=full_chunk())
        ok = run_tool(self.root, a, b)
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
        self.assertIn("1 chunks with biomes in both, 1 identical, 0 of 64 cells differ", ok.stdout)
        self.assertIn("RESULT: matches", ok.stdout)

    def test_noise_floor_requires_the_reference_seed(self):
        a = make_world(self.root, "A", chunk=full_chunk())
        b = make_world(self.root, "B", chunk=full_chunk())
        c = make_world(self.root, "C", chunk=status_chunk({"status": "minecraft:full"}, block="minecraft:deepslate"))

        same = run_tool(self.root, a, b, "--noise", c)
        self.assertEqual(same.returncode, 0, same.stdout + same.stderr)
        self.assertIn("A vs C (the floor)", same.stdout)
        self.assertRegex(same.stdout, r"minecraft:stone\s+100\.0%\s+0\.0%")

        settings = c / "data/minecraft/world_gen_settings.dat"
        settings.write_bytes(world_gen_settings(43))
        for case in ("different", "missing"):
            with self.subTest(seed=case):
                if case == "missing":
                    settings.unlink()
                other = run_tool(self.root, a, b, "--noise", c)
                self.assertEqual(other.returncode, 0, other.stdout + other.stderr)
                self.assertIn("ignoring --noise", other.stdout)
                self.assertNotIn("A vs C", other.stdout)
                self.assertIn("RESULT: matches", other.stdout)

    def test_world_spawn_must_match_its_dimension_as_well_as_its_position(self):
        worlds = {}
        for label, dimension in (("overworld", "minecraft:overworld"), ("legacy", None),
                                 ("nether", "minecraft:the_nether"), ("end", "minecraft:the_end")):
            world = make_world(self.root, label, chunk=full_chunk())
            (world / "level.dat").write_bytes(level_dat(dimension))
            worlds[label] = world

        for left, right in (("overworld", "nether"), ("nether", "overworld"),
                            ("nether", "end"), ("legacy", "nether"), ("nether", "legacy")):
            with self.subTest(left=left, right=right):
                result = run_tool(self.root, worlds[left], worlds[right])
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("MISMATCH: the spawn dimension differs", result.stdout)
                self.assertIn("RESULT: DIFFERS", result.stdout)
                self.assertIn("minecraft:the_nether", result.stdout)
                self.assertIn("0 of 64 cells differ", result.stdout)

        # Old spawn records without a dimension denote the Overworld.
        for left, right in (("overworld", "legacy"), ("legacy", "overworld"),
                            ("legacy", "legacy"), ("nether", "nether"), ("end", "end")):
            with self.subTest(left=left, right=right):
                result = run_tool(self.root, worlds[left], worlds[right])
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("RESULT: matches", result.stdout)

    def test_requested_dimension_is_resolved_without_overworld_fallback(self):
        # Populated overworld only: asking for the Nether must not compare it.
        a = make_world(self.root, "overworldA", chunk=full_chunk())
        b = make_world(self.root, "overworldB", chunk=full_chunk())
        result = run_tool(self.root, a, b, "--dimension", "the_nether")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("dimension 'the_nether' has no region folder", result.stdout)
        self.assertIn("RESULT: DIFFERS", result.stdout)

        # Control: real Nether data is resolved and read, not substituted.
        a = make_world(self.root, "netherA", dimension="the_nether", chunk=full_chunk())
        b = make_world(self.root, "netherB", dimension="the_nether", chunk=full_chunk())
        ok = run_tool(self.root, a, b, "--dimension", "the_nether")
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
        self.assertIn("1 chunks with biomes in both, 1 identical, 0 of 64 cells differ", ok.stdout)
        self.assertIn("RESULT: matches", ok.stdout)

        a = make_world(self.root, "netherDiffA", dimension="the_nether",
                       chunk=full_chunk("minecraft:plains"))
        b = make_world(self.root, "netherDiffB", dimension="the_nether",
                       chunk=full_chunk("minecraft:desert"))
        bad = run_tool(self.root, a, b, "--dimension", "the_nether")
        self.assertEqual(bad.returncode, 1, bad.stdout + bad.stderr)
        self.assertIn("64 of 64 cells differ", bad.stdout, "the Nether chunks were compared")

    def test_one_sided_stone_section_reduces_overlap_in_a_common_chunk(self):
        a = make_world(self.root, "two-stone-sections", chunk=full_chunk(stone_by_section=(True, True)))
        b = make_world(self.root, "one-stone-section", chunk=full_chunk(stone_by_section=(True, False)))
        for base, branch in ((a, b), (b, a)):
            with self.subTest(base=base.name):
                result = run_tool(self.root, base, branch)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertRegex(result.stdout, r"minecraft:stone\s+50\.0%")
                self.assertIn("0 of 128 cells differ", result.stdout)
                self.assertIn("RESULT: DIFFERS", result.stdout)


if __name__ == "__main__":
    unittest.main()
