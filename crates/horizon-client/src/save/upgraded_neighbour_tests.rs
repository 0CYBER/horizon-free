//! A 26.3 Nether chunk upgraded beside finished ones, those of Horizon builds of December 2026 too.
use super::backend_tests::{biomes, registry};
use super::*;
use horizon_world::worldgen::biome_chunk::bake_block_biomes;

/// The biome of a 4x4x4 cell everywhere in this level. Plains, which has id 0 here, is in a few
/// cells at one side of each chunk, as `/fillbiome` can set it.
fn cell([x, y, z]: [i32; 3]) -> &'static str {
    if (x & 3, y & 7, z & 3) == (0, 2, 2) {
        return "minecraft:plains";
    }
    let names = [
        "minecraft:nether_wastes",
        "minecraft:soul_sand_valley",
        "minecraft:crimson_forest",
    ];
    names[(x + y + z).rem_euclid(3) as usize]
}

const SEED: i64 = 42;

fn blocks() -> impl Iterator<Item = [i32; 3]> {
    (0..256).flat_map(|y| (0..256).map(move |at| [at & 15, y, at >> 4]))
}

fn biome_of(chunk: &Chunk) -> Vec<u16> {
    blocks().map(|[x, y, z]| chunk.biome(x, y, z)).collect()
}

/// Chunk `at` upgraded from 26.3 next to the finished chunks `beside` and the chunks `old` of 26.3:
/// as vanilla does, or as a Horizon build of December 2026 did, with biome 0 past the level.
fn upgraded(at: (i32, i32), beside: &[Chunk], old: &[(i32, i32)], december: bool) -> Chunk {
    let seed = horizon_core::biome::obfuscate_seed(SEED);
    let baked = bake_block_biomes(ChunkPos::new(at.0, at.1), 0, 256, seed, |[x, y, z]| {
        if december && !(0..64).contains(&y) {
            return 0;
        }
        match beside.iter().find(|c| (c.x, c.z) == (x >> 2, z >> 2)) {
            Some(c) if december => c.biome((x * 4 + 2) & 15, y * 4 + 2, (z * 4 + 2) & 15),
            Some(c) => c.biome((x * 4) & 15, (y * 4).clamp(0, 255), (z * 4) & 15),
            None if old.contains(&(x >> 2, z >> 2)) => {
                biomes().saved_id(cell([x, y.clamp(0, 63), z]))
            }
            None => {
                let [x, z] = [(x, at.0), (z, at.1)].map(|(v, c)| v.clamp(c * 4, c * 4 + 3));
                biomes().saved_id(cell([x, y.clamp(0, 63), z]))
            }
        }
    });
    let baked = baked.unwrap();
    let mut chunk = Chunk::with_layout(at.0, at.1, LevelShape::NETHER.column());
    for [x, y, z] in blocks() {
        chunk.set_biome_block(x, y, z, *baked.biome([at.0 * 16 + x, y, at.1 * 16 + z]));
    }
    chunk
}

/// The chunk as 26.3 saves it: one biome a cell.
fn of_26_3((x, z): (i32, i32)) -> NamedTag {
    let mut names = [[0, 0, 0], [1, 0, 0], [2, 0, 0], [0, 2, 2]]
        .map(cell)
        .to_vec();
    names.sort_unstable();
    let section = |section: i32| {
        let mut data = [0i64; 2];
        for at in 0..64 {
            let name = cell([
                x * 4 + (at & 3),
                section * 4 + (at >> 4),
                z * 4 + (at >> 2 & 3),
            ]);
            let index = names.iter().position(|n| *n == name).unwrap() as i64;
            data[at as usize / 32] |= index << (at % 32 * 2);
        }
        let names = names.iter().map(|name| string(name)).collect();
        let palette = [
            ("palette", Tag::List(names)),
            ("data", Tag::LongArray(data.to_vec())),
        ];
        Tag::compound([
            ("Y", Tag::Byte(section as i8)),
            ("biomes", Tag::compound(palette)),
        ])
    };
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(5023)),
            ("xPos", Tag::Int(x)),
            ("zPos", Tag::Int(z)),
            ("yPos", Tag::Int(0)),
            ("Status", string("minecraft:full")),
            ("sections", Tag::List((0..16).map(section).collect())),
        ]),
    }
}

/// Chunk `at` of 26.3 loaded from a level that has the finished chunks `beside` and `old` of 26.3.
fn load(at: (i32, i32), beside: &[Chunk], old: &[(i32, i32)]) -> Chunk {
    let world = tempfile::tempdir().unwrap();
    write_world_seed(world.path(), SEED).unwrap();
    let nether = world.path().join("dimensions/minecraft/the_nether");
    let save = SaveDir::new(nether, LevelShape::NETHER);
    let finished = |c: &Chunk| encode_with(c, registry(), biomes(), None, LevelShape::NETHER);
    let old = old.iter().chain([&at]);
    let mut records: Vec<_> = old.map(|&at| (at, Some(of_26_3(at)))).collect();
    records.extend(beside.iter().map(|c| ((c.x, c.z), Some(finished(c)))));
    save.write_records("region", records, true).unwrap();
    save.load(at.0, at.1, registry(), biomes()).unwrap()
}

fn around(at: (i32, i32), december: bool) -> Vec<Chunk> {
    let all = (-1..=1).flat_map(|z| (-1..=1).map(move |x| (at.0 + x, at.1 + z)));
    let beside = all.filter(|next| *next != at);
    beside
        .map(|next| upgraded(next, &[], &[], december))
        .collect()
}

#[test]
fn an_upgraded_chunk_takes_its_neighbours_biomes_as_vanilla_does() {
    let at = (3, -2);
    let mut beside = around(at, false);
    // Biome 0 set by a player, up to the level's lowest and highest block.
    for [x, y, z] in blocks().filter(|[_, y, _]| !(8..240).contains(y)) {
        beside[3].set_biome_block(x, y, z, 0);
    }
    let found = biome_of(&load(at, &beside, &[]));
    assert!(found[..256].contains(&0) && found[255 * 256..].contains(&0));
    assert!(found == biome_of(&upgraded(at, &beside, &[], false)));
    // Beside chunks of 26.3, one with biome 0 at that side.
    let (at, old) = ((0, 0), [(1, 0), (0, 1)]);
    let found = load(at, &[], &old);
    assert!(blocks().any(|[x, y, z]| x == 15 && found.biome(x, y, z) == 0));
    assert!(biome_of(&found) == biome_of(&upgraded(at, &[], &old, false)));
}

/// The biome 0 of such a build's upgrades stays out, also where one of them had it from another:
/// the last chunk here is next to one that took it up to y 252 from the first.
#[test]
fn an_upgraded_chunk_takes_no_filling_from_its_neighbours() {
    let first = upgraded((427, 0), &[], &[], true);
    let second = upgraded((428, 0), std::slice::from_ref(&first), &[], true);
    for (at, mut beside) in [
        ((3, -2), around((3, -2), true)),
        ((428, 1), vec![first, second]),
    ] {
        let found = biome_of(&load(at, &beside, &[]));
        assert!(
            found != biome_of(&upgraded(at, &beside, &[], false)),
            "{at:?}"
        );
        for chunk in &mut beside {
            for [x, y, z] in blocks().filter(|[_, y, _]| !(4..252).contains(y)) {
                if chunk.biome(x, y, z) == 0 {
                    let further_in = if y < 4 { [2, 2] } else { [252, 249] };
                    let ids = further_in.map(|y| chunk.biome(x, y, z));
                    chunk.set_biome_block(x, y, z, ids[usize::from(ids[0] == 0)]);
                }
            }
        }
        assert!(
            found == biome_of(&upgraded(at, &beside, &[], false)),
            "{at:?}"
        );
        assert!(
            !found[..1024].contains(&0) && !found[249 * 256..].contains(&0),
            "{at:?}"
        );
    }
}
